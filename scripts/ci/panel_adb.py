#!/usr/bin/env python3
"""Stands in for adb in try-panel.sh: pretend Android devices that are there.

The directory in WBEAM_FAKE_ADB holds `devices` (serial, a tab and the state in
each line). What a device was asked for goes to `launches` and `pairings`.
Only the search of the network is the real adb's, where there is one.
"""
import os
import re
import subprocess
import sys
from pathlib import Path

state = Path(os.environ["WBEAM_FAKE_ADB"])
PROPS = {
    "ro.product.manufacturer": "Testmaker",
    "ro.build.version.release": "16",
    "ro.build.version.sdk": "36",
}


def devices():
    try:
        return dict(line.split("\t", 1) for line in (state / "devices").read_text().splitlines() if line)
    except OSError:
        return {}


def keep(found):
    (state / "devices").write_text("".join(f"{serial}\t{what}\n" for serial, what in found.items()))


def note(name, line):
    with open(state / name, "a") as out:
        out.write(line + "\n")


def serial_number(serial):
    """What the device is called by its maker; over Wi-Fi adb calls it by its address."""
    return serial if serial == "TESTPAD1" else "TESTPAD2"


def screen():
    """WIDTHxHEIGHT and density, from the file `screen` where a test writes one."""
    try:
        return (state / "screen").read_text().split()
    except OSError:
        return "1600x2560", "320"


def shell(serial, command):
    """Says what the device's shell would say; False where the command fails."""
    for part in re.split(r"[;\n]", command):
        part = part.strip()
        if part == "getprop ro.serialno":
            print(serial_number(serial))
        elif part == "getprop ro.product.model":
            slate = os.environ.get("WBEAM_FAKE_MODEL", "Test Slate")
            print(slate if serial_number(serial) == "TESTPAD1" else "Test Tablet")
        elif part.startswith("getprop "):
            print(PROPS.get(part.split()[1], ""))
        elif part == "wm size":
            print(f"Physical size: {screen()[0]}")
        elif part == "wm density":
            print(f"Physical density: {screen()[1]}")
        elif part == "dumpsys battery":
            print("  level: 83\n  status: 3")
        elif part == "pm path com.wbeam":
            if not (state / "installed").exists():
                return False
            print("package:/data/app/base.apk")
        elif part == "dumpsys package com.wbeam":
            if (state / "installed").exists():
                print(f"    versionName={(state / 'installed').read_text().strip()}")
        elif part == "settings get secure android_id":
            print(f"00000000000000{serial_number(serial)[-2:].encode().hex()}"[-16:])
        elif "am start " in part:
            note("launches", f"{serial}\t{part[part.index('am start '):]}")
            print("Starting: Intent { cmp=com.wbeam/.MainActivity }")
    return True


def main():
    args = sys.argv[1:]
    serial = None
    if args[:1] == ["-s"]:
        serial, args = args[1], args[2:]
        if devices().get(serial) != "device":
            print(f"adb: device '{serial}' not found", file=sys.stderr)
            return 1
    note("calls", " ".join(sys.argv[1:]))
    verb, rest = args[0], args[1:]
    if verb == "version":
        print("Android Debug Bridge version 1.0.41")
    elif verb == "devices":
        print("List of devices attached")
        for name, what in devices().items():
            print(f"{name}\t{what}" + (" product:test" if "-l" in rest and what == "device" else ""))
        print()
    elif verb == "get-state":
        print("device")
    elif verb == "shell":
        command = " ".join(rest) if rest else sys.stdin.read()
        return 0 if shell(serial, command) else 1
    elif verb == "install":
        # The app that comes with the panel has the panel's version.
        version = Path("/usr/lib/waybeam/VERSION.txt").read_text().split("=", 1)[1]
        (state / "installed").write_text(version)
        print("Performing Streamed Install\nSuccess")
    elif verb == "pair":
        code = rest[1] if len(rest) > 1 else sys.stdin.readline().strip()
        note("pairings", f"{rest[0]}\t{code}")
        print(f"Successfully paired to {rest[0]} [guid=adb-TESTPAD2-abc]")
    elif verb == "connect":
        keep({**devices(), rest[0]: "device"})
        print(f"connected to {rest[0]}")
    elif verb == "disconnect":
        keep({name: what for name, what in devices().items() if name != rest[0]})
        print(f"disconnected {rest[0]}")
    elif verb == "mdns":
        if (state / "mdns").exists():
            print("List of discovered mdns services")
            print((state / "mdns").read_text(), end="")
        elif Path("/usr/bin/adb").exists():
            return subprocess.run(["/usr/bin/adb", "mdns", *rest]).returncode
        print("List of discovered mdns services")
    return 0


sys.exit(main())
