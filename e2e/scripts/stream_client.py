#!/usr/bin/env python3
"""Receive a WayBeam video stream and count what arrived.

A greeting alone is not a picture, so success needs a keyframe. The payload
can be saved and played with ffplay.
"""
from __future__ import annotations

import argparse
import json
import socket
import struct
import sys
import time
from pathlib import Path

HELLO_MAGIC = b"WBS1"
FRAME_MAGIC = b"WBTP"
HELLO_PREFIX = struct.Struct(">4sBBH")
FRAME_HEADER = struct.Struct(">4sBBIQI")
KEYFRAME = 0b0000_0010
MAX_PAYLOAD = 64 * 1024 * 1024


class ProtocolError(Exception):
    pass


def read_exact(sock: socket.socket, size: int, deadline: float) -> bytes | None:
    """Return the bytes, or None when the time is over or the sender closed."""
    data = bytearray()
    while len(data) < size:
        left = deadline - time.monotonic()
        if left <= 0:
            return None
        sock.settimeout(min(left, 1.0))
        try:
            chunk = sock.recv(size - len(data))
        except TimeoutError:
            continue
        if not chunk:
            return None
        data += chunk
    return bytes(data)


def receive(sock: socket.socket, deadline: float, stats: dict, sink=None) -> None:
    prefix = read_exact(sock, HELLO_PREFIX.size, deadline)
    if prefix is None:
        return
    magic, _version, _flags, length = HELLO_PREFIX.unpack(prefix)
    if magic != HELLO_MAGIC or length < HELLO_PREFIX.size:
        raise ProtocolError(f"unexpected greeting {prefix.hex()}")
    rest = read_exact(sock, length - HELLO_PREFIX.size, deadline)
    if rest is None:
        return
    stats["hello"] = True
    stats["bytes_read"] += length
    if len(rest) >= 14:
        stats["width"], stats["height"], stats["fps"] = struct.unpack(">HHH", rest[8:14])

    while True:
        header = read_exact(sock, FRAME_HEADER.size, deadline)
        if header is None:
            return
        magic, _version, flags, _seq, _pts, size = FRAME_HEADER.unpack(header)
        if magic != FRAME_MAGIC or size > MAX_PAYLOAD:
            raise ProtocolError(f"lost the frame boundary after {stats['frames']} frames")
        payload = read_exact(sock, size, deadline)
        if payload is None:
            return
        now = time.monotonic()
        if stats["frames"] == 0:
            stats["first_frame_sec"] = round(now - stats["_started"], 3)
        else:
            stats["max_gap_sec"] = round(max(stats["max_gap_sec"], now - stats["_last"]), 3)
        stats["_last"] = now
        stats["frames"] += 1
        stats["keyframes"] += bool(flags & KEYFRAME)
        stats["bytes_read"] += len(header) + size
        if sink:
            sink.write(payload)


def run(port: int, duration: float, sink=None) -> dict:
    started = time.monotonic()
    stats = {
        "connected": False, "hello": False, "frames": 0, "keyframes": 0, "bytes_read": 0,
        "first_frame_sec": None, "max_gap_sec": 0.0, "connections": 0, "last_error": "",
        "_started": started, "_last": started,
    }
    deadline = started + duration
    while time.monotonic() < deadline:
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=1.0) as sock:
                stats["connected"] = True
                stats["connections"] += 1
                receive(sock, deadline, stats, sink)
        except ProtocolError as exc:
            stats["last_error"] = str(exc)
            break
        except OSError as exc:
            stats["last_error"] = str(exc)
        time.sleep(0.3)
    return {key: value for key, value in stats.items() if not key.startswith("_")}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("port", type=int)
    parser.add_argument("duration", type=float)
    parser.add_argument("--report", type=Path)
    parser.add_argument("--save", type=Path, help="write the raw video here")
    args = parser.parse_args()
    if args.save:
        with args.save.open("wb") as sink:
            stats = run(args.port, args.duration, sink)
    else:
        stats = run(args.port, args.duration)
    text = json.dumps(stats, indent=2, sort_keys=True)
    if args.report:
        args.report.write_text(text, encoding="utf-8")
    print(text)
    return 0 if stats["keyframes"] else 1


if __name__ == "__main__":
    sys.exit(main())
