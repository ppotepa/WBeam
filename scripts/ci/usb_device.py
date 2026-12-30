#!/usr/bin/env python3
"""A pretend Android device on a virtual USB port, as root: usb_device.py [WIDTH HEIGHT]

First it is a device with MTP and without USB debugging. After the accessory requests 51-53 it
comes back as an accessory and plays the WayBeam app's end of the tunnel (docs/DEVELOPMENT.md): it
sends "hello" and passes connections to 127.0.0.1:<stream port + 1000> and <control port + 1000>
through the cable. Needs the kernel modules dummy_hcd and usb_f_fs. Ctrl+C removes everything.
Prints one line for every step. try-usb.sh runs it against the service.
"""
import json
import os
import signal
import socket
import struct
import subprocess
import sys
import threading

GADGETS = "/sys/kernel/config/usb_gadget"
OPEN, DATA, CREDIT, CLOSE, CONTROL = 1, 2, 3, 4, 5
WINDOW = 256 * 1024
SETUP, ENABLE, DISABLE = 4, 2, 3


def say(*words):
    print("[device]", *words, flush=True)


def put(path, value):
    with open(path, "w") as file:
        file.write(value)


class Gadget:
    """One face of the device: a FunctionFS interface with a bulk pair."""

    def __init__(self, name, vendor, product, cls, interface_name):
        self.name, self.dir, self.mount = name, f"{GADGETS}/{name}", f"/run/ffs-{name}"
        os.makedirs(self.dir + "/strings/0x409")
        put(self.dir + "/idVendor", vendor)
        put(self.dir + "/idProduct", product)
        for key, value in (("manufacturer", "Test"), ("product", "Test Pad"), ("serialnumber", "TESTPAD1")):
            put(f"{self.dir}/strings/0x409/{key}", value)
        os.makedirs(self.dir + "/configs/c.1")
        os.mkdir(f"{self.dir}/functions/ffs.{name}")
        os.symlink(f"{self.dir}/functions/ffs.{name}", f"{self.dir}/configs/c.1/ffs.{name}")
        os.makedirs(self.mount, exist_ok=True)
        subprocess.run(["mount", "-t", "functionfs", name, self.mount], check=True)
        self.ep0 = os.open(self.mount + "/ep0", os.O_RDWR)

        def speed(packet):
            return (struct.pack("<9B", 9, 4, 0, 0, 2, *cls, 1)
                    + struct.pack("<BBBBHB", 7, 5, 0x81, 2, packet, 0)
                    + struct.pack("<BBBBHB", 7, 5, 0x02, 2, packet, 0))

        # Full and high speed; also the requests to the whole device, before it is configured.
        body = struct.pack("<II", 3, 3) + speed(64) + speed(512)
        os.write(self.ep0, struct.pack("<III", 3, 12 + len(body), 1 | 2 | 64 | 128) + body)
        text = struct.pack("<H", 0x409) + interface_name.encode() + b"\0"
        os.write(self.ep0, struct.pack("<IIII", 2, 16 + len(text), 1, 1) + text)

    def plug(self):
        put(self.dir + "/UDC", os.listdir("/sys/class/udc")[0])

    def unplug(self):
        try:
            put(self.dir + "/UDC", "\n")
        except OSError:
            pass

    def events(self):
        while True:
            data = os.read(self.ep0, 12 * 4)
            for at in range(0, len(data) - 11, 12):
                yield data[at + 8], struct.unpack_from("<BBHHH", data, at)

    def remove(self):
        self.unplug()
        os.close(self.ep0)
        subprocess.run(["umount", "-l", self.mount], check=False)
        os.rmdir(self.mount)
        for path, how in ((f"{self.dir}/configs/c.1/ffs.{self.name}", os.unlink), (self.dir + "/configs/c.1", os.rmdir),
                          (f"{self.dir}/functions/ffs.{self.name}", os.rmdir), (self.dir + "/strings/0x409", os.rmdir),
                          (self.dir, os.rmdir)):
            try:
                how(path)
            except OSError as err:
                say("left behind:", path, err)


def wait_for_start(gadget):
    """Answers the accessory requests until the computer asks for the change."""
    for kind, (direction, request, value, index, length) in gadget.events():
        if kind != SETUP:
            continue
        if (direction, request) == (0xC0, 51):
            os.write(gadget.ep0, struct.pack("<H", 2))
            say("asked for the accessory protocol")
        elif (direction, request) == (0x40, 52):
            say("string", index, os.read(gadget.ep0, length).rstrip(b"\0").decode())
        elif (direction, request) == (0x40, 53):
            os.read(gadget.ep0, 0)
            say("start as an accessory")
            return
        elif direction & 0x80:
            os.read(gadget.ep0, 0)  # Refuses it.
        else:
            os.read(gadget.ep0, length)


class Tunnel:
    def __init__(self, mount, size):
        self.reader = os.open(mount + "/ep2", os.O_RDWR)
        self.writer = os.open(mount + "/ep1", os.O_RDWR)
        self.lock, self.channels, self.next, self.listeners = threading.Lock(), {}, 1, []
        self.ports = []
        self.size = size
        self.buffer = b""

    def send(self, channel, kind, data=b""):
        with self.lock:
            frame = struct.pack(">HBI", channel, kind, len(data)) + data
            os.write(self.writer, frame)
            # Ends the transfer when the last packet is a full one.
            if len(frame) % 512 == 0:
                os.write(self.writer, b"")

    def exactly(self, count):
        while len(self.buffer) < count:
            self.buffer += os.read(self.reader, 16384)
        data, self.buffer = self.buffer[:count], self.buffer[count:]
        return data

    def hello(self):
        width, height = self.size
        self.send(0, CONTROL, json.dumps({
            "hello": 1, "serial": "testpad1", "name": "Test Pad", "sdk": 34, "width": width, "height": height,
            "density": 240, "version": "test",
            "h264": {"width": 4096, "height": 2176, "block_w": 16, "block_h": 16, "blocks": 34816, "turns": True}}).encode())
        say("hello sent")

    def run(self):
        self.hello()
        while True:
            channel, kind, length = struct.unpack(">HBI", self.exactly(7))
            data = self.exactly(length)
            if kind == CONTROL:
                self.control(json.loads(data))
                continue
            found = self.channels.get(channel)
            if not found:
                continue
            conn, credit = found
            if kind == DATA:
                try:
                    conn.sendall(data)
                    self.send(channel, CREDIT, struct.pack(">I", len(data)))
                except OSError:
                    self.close(channel)
            elif kind == CREDIT:
                with credit:
                    credit.left += struct.unpack(">I", data)[0]
                    credit.notify()
            elif kind == CLOSE:
                self.close(channel, tell=False)

    def control(self, message):
        if message.get("hello"):
            for channel in list(self.channels):
                self.close(channel, tell=False)
            self.hello()
        shown = dict(message.get("session") or message)
        if "key" in shown:
            shown["key"] = "(hidden)"
        say("control", json.dumps(shown))
        session = message.get("session")
        ports = [session["stream_port"], session["control_port"]] if session else []
        if session:
            with open("/run/usb-device-key", "w", opener=lambda p, f: os.open(p, f, 0o600)) as file:
                file.write(session["key"])
        # The same session said again keeps its ports and connections.
        if ports == self.ports:
            return
        for listener in self.listeners:
            # Wakes the thread that waits in accept, which would keep the port.
            listener.shutdown(socket.SHUT_RDWR)
            listener.close()
        self.listeners, self.ports = [], ports
        for port in ports:
            listener = socket.create_server(("127.0.0.1", port + 1000))
            self.listeners.append(listener)
            threading.Thread(target=self.accept, args=(listener, port), daemon=True).start()
            say(f"127.0.0.1:{port + 1000} goes to the computer's {port}")

    def accept(self, listener, port):
        while True:
            try:
                conn, _ = listener.accept()
            except OSError:
                return
            conn.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            channel, self.next = self.next, self.next + 1
            credit = threading.Condition()
            credit.left = WINDOW
            self.channels[channel] = conn, credit
            self.send(channel, OPEN, struct.pack(">H", port))
            threading.Thread(target=self.forward, args=(channel, conn, credit), daemon=True).start()

    def forward(self, channel, conn, credit):
        while True:
            with credit:
                credit.wait_for(lambda: credit.left > 0)
                room = min(credit.left, 65536)
            try:
                data = conn.recv(room)
            except OSError:
                data = b""
            if not data:
                self.close(channel)
                return
            with credit:
                credit.left -= len(data)
            self.send(channel, DATA, data)

    def close(self, channel, tell=True):
        found = self.channels.pop(channel, None)
        if found:
            try:
                found[0].shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
            found[0].close()
            if tell:
                self.send(channel, CLOSE)


def serve(gadget, size):
    try:
        Tunnel(gadget.mount, size).run()
    except OSError as err:
        say("cable out:", err.strerror)


def main():
    # Also in a script's background job, where the shell makes Ctrl+C be ignored.
    for number in (signal.SIGINT, signal.SIGTERM):
        signal.signal(number, signal.default_int_handler)
    size = (int(sys.argv[1]), int(sys.argv[2])) if len(sys.argv) > 2 else (1920, 1200)
    for module in ("dummy_hcd", "libcomposite", "usb_f_fs"):
        subprocess.run(["modprobe", module], check=True)
    if not os.path.isdir(GADGETS):
        subprocess.run(["mount", "-t", "configfs", "none", "/sys/kernel/config"], check=True)
    made = []
    try:
        made.append(Gadget("wbeam-pad", "0x04e8", "0x6860", (6, 1, 1), "MTP"))
        made.append(Gadget("wbeam-aoa", "0x18d1", "0x2d00", (255, 255, 0), "Android Accessory Interface"))
        plain, accessory = made
        plain.plug()
        say("plugged in, without USB debugging")
        wait_for_start(plain)
        plain.unplug()
        accessory.plug()
        for kind, _ in accessory.events():
            if kind == ENABLE:
                say("is an accessory now")
                threading.Thread(target=serve, args=(accessory, size), daemon=True).start()
            elif kind == DISABLE:
                say("the computer let go")
    except KeyboardInterrupt:
        pass
    finally:
        for gadget in made:
            gadget.remove()


main()
