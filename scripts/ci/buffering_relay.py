#!/usr/bin/env python3
"""Stands between the app and the streamer as adb does: takes what the streamer
sends at once, into buffers of its own, and passes it on as fast as the device
takes it. buffering_relay.py LISTEN_PORT STREAMER_PORT"""
import queue
import socket
import sys
import threading

HELD = 8 * 1024 * 1024
PIECE = 64 * 1024


def copy(source, target, held):
    pieces = queue.Queue(held // PIECE)

    def read():
        try:
            while data := source.recv(PIECE):
                pieces.put(data)
        except OSError:
            pass
        pieces.put(b"")

    threading.Thread(target=read, daemon=True).start()
    try:
        while data := pieces.get():
            target.sendall(data)
        target.shutdown(socket.SHUT_WR)
    except OSError:
        source.close()


listener = socket.create_server(("127.0.0.1", int(sys.argv[1])))
while True:
    app, _ = listener.accept()
    streamer = socket.create_connection(("127.0.0.1", int(sys.argv[2])))
    app.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, PIECE)
    threading.Thread(target=copy, args=(streamer, app, HELD), daemon=True).start()
    threading.Thread(target=copy, args=(app, streamer, PIECE), daemon=True).start()
