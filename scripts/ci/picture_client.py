#!/usr/bin/env python3
"""Plays the part of the app: takes a picture from the streamer, proves the key, asks the
computer for its proof and sends input.

picture_client.py PORT KEY SECONDS [--touch X Y] [--copy TEXT] [--save FILE]     (X and Y from 0 to 1)
    [--press CODE] [--text TEXT] [--view W H]
[--click X Y] [--pen X Y]
    [--report URL] [--device-fps N] [--series FILE]
Prints one line of JSON about what arrived. --report sends client-metrics each
second as the app does, --device-fps plays a device that can show only N
pictures a second, --series writes one line for each second.
"""
from __future__ import annotations

import argparse
import array
import fcntl
import hashlib
import hmac
import json
import socket
import struct
import sys
import tempfile
import termios
import threading
import time
import urllib.request

HELLO = struct.Struct(">4sBBH")
FRAME = struct.Struct(">4sBBIQI")
KEYFRAME, AUX = 0x02, 0x08
FLAGS = {0x01: "h265", 0x04: "input", 0x08: "proof", 0x40: "audio", 0x80: "clipboard"}
AUTH, TOUCH, PEN, KEY, TEXT, MOUSE, CLIPBOARD, VIEW, SHOWN = 0, 1, 3, 4, 5, 6, 7, 8, 9


class Connection:
    def __init__(self, port: int, key: str, deadline: float):
        self.deadline = deadline
        self.key = key.encode()
        self.sent = 0
        self.socket = socket.create_connection(("127.0.0.1", port), timeout=2)
        magic, self.version, self.flags, length = HELLO.unpack(self.read(HELLO.size))
        if magic != b"WBS1":
            raise ConnectionError(f"unexpected greeting {magic!r}")
        rest = self.read(length - HELLO.size)
        self.session = rest[:8]
        self.width, self.height, self.fps = struct.unpack(">HHH", rest[8:14])

    def read(self, size: int) -> bytes:
        data = bytearray()
        while len(data) < size:
            left = self.deadline - time.monotonic()
            if left <= 0:
                raise TimeoutError
            self.socket.settimeout(left)
            part = self.socket.recv(size - len(data))
            if not part:
                raise ConnectionError("closed by the streamer")
            data += part
        return bytes(data)

    def send(self, kind: int, payload: bytes) -> None:
        body = struct.pack(">BH", kind, len(payload)) + payload
        signed = self.session + struct.pack(">Q", self.sent) + body
        self.socket.sendall(body + hmac.new(self.key, signed, hashlib.sha256).digest()[:16])
        self.sent += 1

    def check_computer(self) -> None:
        """The first frame after AUTH has to show that the computer has the key too."""
        _, _, flags, _, _, size = FRAME.unpack(self.read(FRAME.size))
        proof = hmac.new(self.key, b"computer" + self.session, hashlib.sha256).digest()[:16]
        if not flags & AUX or not hmac.compare_digest(self.read(size), b"\0" + proof):
            raise ConnectionError("the computer did not prove the key")

    def touch(self, fingers: list[tuple[int, float, float]]) -> None:
        self.send(TOUCH, self.fingers(fingers))

    def fingers(self, fingers: list[tuple[int, float, float]]) -> bytes:
        message = struct.pack(">I", int(time.monotonic() * 1000) & 0xFFFFFFFF)
        for number, x, y in fingers:
            message += struct.pack(">BHH", number, round(x * 65535), round(y * 65535))
        return message


def api_token(key: str) -> str:
    """What the API takes; the key itself stays on the picture's connection."""
    return hmac.new(key.encode(), b"api", hashlib.sha256).hexdigest()[:32]


class Seconds:
    """What the app counts and reports once a second."""

    def __init__(self, link: Connection, arguments):
        self.link, self.arguments, self.lock = link, arguments, threading.Lock()
        self.frames = self.shown = self.bytes = self.dropped = self.largest = 0
        # How long after its capture a picture arrived, on the streamer's clock
        # plus an unknown constant: what exceeds the shortest was waiting.
        self.delays, self.shortest = [], None
        self.began = time.monotonic()
        self.series = open(arguments.series, "w") if arguments.series else None
        self.done = threading.Event()
        threading.Thread(target=self.run, daemon=True).start()

    def frame(self, size: int, pts_us: int, shown: bool) -> None:
        delay = time.monotonic() * 1000 - pts_us / 1000
        with self.lock:
            self.frames += 1
            self.shown += shown
            self.dropped += not shown
            self.bytes += size
            self.largest = max(self.largest, size + FRAME.size)
            # A frame without a time in the pipeline carries the date instead.
            if pts_us < 10**14:
                self.shortest = delay if self.shortest is None else min(self.shortest, delay)
                self.delays.append(delay)

    def run(self) -> None:
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        last, sample = self.began, 0
        while not self.done.wait(1):
            now = time.monotonic()
            took, last = now - last, now
            waiting = bytearray(4)
            try:
                fcntl.ioctl(self.link.socket, termios.FIONREAD, waiting)
            except OSError:
                return
            with self.lock:
                waited = sorted(delay - self.shortest for delay in self.delays)
                frames, shown, size, dropped = self.frames, self.shown, self.bytes, self.dropped
                depth = min(8, struct.unpack("i", waiting)[0] // max(512, self.largest))
                self.frames = self.shown = self.bytes = self.largest = 0
                self.delays = []
            at = lambda percent: round(waited[(len(waited) - 1) * percent // 100]) if waited else None
            if self.series:
                print(json.dumps([round(now - self.began), frames, round(size * 8 / took / 1000), at(50), at(95)]),
                      file=self.series, flush=True)
            if not self.arguments.report:
                continue
            sample += 1
            body = {"recv_fps": frames / took, "decode_fps": frames / took, "present_fps": shown / took,
                    "recv_bps": int(size / took), "decode_time_ms_p50": 1.0, "decode_time_ms_p95": 2.0,
                    "render_time_ms_p95": 8.0, "frametime_ms_p95": None, "e2e_latency_available": False,
                    "e2e_latency_ms_p50": 0.0, "e2e_latency_ms_p95": 0.0, "transport_queue_depth": depth,
                    "decode_queue_depth": 0, "render_queue_depth": 0, "jitter_buffer_frames": 0,
                    "dropped_frames": dropped, "too_late_frames": 0,
                    "timestamp_ms": int(time.time() * 1000), "trace_id": (1 << 32) | sample}
            request = urllib.request.Request(self.arguments.report, json.dumps(body).encode(), {
                "Content-Type": "application/json", "Authorization": f"Bearer {api_token(self.arguments.key)}"})
            try:
                opener.open(request, timeout=2).close()
            except OSError as problem:
                print(f"report: {problem}", file=sys.stderr)


def loudest(packets: list[bytes]) -> int:
    """The largest sample that these Opus packets decode to."""
    if not packets:
        return 0
    import gi

    gi.require_version("Gst", "1.0")
    from gi.repository import Gst

    Gst.init(None)
    with tempfile.NamedTemporaryFile() as raw:
        pipeline = Gst.parse_launch(
            "appsrc name=in format=time caps=audio/x-opus,channel-mapping-family=0,channels=2,rate=48000 ! "
            f"opusdec ! audio/x-raw,format=S16LE ! filesink location={raw.name}"
        )
        source = pipeline.get_by_name("in")
        pipeline.set_state(Gst.State.PLAYING)
        for number, packet in enumerate(packets):
            buffer = Gst.Buffer.new_wrapped(packet)
            buffer.pts, buffer.duration = number * 20 * Gst.MSECOND, 20 * Gst.MSECOND
            source.emit("push-buffer", buffer)
        source.emit("end-of-stream")
        pipeline.get_bus().timed_pop_filtered(5 * Gst.SECOND, Gst.MessageType.EOS | Gst.MessageType.ERROR)
        pipeline.set_state(Gst.State.NULL)
        samples = array.array("h", raw.read())
    return max((abs(sample) for sample in samples), default=0)


def play(arguments) -> dict:
    began = time.monotonic()
    result = {"frames": 0, "keyframes": 0, "bytes": 0, "audio": 0, "clipboard": [], "first_ms": None, "closed": None}
    link = None
    while link is None:
        try:
            link = Connection(arguments.port, arguments.key, began + arguments.seconds)
        except OSError as problem:
            if time.monotonic() - began > arguments.seconds:
                result["closed"] = str(problem)
                return result
            time.sleep(0.2)
    result.update(version=link.version, size=[link.width, link.height], fps=link.fps,
                  offers=[name for bit, name in FLAGS.items() if link.flags & bit])
    # Taps when the test window is there. A GNOME without a mouse of its own, as
    # in the test, loses the first two taps of a new window.
    steps = []
    if arguments.touch:
        x, y = arguments.touch
        for at in (5.0, 6.5, 8.0):
            steps += [(at, TOUCH, link.fingers([(0, x, y)])), (at + 0.1, TOUCH, link.fingers([]))]
    if arguments.pen:
        # Down and up again, then gone.
        x, y = (round(share * 65535) for share in arguments.pen)
        for at, flags in ((8.5, 1), (8.6, 3), (8.7, 1), (8.8, 0)):
            steps.append((at, PEN, struct.pack(">IBHHHbb", 0, flags, x, y, 30_000, 0, 0)))
    if arguments.click:
        # The pointer stays there, to be seen in the last picture.
        x, y = (round(share * 65535) for share in arguments.click)
        for at, button in ((9.2, 0), (9.3, 1), (9.4, 0)):
            steps.append((at, MOUSE, struct.pack(">HHBhh", x, y, button, 0, 0)))
    steps.sort(key=lambda step: step[0])
    save = open(arguments.save, "wb") if arguments.save else None
    pictures_from = None
    sound = []
    copy = arguments.copy
    seconds = Seconds(link, arguments) if arguments.report or arguments.series else None
    next_shown = 0.0
    try:
        link.send(AUTH, b"\x03")
        link.check_computer()
        link.send(VIEW, struct.pack(">HH", *(arguments.view or (link.width, link.height))))
        while True:
            _, _, flags, number, pts_us, size = FRAME.unpack(link.read(FRAME.size))
            payload = link.read(size)
            if copy and pictures_from is not None and time.monotonic() - pictures_from >= 8.5:
                link.send(CLIPBOARD, copy.encode())
                copy = None
                if arguments.press:
                    link.send(KEY, struct.pack(">HB", arguments.press, 1))
                    link.send(KEY, struct.pack(">HB", arguments.press, 0))
                if arguments.text:
                    link.send(TEXT, arguments.text.encode())
            if flags & AUX:
                if payload[0] == 1:
                    result["clipboard"].append(payload[1:].decode())
                elif payload[0] == 2:
                    result["audio"] += 1
                    sound.append(payload[5:])
                continue
            now = time.monotonic()
            if pictures_from is None:
                pictures_from = now
                result["first_ms"] = round((now - began) * 1000)
                result["starts_with_keyframe"] = bool(flags & KEYFRAME)
            result["frames"] += 1
            result["keyframes"] += bool(flags & KEYFRAME)
            result["bytes"] += size
            if save:
                save.write(payload)
            # A device that is too slow lets pictures pass without showing them.
            shown = not arguments.device_fps or now >= next_shown
            if shown:
                link.send(SHOWN, struct.pack(">I", number))
                next_shown = max(next_shown + 1 / (arguments.device_fps or 1000), now - 0.1)
            if seconds:
                seconds.frame(size, pts_us, shown)
            while steps and now - pictures_from >= steps[0][0]:
                _, kind, message = steps.pop(0)
                link.send(kind, message)
    except TimeoutError:
        pass
    except OSError as problem:
        result["closed"] = str(problem)
    result["loudest"] = loudest(sound)
    return result


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("port", type=int)
    parser.add_argument("key")
    parser.add_argument("seconds", type=float)
    parser.add_argument("--touch", type=float, nargs=2)
    parser.add_argument("--click", type=float, nargs=2, help="with a mouse")
    parser.add_argument("--pen", type=float, nargs=2)
    parser.add_argument("--copy")
    parser.add_argument("--press", type=int, help="a key of a keyboard, by its code")
    parser.add_argument("--text")
    parser.add_argument("--view", type=int, nargs=2, help="the size of the app's view, to play a turned device")
    parser.add_argument("--save")
    parser.add_argument("--report")
    parser.add_argument("--device-fps", type=float)
    parser.add_argument("--series")
    result = play(parser.parse_args())
    print(json.dumps(result))
    return 0 if result["frames"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
