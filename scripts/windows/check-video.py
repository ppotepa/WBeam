"""Exercise WBTP over loopback. The default source is synthetic. No video is saved."""
import argparse
import ctypes as ct
import hmac
import json
import secrets
import os
from pathlib import Path
import re
import shutil
import socket
import struct
import subprocess
import tempfile
import time


def sample_process(child):
    class Memory(ct.Structure):
        _fields_ = [("size", ct.c_uint32), ("faults", ct.c_uint32),
                    ("peak", ct.c_size_t), ("working_set", ct.c_size_t),
                    ("unused", ct.c_size_t * 6)]
    kernel = ct.WinDLL("kernel32", use_last_error=True)
    handle = ct.c_void_p(int(child._handle))
    stamps = [ct.c_uint64() for _ in range(4)]
    memory = Memory()
    memory.size = ct.sizeof(memory)
    if not kernel.GetProcessTimes(handle, *(ct.byref(s) for s in stamps)):
        raise ct.WinError(ct.get_last_error())
    if not kernel.K32GetProcessMemoryInfo(handle, ct.byref(memory), memory.size):
        raise ct.WinError(ct.get_last_error())
    return (time.monotonic(), (stamps[2].value + stamps[3].value) / 10**7,
            memory.working_set / 2**20, memory.peak / 2**20)


def resources(before, after):
    return dict(cpu_cores=round((after[1] - before[1]) / (after[0] - before[0]), 3),
                working_set_mib=round(after[2], 1), peak_mib=round(after[3], 1))


def read_exact(connection, length):
    data = bytearray()
    while len(data) < length:
        chunk = connection.recv(length - len(data))
        if not chunk:
            raise ConnectionError("stream closed before a complete packet")
        data.extend(chunk)
    return data


def decode(sample, width, height):
    # Keep compressed and decoded pixels in memory. Avoid Win32 text-mode
    # stdin and require an actual decoded sample at the advertised resolution.
    directory = os.getenv("WBEAM_DECODER_BIN") or Path(shutil.which("gst-launch-1.0.exe")).parent
    if "WBEAM_DECODER_BIN" in os.environ:
        # A 64-bit Python process can receive video from the 32-bit bundle.
        # Keep the test decoder's registry separate from the server's.
        os.environ["GST_REGISTRY"] = str(Path(tempfile.gettempdir()) / "wb-test-decoder.bin")
        os.environ["GST_PLUGIN_SYSTEM_PATH_1_0"] = str(Path(directory).parent / "lib" / "gstreamer-1.0")
        os.environ["PATH"] = str(directory) + os.pathsep + os.environ["PATH"]
    with os.add_dll_directory(str(directory)):
        gst = ct.CDLL(str(Path(directory) / "gstreamer-1.0-0.dll"))
        app = ct.CDLL(str(Path(directory) / "gstapp-1.0-0.dll"))
        ptr = ct.c_void_p
        gst.gst_init(None, None)
        for function in (gst.gst_parse_launch, gst.gst_bin_get_by_name,
                         gst.gst_buffer_new_allocate, app.gst_app_sink_try_pull_sample):
            function.restype = ptr
        pipeline = ptr(gst.gst_parse_launch(
            ("appsrc name=source format=time caps=video/x-h264,stream-format=byte-stream,alignment=au "
             "! h264parse ! avdec_h264 max-threads=1 ! "
             f"video/x-raw,width={width},height={height} ! appsink name=result sync=false").encode(),
            None))
        if not pipeline:
            raise RuntimeError("Missing GStreamer decoding plugins")
        src = ptr(gst.gst_bin_get_by_name(pipeline, b"source"))
        sink = ptr(gst.gst_bin_get_by_name(pipeline, b"result"))
        try:
            if not src or not sink or not gst.gst_element_set_state(pipeline, 4):
                raise RuntimeError("Could not start H.264 decoder")
            # Each WBTP frame is one H.264 access unit.
            for frame in sample:
                length = ct.c_size_t(len(frame))
                buf = ptr(gst.gst_buffer_new_allocate(None, length, None))
                gst.gst_buffer_fill(buf, ct.c_size_t(0), bytes(frame), length)
                if app.gst_app_src_push_buffer(src, buf):
                    raise RuntimeError("H.264 decoder input failed")
            if app.gst_app_src_end_of_stream(src):
                raise RuntimeError("H.264 decoder input failed")
            result = ptr(app.gst_app_sink_try_pull_sample(sink, ct.c_uint64(10_000_000_000)))
            if not result:
                kinds = [m[1][0] & 31 for frame in sample for m in re.finditer(rb"\x00\x00\x01(.)", frame, re.S)]
                raise RuntimeError(f"No matching H.264 frame decoded, NAL types {kinds[:40]}")
            gst.gst_sample_unref(result)
        finally:
            gst.gst_element_set_state(pipeline, 1)
            for item in (src, sink, pipeline):
                if item:
                    gst.gst_object_unref(item)


def runtime_dir(env):
    root = Path(env["LOCALAPPDATA"]) / "WayBeam"
    return root / "Preview" if env.get("WBEAM_PROFILE") == "winegui" else root


def session_key(port):
    grant = runtime_dir(os.environ) / f"wbeam-session-{port}"
    match = re.search(rb"^key=([0-9a-fA-F]{32})\r?$", grant.read_bytes(), re.M)
    if not match:
        raise ValueError("missing WBTP session credentials")
    return match.group(1)


def authenticate(sock, session, port):
    key = session_key(port)
    sid = struct.pack(">Q", session)
    auth = bytes((0, 0, 1, 3))
    sock.sendall(auth + hmac.digest(key, sid + bytes(8) + auth, "sha256")[:16])
    marker, version, flags, _, _, size = struct.unpack(">4sBBIQI", read_exact(sock, 22))
    if (marker, version, flags, size) != (b"WBTP", 1, 8, 17):
        raise ValueError("expected the computer proof before any video")
    expected = b"\0" + hmac.digest(key, b"computer" + sid, "sha256")[:16]
    if not hmac.compare_digest(read_exact(sock, size), expected):
        raise ValueError("invalid computer proof")


def receive(port, seconds, expected, on_frame=None):
    with socket.create_connection(("127.0.0.1", port), timeout=10) as sock:
        hello = struct.unpack(">4sBBHQHHH2x", read_exact(sock, 24))
        magic, version, flags, length, session, width, height, fps = hello
        if (magic, version, length) != (b"WBS1", 3, 24) or flags & 3 or not (flags & 8):
            raise ValueError(f"unexpected H.264 hello {hello}")
        if expected and (width, height, fps) != expected:
            raise ValueError(f"unexpected source geometry {hello}")
        authenticate(sock, session, port)
        received = total = 0
        start = time.monotonic()
        sample = []
        while received < 2 or time.monotonic() - start < seconds:
            marker, _, bits, sequence, _, size = struct.unpack(">4sBBIQI", read_exact(sock, 22))
            if marker != b"WBTP" or size == 0 or size > 32 * 1024 * 1024:
                raise ValueError("invalid WBTP packet")
            if received == 0 and not (bits & 2):
                raise ValueError(f"first frame (sequence {sequence}) was not a keyframe")
            payload = read_exact(sock, size)
            if received < 8:
                sample.append(payload)
            total += size
            received += 1
            if on_frame is not None and on_frame(received, sequence):
                break
        elapsed = time.monotonic() - start
    decode(sample, width, height)
    return session, dict(width=width, height=height, fps_requested=fps,
                         seconds=round(elapsed, 2), frames=received,
                         fps_received=round(received / elapsed, 2),
                         mbps=round(total * 8 / elapsed / 1e6, 2), decoded=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--streamer", type=Path)
    source.add_argument("--port", type=int, help="existing local test stream")
    parser.add_argument("--desktop", action="store_true", help="explicitly test the primary desktop")
    parser.add_argument("--seconds", type=float, default=3)
    parser.add_argument("--size", default="1280x720")
    parser.add_argument("--fps", type=int, default=30)
    parser.add_argument("--sessions", type=int, default=2)
    args = parser.parse_args()
    if args.seconds <= 0 or args.sessions <= 0 or args.fps <= 0:
        parser.error("seconds, sessions and fps must be positive")
    if args.port and args.desktop:
        parser.error("desktop selection is only valid when launching the streamer")
    if not re.fullmatch(r"[1-9]\d{2,3}x[1-9]\d{2,3}", args.size):
        parser.error("expected a size like 1280x720")
    port, child, geometry = args.port, None, None
    with tempfile.TemporaryDirectory(prefix="waybeam-check-") as directory:
        log_file = Path(directory) / "streamer.log"
        try:
            if args.streamer:
                with socket.socket() as reserve:
                    reserve.bind(("127.0.0.1", 0))
                    port = reserve.getsockname()[1]
                geometry = (*map(int, args.size.split("x")), args.fps)
                cmd = [str(args.streamer.resolve()), "--port", str(port),
                       "--capture-backend", "windows",
                       "--encoder", "h264", "--size", args.size, "--fps", str(args.fps)]
                if not args.desktop:
                    cmd.append("--benchmark-game")
                os.environ["LOCALAPPDATA"] = directory
                runtime = runtime_dir(os.environ)
                runtime.mkdir(parents=True, exist_ok=True)
                (runtime / f"wbeam-session-{port}").write_text(
                    f"key={secrets.token_hex(16)}\ntouch=0\n", encoding="ascii")
                with log_file.open("wb") as out:
                    child = subprocess.Popen(cmd, stdout=out, stderr=subprocess.STDOUT,
                                             env=dict(os.environ, WBEAM_TOUCH_DISABLED="1"),
                                             creationflags=subprocess.CREATE_NO_WINDOW)
                deadline = time.monotonic() + 100
                while time.monotonic() < deadline and child.poll() is None:
                    if '"streaming_started"' in log_file.read_text(errors="replace"):
                        break
                    time.sleep(0.1)
                else:
                    raise RuntimeError("no first frame")
            seen = set()
            for _ in range(args.sessions):
                if child:
                    before = sample_process(child)
                session, report = receive(port, args.seconds, geometry)
                if session in seen:
                    raise RuntimeError("reconnect reused a session id")
                seen.add(session)
                if child:
                    report.update(resources(before, sample_process(child)))
                    log = log_file.read_text(errors="replace")
                    encoder = re.findall(r"\[wbeam-effective\].*?resolved_backend=(\w+)", log)
                    if encoder:
                        report["encoder"] = encoder[-1]
                print(json.dumps(report), flush=True)
        except Exception:
            if log_file.exists():
                print("\n".join(log_file.read_text(errors="replace").splitlines()[-12:]))
            raise
        finally:
            if child is not None and child.poll() is None:
                child.terminate()
                child.wait(timeout=5)


if __name__ == "__main__":
    main()
