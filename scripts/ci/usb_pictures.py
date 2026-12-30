#!/usr/bin/env python3
"""Data shaped like a stream, to see what the cable's tunnel adds to it.

As the streamer that the service starts: usb_pictures.py --port N [anything]
To measure:                             usb_pictures.py measure DIRECT_PORT CABLE_PORT
Both ends run on one computer, so one clock tells how late a picture is.
"""
import json
import socket
import struct
import sys
import threading
import time

HEADER = struct.Struct(">QI")


def event(name):
    print('WBEAM_EVENT:{"event":"%s"}' % name, flush=True)


def play(connection):
    """A request is one line: COUNT SIZE PER_SECOND (0: as fast as they go)."""
    event("client_connected")
    try:
        with connection, connection.makefile("rb") as requests:
            connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            for line in requests:
                count, size, rate = map(int, line.split())
                began = time.monotonic()
                for number in range(count):
                    if rate:
                        time.sleep(max(0, began + number / rate - time.monotonic()))
                    connection.sendall(HEADER.pack(time.monotonic_ns(), size) + bytes(size))
    except OSError:
        pass
    event("client_disconnected")


def stream(port):
    server = socket.create_server(("127.0.0.1", port))
    event("streaming_started")
    while True:
        connection, _ = server.accept()
        threading.Thread(target=play, args=(connection,), daemon=True).start()


def receive(reader, count):
    """How late each picture arrived, in milliseconds, and how many bytes."""
    delays, total = [], 0
    for _ in range(count):
        sent, size = HEADER.unpack(reader.read(HEADER.size))
        if len(reader.read(size)) != size:
            raise ConnectionError("cut off")
        delays.append((time.monotonic_ns() - sent) / 1e6)
        total += size + HEADER.size
    return delays, total


def measure_one(port):
    result = {}
    with socket.create_connection(("127.0.0.1", port), timeout=20) as connection:
        connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        with connection.makefile("rb") as reader:
            def ask(count, size, rate):
                connection.sendall(f"{count} {size} {rate}\n".encode())
                return receive(reader, count)

            # With the tunnel's 7 bytes these end on a full packet of the cable:
            # without an empty one after it, the device would wait for more.
            for size in (512 - 7 - HEADER.size, 16384 - 7 - HEADER.size):
                ask(1, size, 0)
            for name, size in (("60 x 50 kB", 50_000), ("60 x 200 kB", 200_000)):
                delays, _ = ask(300, size, 60)
                delays.sort()
                result[name] = {"median_ms": round(delays[150], 2), "p95_ms": round(delays[285], 2),
                                "worst_ms": round(delays[-1], 2)}
            began = time.monotonic()
            _, total = ask(500, 200_000, 0)
            result["MB_per_s"] = round(total / (time.monotonic() - began) / 1e6, 1)
    return result


def main():
    if sys.argv[1] == "measure":
        for name, port in (("direct", sys.argv[2]), ("cable", sys.argv[3])):
            print(name, json.dumps(measure_one(int(port))))
    else:
        stream(int(sys.argv[sys.argv.index("--port") + 1]))


main()
