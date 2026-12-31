#!/usr/bin/env python3
"""Rough treatment of a running stream, round after round, for try-endurance.sh.

endurance.py ROOT MINUTES. After each step the picture has to be back within the
promised time, with exactly the displays, sound sinks and programs that belong
to the streams, and with no key or button held. Prints what each round cost and,
at the end, the times and what grew.
"""
from __future__ import annotations

import json
import os
import random
import re
import select
import signal
import socket
import statistics
import struct
import subprocess
import sys
import tempfile
import time
import urllib.request
from pathlib import Path

from picture_client import AUTH, AUX, CLIPBOARD, FRAME, SHOWN, VIEW, Connection

KEY_MESSAGE, MOUSE = 4, 6
LEFT_CTRL, KEY_A = 29, 30
KEY = "00112233445566778899aabbccddeeff"
SIZE = (1600, 1000)
LOG = Path(os.environ["XDG_RUNTIME_DIR"])
HERE = Path(__file__).resolve().parent
# Stream port: serial of the pretend device.
DEVICES = {5000: "TESTPAD1", 5002: "TESTPAD2"}
# Seconds until the picture has to be there again.
PROMISED = {
    "plain": 2, "client killed": 2, "route lost": 2, "turned": 4, "resized": 4, "stalled": 2, "rubbish": 2,
    "sound and text": 2, "two devices": 8, "streamer killed": 12, "service restarted": 10,
    "service killed": 10, "pipewire restarted": 30,
}
ROUTINE = ["plain", "client killed", "route lost", "turned", "resized", "stalled", "rubbish", "sound and text"]
# One of these every few rounds, in turn.
UPSETS = ["streamer killed", "two devices", "pipewire restarted", "service restarted", "service killed"]
ROUNDS_PER_UPSET = 4


class Failure(Exception):
    pass


def run(*command: str, timeout: float = 10) -> str:
    return subprocess.run(command, capture_output=True, text=True, timeout=timeout, check=False).stdout


def pids(name: str) -> list[int]:
    """The processes of that name that belong to this trial, and no others."""
    ours = f"XDG_RUNTIME_DIR={LOG}".encode()
    found = []
    for pid in run("pgrep", "-x", name).split():
        try:
            if ours in Path(f"/proc/{pid}/environ").read_bytes().split(b"\0"):
                found.append(int(pid))
        except OSError:
            pass
    return found


def displays() -> int:
    state = run("gdbus", "call", "--session", "--dest", "org.gnome.Mutter.DisplayConfig", "--object-path",
                "/org/gnome/Mutter/DisplayConfig", "--method",
                "org.gnome.Mutter.DisplayConfig.GetCurrentState")
    return state.count("'is-current'")


def nodes() -> list[dict]:
    try:
        objects = json.loads(run("pw-dump") or "[]")
    except json.JSONDecodeError:
        return []
    return [(o.get("info") or {}).get("props") or {} for o in objects if o.get("type", "").endswith(":Node")]


def default_sink() -> str:
    line = run("pw-metadata", "0", "default.configured.audio.sink")
    name = re.search(r'"name"\s*:\s*"([^"]*)"', line)
    return name.group(1) if name else ""


def wait_for(what, seconds: float, describe: str):
    deadline = time.monotonic() + seconds
    while True:
        found = what()
        if found:
            return found
        if time.monotonic() > deadline:
            raise Failure(f"no {describe} after {seconds} s")
        time.sleep(0.1)


# --- the service --------------------------------------------------------------

def api(path: str, port: int, body: dict | None = None, method: str = "POST") -> dict:
    header = (LOG / "wbeam-api-header").read_text().split(": ", 1)[1].strip()
    url = f"http://127.0.0.1:5001/v1/{path}?serial={DEVICES[port]}&stream_port={port}"
    if path == "start":
        url += "&capture_backend=gnome&display_mode=virtual_monitor"
    request = urllib.request.Request(url, json.dumps(body).encode() if body else None,
                                     {"Authorization": header, "Content-Type": "application/json"}, method=method)
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(request, timeout=60) as answer:
            return json.load(answer)
    except urllib.error.HTTPError as error:
        raise Failure(f"{path}: {error.code} {error.read()[:200]!r}") from error


def healthy() -> bool:
    try:
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        opener.open("http://127.0.0.1:5001/v1/health", timeout=1).close()
        return True
    except OSError:
        return False


def start_service() -> None:
    environment = dict(os.environ, GST_TRACERS="leaks(filters=GstElement)", GST_DEBUG="GST_TRACER:7",
                       GST_DEBUG_FILE=str(LOG / "t-gst.log"), GST_LEAKS_TRACER_SIG="1")
    with open(LOG / "service.log", "a") as log:
        subprocess.Popen([f"{os.environ['WBEAM_ROOT']}/host/scripts/run_wbeamd.sh", "5001", "5000"],
                         stdout=log, stderr=log, env=environment, start_new_session=True)
    wait_for(healthy, 20, "service")


def start_stream(port: int) -> None:
    api("start", port, {"encoder": "h264", "size": f"{SIZE[0]}x{SIZE[1]}", "fps": 60})


# --- the app ------------------------------------------------------------------

class App:
    """A connected stand-in for the app."""

    def __init__(self, port: int, within: float, size: tuple[int, int] | None = None):
        began = time.monotonic()
        problem = "nothing listens"
        while True:
            try:
                self.link = Connection(port, KEY, began + within)
                self.link.send(AUTH, b"\x03")
                self.link.check_computer()
                self.link.send(VIEW, struct.pack(">HH", self.link.width, self.link.height))
                self.texts: list[str] = []
                self.sound = self.pictures = 0
                while not self.pictures:
                    self.take_one(began + within)
                self.took = time.monotonic() - began
                self.size = (self.link.width, self.link.height)
                if size is None or self.size == size:
                    return
                problem = f"the size is {self.size}, not {size}"
                self.close()
            except (OSError, struct.error) as error:
                problem = str(error) or type(error).__name__
                if hasattr(self, "link"):
                    self.close()
            if time.monotonic() - began > within:
                raise Failure(f"no picture within {within} s: {problem}")
            time.sleep(0.1)

    def take_one(self, deadline: float) -> None:
        self.link.deadline = deadline
        _, _, flags, number, _, size = FRAME.unpack(self.link.read(FRAME.size))
        payload = self.link.read(size)
        if not flags & AUX:
            self.pictures += 1
            self.link.send(SHOWN, struct.pack(">I", number))
        elif payload[0] == 1:
            self.texts.append(payload[1:].decode())
        elif payload[0] == 2:
            self.sound += 1

    def take(self, seconds: float, until=lambda: False) -> None:
        """Read for `seconds`, or until `until` holds; raises when the streamer closes."""
        deadline = time.monotonic() + seconds
        while not until() and (left := deadline - time.monotonic()) > 0:
            # Giving up in the middle of a frame would lose the place in the stream.
            if select.select([self.link.socket], [], [], left)[0]:
                self.take_one(time.monotonic() + 5)

    def closed_within(self, seconds: float) -> bool:
        try:
            self.take(seconds)
        except OSError:
            return True
        return False

    def mouse(self, x: float, y: float, buttons: int) -> None:
        self.link.send(MOUSE, struct.pack(">HHBhh", round(x * 65535), round(y * 65535), buttons, 0, 0))

    def key(self, code: int, down: bool) -> None:
        self.link.send(KEY_MESSAGE, struct.pack(">HB", code, down))

    def close(self) -> None:
        self.link.socket.close()


class Window:
    """A moving picture on the newest display, which reports presses."""

    def __init__(self):
        # Two may be open at once, and each has to write its own.
        self.output = Path(tempfile.mkstemp(prefix="t-window-", suffix=".txt", dir=LOG)[1])
        with open(self.output, "w") as output:
            self.process = subprocess.Popen([sys.executable, "-W", "ignore", str(HERE / "touch_window.py"), "60"],
                                            stdout=output, stderr=subprocess.DEVNULL)

    def lines(self) -> list[str]:
        return self.output.read_text().split("\n")

    def close(self) -> None:
        self.process.kill()
        self.process.wait()
        self.output.unlink()


def picture_moves_and_nothing_is_held(app: App) -> None:
    """Frames keep coming, and a click arrives as a click with nothing held down."""
    window = Window()
    try:
        wait_for(lambda: "displays" in "".join(window.lines()), 8, "test window")
        app.take(0.5)
        before = app.pictures
        app.take(3, until=lambda: app.pictures >= before + 5)
        if app.pictures < before + 5:
            raise Failure(f"the picture stands still: {app.pictures - before} frames in 3 s")
        # A new window of this GNOME loses the first presses.
        deadline = time.monotonic() + 5
        while not any(line.startswith("button-1") for line in window.lines()) and time.monotonic() < deadline:
            app.mouse(0.5, 0.5, 1)
            app.take(0.1)
            app.mouse(0.5, 0.5, 0)
            app.take(0.15)
        app.key(KEY_A, True)
        app.key(KEY_A, False)
        app.take(0.4)
        lines = window.lines()
        if not any(line.startswith("button-1") for line in lines):
            raise Failure(f"no click arrives, the window saw {lines[-8:]}")
        stuck = sorted({line for line in lines if line.startswith("held")})
        if stuck:
            raise Failure(f"keys or buttons stay down: {stuck}")
    finally:
        window.close()


# --- what has to be there -----------------------------------------------------

def check_state(streams: int, within: float = 8) -> None:
    def wrong() -> str:
        found = {
            "displays": (displays(), 1 + streams),
            "streamers": (len(pids("wbeamd-streamer")), streams),
            "sinks": (sum(n.get("node.name", "").startswith("wbeam-sink-") for n in nodes()), streams),
            "pw-cli": (len(pids("pw-cli")), streams),
            "pw-record": (len(pids("pw-record")), streams),
        }
        return ", ".join(f"{name} {is_}, not {should}" for name, (is_, should) in found.items() if is_ != should)

    deadline = time.monotonic() + within
    while (problem := wrong()) and time.monotonic() < deadline:
        time.sleep(0.2)
    if problem:
        raise Failure(problem)
    # Without a client, the sound is the computer's again.
    wait_for(lambda: default_sink() == "speakers", 8, f"speakers as the default, it is {default_sink()!r}")


def back(within: float, port: int = 5000, size: tuple[int, int] = SIZE) -> float:
    """The picture is there, moves and takes clicks; returns the seconds it took."""
    app = App(port, within, size)
    try:
        picture_moves_and_nothing_is_held(app)
    finally:
        app.close()
    return app.took


# --- the steps ----------------------------------------------------------------

def plain() -> float:
    return back(PROMISED["plain"])


def hold() -> None:
    """Run as a program of its own: hold a key, a button and a finger, then wait to be killed."""
    app = App(5000, 10)
    app.key(LEFT_CTRL, True)
    app.mouse(0.5, 0.5, 1)
    app.link.touch([(0, 0.4, 0.4)])
    app.take(0.5)
    print(app.link.socket.getsockname()[1], flush=True)
    app.take(120)


def holder() -> tuple[subprocess.Popen, int]:
    child = subprocess.Popen([sys.executable, "-u", __file__, "--hold"], stdout=subprocess.PIPE, text=True)
    line = child.stdout.readline()
    if not line:
        raise Failure("the client that was to be killed got no picture")
    return child, int(line)


def with_holder(lose) -> float:
    """A client that holds things over a window goes away as `lose` makes it."""
    window = Window()
    try:
        wait_for(lambda: "displays" in "".join(window.lines()), 8, "test window")
        child, port = holder()
        return lose(child, port)
    finally:
        window.close()


def client_killed() -> float:
    def lose(child, _):
        child.kill()
        child.wait()
        return back(PROMISED["client killed"])
    # Held over the bare desktop, a button would open GNOME's menu, which takes the next clicks.
    return with_holder(lose)


def route_lost() -> float:
    return with_holder(drop_route)


def drop_route(child, port: int) -> float:
    try:
        # Nothing takes the fourth band but what the filters put there.
        run("tc", "qdisc", "add", "dev", "lo", "root", "handle", "1:", "prio", "bands", "4", "priomap",
            *"1 2 2 2 1 2 0 0 1 1 1 1 1 1 1 1".split())
        run("tc", "qdisc", "add", "dev", "lo", "parent", "1:4", "handle", "40:", "netem", "loss", "100%")
        for side in ("sport", "dport"):
            run("tc", "filter", "add", "dev", "lo", "parent", "1:0", "protocol", "ip", "prio", "1", "u32",
                "match", "ip", side, str(port), "0xffff", "flowid", "1:4")
        if "netem" not in run("tc", "qdisc", "show", "dev", "lo"):
            raise Failure("cannot drop packets here: the container needs iproute-tc and NET_ADMIN")
        # Its end is never heard of.
        child.kill()
        child.wait()
        return back(PROMISED["route lost"])
    finally:
        run("tc", "qdisc", "del", "dev", "lo", "root")


def new_view(view: tuple[int, int]) -> float:
    """The app's view changes; the streamer closes and comes back with that size."""
    app = App(5000, 4, None)
    began = time.monotonic()
    app.link.send(VIEW, struct.pack(">HH", *view))
    if app.size != view and not app.closed_within(5):
        raise Failure(f"no new size for a view of {view}")
    app.close()
    App(5000, PROMISED["turned"], view).close()
    took = time.monotonic() - began
    back(PROMISED["turned"], size=view)
    return took


def turned() -> float:
    took = new_view((SIZE[1], SIZE[0]))
    new_view(SIZE)
    return took


def resized() -> float:
    took = new_view((SIZE[0] * 7 // 10, SIZE[1] * 7 // 10))
    new_view(SIZE)
    return took


def stalled() -> float:
    app = App(5000, 4)
    window = Window()
    try:
        app.take(1.5)
        time.sleep(random.uniform(4, 8))
        try:
            # What waited, and then pictures of now, unless the streamer gave up.
            app.take(2)
            before = app.pictures
            app.take(3, until=lambda: app.pictures >= before + 5)
            if app.pictures < before + 5:
                raise Failure("the picture stands still after a stall")
        except ConnectionError:
            pass
    finally:
        window.close()
        app.close()
    return back(PROMISED["stalled"])


def rubbish() -> float:
    # One that has not proved the key and stays, one that talks nonsense at once.
    silent = socket.create_connection(("127.0.0.1", 5000), timeout=2)
    loud = socket.create_connection(("127.0.0.1", 5000), timeout=2)
    try:
        loud.sendall(os.urandom(5000))
        app = App(5000, 4)
        try:
            app.link.socket.sendall(os.urandom(100_000))
            app.take(1)
        except OSError:
            pass
        finally:
            app.close()
        return back(PROMISED["rubbish"])
    finally:
        silent.close()
        loud.close()


def sound_and_text() -> float:
    app = App(5000, 4)
    try:
        wait_for(lambda: default_sink() == "wbeam-sink-1", 5, "sound on the device")
        player = subprocess.Popen(["pw-play", str(LOG / "t-tone.wav")], stderr=subprocess.DEVNULL)
        app.take(4, until=lambda: app.sound >= 40)
        player.wait(5)
        if app.sound < 40:
            raise Failure(f"{app.sound} sound packets for a second of tone")
        text = f"computer {time.monotonic()}"
        # It stays on to serve the text, so nothing may wait for its output to end.
        subprocess.run(["timeout", "5", "wl-copy", text], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                       check=False)
        app.take(4, until=lambda: text in app.texts)
        if text not in app.texts:
            raise Failure("the computer's clipboard does not arrive")
        text = f"device {time.monotonic()}"
        app.link.send(CLIPBOARD, text.encode())
        app.take(0.5)
        if (pasted := run("timeout", "5", "wl-paste", "--no-newline")) != text:
            raise Failure(f"the desktop pastes {pasted!r}")
        return app.took
    finally:
        app.close()


def two_devices() -> float:
    start_stream(5002)
    began = time.monotonic()
    second = App(5002, PROMISED["two devices"])
    took = time.monotonic() - began
    first = App(5000, 4)
    try:
        wait_for(lambda: displays() == 3, 5, "two displays")
        counts = {name: len(pids(name)) for name in ("wbeamd-streamer", "pw-cli", "pw-record")}
        if set(counts.values()) != {2}:
            raise Failure(f"two streams run {counts}")
        # The newest display is the second device's.
        picture_moves_and_nothing_is_held(second)
    finally:
        first.close()
        second.close()
        api("stop", 5002)
    check_state(1)
    back(4)
    return took


def streamer_killed() -> float:
    os.kill(pids("wbeamd-streamer")[0], signal.SIGKILL)
    return back(PROMISED["streamer killed"])


def restart_service(how: int) -> float:
    service = pids("wbeamd-server")[0]
    os.kill(service, how)
    wait_for(lambda: not pids("wbeamd-server"), 10, "end of the service")
    check_state(0)
    began = time.monotonic()
    start_service()
    start_stream(5000)
    back(PROMISED["service restarted"])
    return time.monotonic() - began


def service_restarted() -> float:
    return restart_service(signal.SIGTERM)


def service_killed() -> float:
    return restart_service(signal.SIGKILL)


def pipewire_restarted() -> float:
    # WirePlumber writes a new default down a moment later, and a restart before
    # that forgets it. A stream younger than 30 s that ends counts as one crash
    # in a row, and the service gives up after five.
    for pid in pids("wbeamd-streamer"):
        started = int(Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[19])
        age = float(Path("/proc/uptime").read_text().split()[0]) - started / os.sysconf("SC_CLK_TCK")
        time.sleep(max(3.0, 31 - age))
    for name in ("wireplumber", "pipewire"):
        for pid in pids(name):
            os.kill(pid, signal.SIGTERM)
        wait_for(lambda: not pids(name), 10, f"end of {name}")
    began = time.monotonic()
    for name in ("pipewire", "wireplumber"):
        with open(LOG / f"{name}.log", "a") as log:
            subprocess.Popen([name], stdout=log, stderr=log, start_new_session=True)
        wait_for((LOG / "pipewire-0").exists, 10, "PipeWire")
    wait_for(lambda: run("pw-metadata", "0"), 10, "PipeWire's settings")
    run("pw-cli", "create-node", "adapter", "{ factory.name=support.null-audio-sink node.name=speakers "
        "node.description=Speakers media.class=Audio/Sink object.linger=true }")
    took = back(PROMISED["pipewire restarted"])
    wait_for(lambda: any(n.get("node.name", "").startswith("wbeam-sink-") for n in nodes()), 40,
             "sound output of the device")
    took = max(took, time.monotonic() - began)
    sound_and_text()
    return took


STEPS = {name: globals()[name.replace(" ", "_")] for name in ROUTINE + UPSETS}


# --- what it costs ------------------------------------------------------------

def usage(pid: int) -> dict:
    proc = Path(f"/proc/{pid}")
    pss = next(int(line.split()[1]) for line in (proc / "smaps_rollup").read_text().splitlines()
               if line.startswith("Pss:"))
    threads = next(int(line.split()[1]) for line in (proc / "status").read_text().splitlines()
                   if line.startswith("Threads:"))
    return {"pss_kb": pss, "fds": len(os.listdir(proc / "fd")), "threads": threads}


def elements(streamer: int) -> int | None:
    """The GStreamer elements that the streamer holds, from its leaks tracer."""
    caught = next(line for line in Path(f"/proc/{streamer}/status").read_text().splitlines()
                  if line.startswith("SigCgt:"))
    # Without the tracer's handler the signal would end the streamer.
    if not int(caught.split()[1], 16) >> (signal.SIGUSR1 - 1) & 1:
        return None
    log = LOG / "t-gst.log"
    start = log.stat().st_size if log.exists() else 0
    os.kill(streamer, signal.SIGUSR1)
    time.sleep(0.5)
    if not log.exists():
        return None
    with open(log, errors="replace") as text:
        text.seek(start if start <= log.stat().st_size else 0)
        return sum("object-alive" in line for line in text) or None


def files() -> list[str]:
    home = Path.home()
    found = []
    for top in (LOG, home / ".local/state/wbeam", home / ".config/wbeam"):
        for path in top.rglob("*"):
            relative = path.relative_to(top)
            if path.is_dir() or (top == LOG and (relative.parts[0].startswith(("t-", "doc", "dconf", "pipewire", "bus",
                    "wayland", "gnome", "keyring", "at-spi", "pulse", "gvfs", "p11", "mutter", "systemd", "."))
                    or path.suffix == ".log")):
                continue
            found.append(str(path).replace(str(home), "~"))
    return sorted(found)


def snapshot() -> dict:
    streamer, service = pids("wbeamd-streamer"), pids("wbeamd-server")
    result = {"nodes": len(nodes()), "files": len(files()), "programs": len(pids("pw-cli") + pids("pw-record"))}
    if streamer:
        result["streamer"] = usage(streamer[0]) | {"pid": streamer[0], "elements": elements(streamer[0])}
    if service:
        result["service"] = usage(service[0]) | {"pid": service[0]}
    return result


# --- the run ------------------------------------------------------------------

def recover() -> None:
    """Back to one running stream, however the last step ended."""
    run("tc", "qdisc", "del", "dev", "lo", "root")
    if not pids("wbeamd-server"):
        start_service()
    for port in DEVICES:
        api("stop", port)
    time.sleep(2)
    start_stream(5000)
    back(15)


def main() -> int:
    minutes = float(sys.argv[2])
    steps = os.environ.get("WBEAM_TEST_STEPS")
    routine = [s for s in ROUTINE if not steps or s in steps.split(",")]
    upsets = [s for s in UPSETS if not steps or s in steps.split(",")]
    start_service()
    start_stream(5000)
    back(15)
    check_state(1)
    times: dict[str, list[float]] = {}
    failures: list[str] = []
    snapshots = [snapshot()]
    files_before = files()
    print("[endurance] start", json.dumps(snapshots[0]), flush=True)
    deadline = time.monotonic() + minutes * 60
    round_number = 0
    while time.monotonic() < deadline:
        round_number += 1
        planned = list(routine)
        if upsets and (round_number % ROUNDS_PER_UPSET == 0 or not routine):
            turn = round_number // ROUNDS_PER_UPSET - 1 if routine else round_number - 1
            planned.append(upsets[turn % len(upsets)])
        for name in planned:
            try:
                took = STEPS[name]()
                check_state(1)
                times.setdefault(name, []).append(took)
                if took > PROMISED[name]:
                    raise Failure(f"took {took:.1f} s, promised are {PROMISED[name]} s")
            except (Failure, OSError, subprocess.TimeoutExpired, IndexError) as problem:
                failures.append(f"round {round_number}, {name}: {problem}")
                print(f"[endurance] FAIL {failures[-1]}", flush=True)
                try:
                    recover()
                except (Failure, OSError, subprocess.TimeoutExpired, IndexError) as again:
                    print(f"[endurance] no recovery: {again}", flush=True)
            if time.monotonic() > deadline + 60:
                break
        time.sleep(1)
        try:
            snapshots.append(snapshot())
        except subprocess.TimeoutExpired as problem:
            failures.append(f"round {round_number}, what it costs: {problem}")
            continue
        print(f"[endurance] round {round_number}", json.dumps(snapshots[-1]), flush=True)
    api("stop", 5000)
    try:
        check_state(0)
    except Failure as problem:
        failures.append(f"at the end: {problem}")

    print("[endurance] seconds until the picture was back (median, longest, promised)")
    for name, taken in times.items():
        print(f"  {name}: {len(taken)} times, {statistics.median(taken):.2f}, {max(taken):.2f}, {PROMISED[name]}")
    print("[endurance] files before:", files_before)
    print("[endurance] files after:", files())
    panics = sum("panicked" in line for path in [LOG / "service.log",
                 *Path.home().glob(".local/state/wbeam/logs/*")] if path.is_file()
                 for line in path.read_text(errors="replace").splitlines())
    print(f"[endurance] panics in the logs: {panics}")
    print(f"[endurance][{'FAIL' if failures or panics else 'PASS'}] {round_number} rounds, {len(failures)} failures")
    for failure in failures:
        print(" ", failure)
    return 1 if failures or panics else 0


if __name__ == "__main__":
    if sys.argv[1:] == ["--hold"]:
        hold()
    else:
        raise SystemExit(main())
