#!/usr/bin/env python3
"""Plays the part of the app: takes a picture from the streamer, proves the key, asks the
computer for its proof and sends input.

picture_client.py PORT KEY SECONDS [--touch X Y] [--save FILE]     (X and Y from 0 to 1)
Prints one line of JSON about what arrived.
"""
from __future__ import annotations

import argparse
import array
import hashlib
import hmac
import json
import socket
import struct
import tempfile
import time

HELLO = struct.Struct(">4sBBH")
FRAME = struct.Struct(">4sBBIQI")
KEYFRAME, AUX = 0x02, 0x08
FLAGS = {0x01: "h265", 0x04: "input", 0x08: "proof", 0x40: "audio", 0x80: "clipboard"}
AUTH, TOUCH, CLIPBOARD, VIEW, SHOWN = 0, 1, 7, 8, 9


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
        message = struct.pack(">I", int(time.monotonic() * 1000) & 0xFFFFFFFF)
        for number, x, y in fingers:
            message += struct.pack(">BHH", number, round(x * 65535), round(y * 65535))
        self.send(TOUCH, message)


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
    result = {"frames": 0, "keyframes": 0, "bytes": 0, "audio": 0, "clipboard": None, "first_ms": None, "closed": None}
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
        steps = [(5.0, [(0, x, y)]), (5.1, []), (6.5, [(0, x, y)]), (6.6, []), (8.0, [(0, x, y)]), (8.1, [])]
    save = open(arguments.save, "wb") if arguments.save else None
    pictures_from = None
    sound = []
    try:
        link.send(AUTH, b"\x03")
        link.check_computer()
        link.send(VIEW, struct.pack(">HH", link.width, link.height))
        while True:
            _, _, flags, number, _, size = FRAME.unpack(link.read(FRAME.size))
            payload = link.read(size)
            if flags & AUX:
                if payload[0] == 1:
                    result["clipboard"] = payload[1:].decode()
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
            link.send(SHOWN, struct.pack(">I", number))
            while steps and now - pictures_from >= steps[0][0]:
                link.touch(steps.pop(0)[1])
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
    parser.add_argument("--save")
    result = play(parser.parse_args())
    print(json.dumps(result))
    return 0 if result["frames"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
