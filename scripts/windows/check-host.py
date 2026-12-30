"""Exercise a local host with simulated ADB devices and synthetic video by default."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import hmac
import http.client
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import runpy

video = runpy.run_path(str(Path(__file__).with_name("check-video.py")))
# Let the host's 45-second startup watchdog report an actual streamer failure.
START_DEADLINE = 50


def api(port, route, payload=None, *, preview=False):
    env = dict(os.environ, WBEAM_PROFILE="winegui") if preview else os.environ
    header = video["runtime_dir"](env) / "wbeam-api-header"
    token = header.read_text(encoding="ascii").strip()
    if not re.fullmatch(r"Authorization: Bearer [0-9a-f]{32}", token):
        raise ValueError("invalid local API header")
    data = json.dumps(payload) if payload is not None else None
    with closing(http.client.HTTPConnection("127.0.0.1", port, timeout=10)) as conn:
        conn.request("GET" if data is None else "POST", "/v1/" + route, data,
                     {"Content-Type": "application/json", "Authorization": token.split(": ", 1)[1]})
        response = conn.getresponse()
        reply = response.read()
        if response.status >= 400:
            raise RuntimeError(f"{route} returned {response.status}: {reply[:350]}")
        return json.loads(reply)


def device_token(port):
    return hmac.digest(video["session_key"](port), b"api", "sha256")[:16].hex()


def check_device_access(control, port, token, expected, serial="TEST01"):
    with closing(http.client.HTTPConnection("127.0.0.1", control, timeout=5)) as conn:
        conn.request("GET", f"/v1/status?serial={serial}&stream_port={port}",
                     headers={"Authorization": "Bearer " + token})
        status = conn.getresponse().status
        if status != expected:
            raise AssertionError(f"device status {status}, expected {expected}")


def until(test, seconds=25):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            result = test()
            if result:
                return result
        except ConnectionRefusedError:
            pass
        time.sleep(0.25)
    raise TimeoutError("local host check timed out")


def ports():
    with socket.socket() as control, socket.socket() as stream:
        for sock in (control, stream):
            sock.bind(("127.0.0.1", 0))
        return control.getsockname()[1], stream.getsockname()[1]


def owns_listener(child, port):
    if child.poll() is not None:
        raise RuntimeError(f"server exited before binding with {child.returncode:#x}")
    netstat = Path(os.environ["SystemRoot"]) / "System32" / "netstat.exe"
    table = subprocess.check_output([str(netstat), "-ano", "-p", "tcp"], timeout=10)
    for line in table.decode("ascii", "ignore").splitlines():
        fields = line.split()
        if len(fields) == 5 and fields[1:3] == [f"127.0.0.1:{port}", "0.0.0.0:0"]:
            if fields[-1] != str(child.pid):
                raise RuntimeError("another process owns the control port")
            return True
    return False


def released(port):
    with socket.socket() as sock:
        try:
            sock.bind(("127.0.0.1", port))
        except OSError as error:
            if error.winerror in (10013, 10048):
                return False
            raise
        return True


def verify_surviving_client(active, commands, gone):
    """Keep B on one TCP connection while A disappears and the host retires it."""
    ready = threading.Event()
    absent = threading.Event()
    retired = threading.Event()
    cancel = threading.Event()
    first_after_stop = None
    last_frame = None
    last_seq = None
    max_gap = 0
    sequence_gaps = 0
    during_absence = 0

    def observe(count, sequence):
        nonlocal first_after_stop, last_frame, last_seq, max_gap, sequence_gaps, during_absence
        now = time.monotonic()
        if last_frame is not None:
            max_gap = max(max_gap, now - last_frame)
            sequence_gaps += sequence != ((last_seq + 1) & 0xFFFFFFFF)
        last_frame = now
        last_seq = sequence
        if count >= 8:
            ready.set()
        if absent.is_set() and not retired.is_set():
            during_absence += 1
        if retired.is_set() and first_after_stop is None:
            first_after_stop = count
        return cancel.is_set() or (first_after_stop is not None and count >= first_after_stop + 60)

    with ThreadPoolExecutor(max_workers=1) as pool:
        survivor = pool.submit(video["receive"], active["TEST02"], 80, (1920, 1080, 60), observe)
        try:
            until(lambda: ready.is_set() or survivor.done(), 15)
            if survivor.done():
                survivor.result()
                raise AssertionError("second video stream ended before the first started")
            offline = commands.with_suffix(".offline")
            try:
                # Mark A absent before dropping its video socket. No explicit
                # Stop is sent. The serial-specific watchdog owns teardown.
                def disconnect_first(count, _sequence):
                    if count >= 40:
                        offline.touch()
                        absent.set()
                        return True
                    return False

                _, first = video["receive"](active["TEST01"], 12, (1280, 720, 30), disconnect_first)
                if not offline.exists():
                    raise AssertionError("first client never reached the unplug point")
                until(gone, 42)
                retired.set()
                session, second = survivor.result(timeout=15)
                if first_after_stop is None or second["frames"] < first_after_stop + 60:
                    raise AssertionError("second client did not keep receiving after unplug")
                print("Concurrent receivers", first, second, "survivor session", session,
                      "frames during unplug", during_absence, "max read gap seconds", round(max_gap, 3),
                      "sequence gaps", sequence_gaps, flush=True)
                if not during_absence or max_gap > 3 or sequence_gaps:
                    raise AssertionError("surviving client stalled or lost packets during unplug")
            finally:
                offline.unlink(missing_ok=True)
        finally:
            cancel.set()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--server", required=True, type=Path)
    parser.add_argument("--mock-adb", required=True, type=Path)
    parser.add_argument("--desktop-ui", type=Path, help="measure the desktop panel with the simulated device")
    parser.add_argument("--dual", action="store_true", help="two mock ADB clients and an interrupted disconnect")
    parser.add_argument("--desktop", action="store_true", help="explicitly capture the primary screen")
    parser.add_argument("--preview", action="store_true", help="verify the isolated WayBeam Preview profile")
    parser.add_argument("--restart", action="store_true", help="restart a simulated Preview host mid-stream")
    parser.add_argument("--cycles", type=int, default=2, help="number of complete Start/Stop checks")
    parser.add_argument("--failure-dir", type=Path, help="retain complete simulated host logs on failure")
    args = parser.parse_args()
    if args.cycles < 1:
        parser.error("cycles must be positive")
    if args.restart and (not args.preview or args.desktop):
        parser.error("--restart requires --preview with the synthetic source")
    fake = args.mock_adb.resolve(strict=True)
    if fake.name != "mock-adb.exe":
        parser.error("Use mock-adb.exe built from scripts/windows/mock-adb.rs")
    control, stream = (25001, 25000) if args.preview else ports()
    video_port, api_port = (15000, 15001) if args.preview else (5000, 5001)
    mode = "duplicate" if args.desktop else "benchmark_game"
    serial = "TEST01"
    with tempfile.TemporaryDirectory(prefix="waybeam-local-") as directory:
        root = Path(directory)
        commands = root / "commands.txt"
        protected = {5000: 5002, 5001: 5001, 5002: 5002} if args.preview else {}
        commands.write_text("".join(
            f"-s {serial} reverse tcp:{device} tcp:{host}\n" for device, host in protected.items()))
        env = dict(os.environ, WBEAM_ADB_BIN=str(fake), WAYBEAM_TEST_LOG=str(commands),
                   WBEAM_PROFILE="winegui" if args.preview else "standard",
                   WBEAM_CONTROL_PORT=str(control),
                   WBEAM_STREAM_BIND_ADDR="127.0.0.1", WBEAM_ALLOW_UNAUTHENTICATED_LAN_STREAM="0",
                   LOCALAPPDATA=directory, APPDATA=directory, XDG_CONFIG_HOME=directory,
                   XDG_STATE_HOME=directory, HOME=directory, WBEAM_TOUCH_DISABLED="1")
        # Only the test process and its own children use this temporary profile.
        os.environ.update(LOCALAPPDATA=directory, WBEAM_PROFILE=env["WBEAM_PROFILE"])
        # A first scan of the full decoder SDK may take longer than a session.
        # Prime it separately, keeping all SDK paths out of the server environment.
        if decoder := os.environ.get("WBEAM_DECODER_BIN"):
            sdk = Path(decoder)
            decoder_env = dict(os.environ, PATH=decoder + os.pathsep + os.environ["PATH"],
                               GST_REGISTRY=str(Path(tempfile.gettempdir()) / "wb-test-decoder.bin"),
                               GST_PLUGIN_SYSTEM_PATH_1_0=str(sdk.parent / "lib" / "gstreamer-1.0"))
            subprocess.run([str(sdk / "gst-inspect-1.0.exe"), "--exists", "avdec_h264"],
                           env=decoder_env, timeout=120, check=True)
        cmd = [str(args.server.resolve(strict=True)), "--root", directory, "--log-dir", directory,
               "--lock-file", str(root / "lock"), "--control-port", str(control),
               "--stream-port", str(stream)]
        log = root / "daemon.log"
        def launch():
            # Check after decoder warmup and again for every restart.
            with socket.socket() as reserve:
                reserve.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
                reserve.bind(("127.0.0.1", control))
            with log.open("ab") as out:
                child = subprocess.Popen(cmd, cwd=directory, env=env, stdout=out,
                                         stderr=subprocess.STDOUT, creationflags=subprocess.CREATE_NO_WINDOW)
            try:
                until(lambda: owns_listener(child, control), 105)
                return child
            except BaseException:
                if child.poll() is None:
                    child.terminate()
                    child.wait(timeout=10)
                retain_logs()
                raise

        def retain_logs():
            if args.failure_dir:
                dest = args.failure_dir / root.name
                dest.mkdir(parents=True, exist_ok=True)
                for path in [commands, *root.glob("*.log*")]:
                    if path.is_file():
                        shutil.copyfile(path, dest / path.name)
                print("Complete host logs", dest)

        server = launch()

        def get(route):
            if server.poll() is not None:
                raise RuntimeError(f"server exited with {server.returncode:#x}")
            return api(control, route + "?serial=" + serial)

        def ready():
            result = get("status")
            if result.get("last_error"):
                raise RuntimeError(result["last_error"])
            if not args.desktop:
                config = result.get("effective_runtime_config") or {}
                if not config:
                    return None
                if config.get("capture_backend") != "benchmark_game":
                    raise AssertionError(f"unexpected capture source {config}")
            return result if result["state"] in ("STREAMING", "RECONNECTING") else None

        def stop():
            api(control, "stop?serial=" + serial, {})
            until(lambda: get("status")["state"] == "IDLE")
            until(lambda: not get("health")["stream_process_alive"])

        panel = None

        def measure(title, seconds):
            processes = {"server": server}
            if panel:
                processes["panel"] = panel
            start = {k: video["sample_process"](p) for k, p in processes.items()}
            time.sleep(seconds)
            for name, child in processes.items():
                if child.poll() is not None:
                    raise RuntimeError(f"{name} exited with code {child.returncode:#x}")
                report = video["resources"](start[name], video["sample_process"](child))
                print(title, name, json.dumps(report), flush=True)

        try:
            def compatible():
                try:
                    probe = get("host-probe")
                except (FileNotFoundError, ConnectionResetError, http.client.RemoteDisconnected):
                    return False
                if probe.get("windows_profile") != env["WBEAM_PROFILE"]:
                    raise AssertionError("unexpected host profile")
                return "windows" in probe["available_backends"]
            until(compatible, 105)
            # A request without the desktop token cannot inspect device sessions.
            with closing(http.client.HTTPConnection("127.0.0.1", control, timeout=5)) as unauth:
                unauth.request("GET", "/v1/metrics?serial=TEST01")
                if unauth.getresponse().status != 401:
                    raise AssertionError("metrics accessible without a token")
            virtual = api(control, "virtual/probe")["virtual_supported"]
            print("Host ready, virtual supported =", virtual, flush=True)
            if args.desktop_ui:
                startup = subprocess.STARTUPINFO()
                startup.dwFlags |= subprocess.STARTF_USESHOWWINDOW
                startup.wShowWindow = subprocess.SW_HIDE
                panel = subprocess.Popen([str(args.desktop_ui.resolve(strict=True))],
                                         cwd=directory, env=env, startupinfo=startup)
                until(lambda: commands.exists() and "devices -l" in commands.read_text())
                time.sleep(2)
                measure("idle", 10)
            data = dict(profile="default", encoder="h264", cursor_mode="embedded",
                        size="1280x720", fps=30, bitrate_kbps=5000)
            if not virtual:
                # Failure must not silently fall back to broadcasting the primary screen.
                try:
                    api(control, "start?serial=TEST01&display_mode=virtual_monitor&capture_backend=windows", data)
                except RuntimeError as error:
                    if "returned 4" not in str(error):
                        raise
                else:
                    def rejected():
                        status = get("status")
                        if status["state"] in ("STREAMING", "RECONNECTING"):
                            raise AssertionError("Unavailable Extend silently started a stream")
                        return status.get("last_error") or status["state"] == "ERROR"
                    until(rejected)
                stop()
                print("Unavailable Extend rejected, no stream left running", flush=True)
            for run in range(args.cycles):
                requested = time.monotonic()
                api(control, f"start?serial=TEST01&display_mode={mode}&capture_backend=windows", data)
                status = until(ready, START_DEADLINE)
                port = status["stream_port"]
                print("Run", run + 1, "state", status["state"], "port", port,
                      "startup_seconds", round(time.monotonic() - requested, 2), flush=True)
                token = device_token(port)
                check_device_access(control, port, token, 200)
                check_device_access(control, port, token, 401, "TEST02")
                # A delayed launch failure must not stop another run on this port.
                try:
                    api(control, f"stop?serial={serial}&stream_port={port}&run_id={status['run_id'] + 1}", {})
                except RuntimeError as err:
                    if "returned 409:" not in str(err):
                        raise
                else:
                    raise AssertionError("stop ignored the expected run ID")
                if panel and not run:
                    measure("streaming", 10)
                subprocess.run([sys.executable, "-B", str(Path(__file__).with_name("check-video.py")),
                                "--port", str(port), "--sessions", "2", "--seconds", "2"],
                               check=True, timeout=65)
                recorded = commands.read_text()
                for device, host in [(video_port, port), (api_port, control)]:
                    if f"-s {serial} reverse --no-rebind tcp:{device} tcp:{host}" not in recorded:
                        raise AssertionError("incorrect reverse mapping: " + recorded[:500])
                if args.preview and not 25002 <= port <= 25999:
                    raise AssertionError(f"preview stream outside reserved range: {port}")
                stop()
                check_device_access(control, port, token, 401)
                if (video["runtime_dir"](env) / f"wbeam-session-{port}").exists():
                    raise AssertionError("stopped session still has a video key")
                listing = subprocess.check_output(
                    [str(fake), "-s", serial, "reverse", "--list"], env=env, text=True)
                if any(line.endswith(f" tcp:{port}") for line in listing.splitlines()):
                    raise AssertionError("video reverse mapping remains after stop")
                if args.preview and any(line.endswith(f" tcp:{control}") for line in listing.splitlines()):
                    raise AssertionError("preview control reverse remains after stop")
                for device, host in protected.items():
                    if f"UsbFfs tcp:{device} tcp:{host}" not in listing.splitlines():
                        raise AssertionError("unrelated ADB mapping changed")
                with socket.socket() as sock:
                    sock.bind(("127.0.0.1", port))
                print("Stopped, child exited, port released, reverse verified", flush=True)
            if args.restart:
                api(control, "start?serial=TEST01&display_mode=benchmark_game&capture_backend=windows", data)
                previous = until(ready, START_DEADLINE)["stream_port"]
                previous_token = device_token(previous)
                server.kill()
                server.wait(timeout=10)
                # Windows can still be closing handles in the old process tree
                # just after TerminateProcess. Verify both listeners go away.
                until(lambda: released(previous) and released(control), 10)
                server = launch()
                until(compatible, 105)
                # The test explicitly requests Start. Android only reconnects
                # its decoder after the computer has started the stream.
                api(control, f"start?serial=TEST01&stream_port={previous}&display_mode=benchmark_game&capture_backend=windows", data)
                resumed = until(ready, START_DEADLINE)["stream_port"]
                if resumed != previous:
                    raise AssertionError("host restart reassigned a reserved stream")
                check_device_access(control, resumed, previous_token, 401)
                check_device_access(control, resumed, device_token(resumed), 200)
                _, result = video["receive"](resumed, 2, (1280, 720, 30))
                stop()
                print("Resumed synthetic video after host restart", resumed, result, flush=True)
            if args.dual:
                # Two simulated serials with separate live captures. An offline
                # client must not leak its previous stream tunnel to a new one.
                active = {}
                for serial in ("TEST01", "TEST02"):
                    settings = data if serial == "TEST01" else dict(data, size="1920x1080", fps=60)
                    print("Starting", serial, settings["size"], settings["fps"], flush=True)
                    api(control, f"start?serial={serial}&display_mode={mode}&capture_backend=windows", settings)
                    active[serial] = until(ready, START_DEADLINE)["stream_port"]
                if len(set(active.values())) != 2:
                    raise AssertionError("devices sharing a video port")
                check_device_access(control, active["TEST02"], device_token(active["TEST01"]), 401, "TEST02")
                serial = "TEST01"
                verify_surviving_client(
                    active, commands,
                    lambda: get("status")["state"] == "IDLE" and not get("health")["stream_process_alive"])
                reserved = active["TEST01"]
                profile = root / "WayBeam"
                if args.preview:
                    profile = profile / "Preview"
                marker = profile / "reverse-ports" / f"{reserved}.lease"
                if not marker.is_file():
                    raise AssertionError("lost ownership of an unverifiable port")
                serial = "TEST02"
                _, result = video["receive"](active[serial], 2, (1920, 1080, 60))
                stop()
                print("Independent streams, surviving client reconnected and stale port quarantined")
        except Exception:
            retain_logs()
            print(log.read_text(errors="replace")[-1400:])
            print("ADB tail", commands.read_text(errors="replace")[-700:])
            for path in root.glob("*.log*"):
                if path != log:
                    print(path.name, path.read_text(errors="replace")[-850:])
            if server.poll() is None:
                status = get("status")
                print("Session at failure", status.get("state"), status.get("last_error"))
            raise
        finally:
            if panel and panel.poll() is None:
                panel.terminate()
                panel.wait(timeout=10)
            if server.poll() is None:
                try:
                    for serial in ("TEST01", "TEST02") if args.dual else ("TEST01",):
                        if get("health")["stream_process_alive"]:
                            stop()
                finally:
                    server.terminate()
                    server.wait(timeout=10)


if __name__ == "__main__":
    main()
