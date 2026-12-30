#!/usr/bin/env python3
"""Reads or sets the scale of a screen of the desktop that try-picture.sh runs:
screens.py main|ours [SCALE]

"main" is the screen of 1280x720, "ours" the other one. Prints the scale."""
import json
import os
import subprocess
import sys

MAIN = (1280, 720)


def run(*command: str) -> str:
    return subprocess.run(command, check=True, capture_output=True, text=True).stdout


def gnome(main: bool, wanted: float | None) -> float:
    from gi.repository import Gio, GLib

    name = "org.gnome.Mutter.DisplayConfig"
    proxy = Gio.DBusProxy.new_for_bus_sync(
        Gio.BusType.SESSION, 0, None, name, "/org/gnome/Mutter/DisplayConfig", name, None)
    serial, monitors, screens, properties = proxy.call_sync("GetCurrentState", None, 0, -1, None).unpack()
    modes = {spec[0]: next(mode for mode in modes if mode[6].get("is-current")) for spec, modes, _ in monitors}
    found = next(screen for screen in screens if (modes[screen[5][0][0]][1:3] == MAIN) == main)
    if wanted is None:
        return found[2]
    offered = modes[found[5][0][0]][5]
    wanted = min(offered, key=lambda scale: abs(scale - wanted))
    # Side by side again, as their sizes change.
    left, request = 0, []
    for screen in sorted(screens, key=lambda screen: screen[0]):
        mode = modes[screen[5][0][0]]
        scale = wanted if screen is found else screen[2]
        request.append((left, 0, scale, screen[3], screen[4], [(screen[5][0][0], mode[0], {})]))
        left += round(mode[1] / (scale if properties.get("layout-mode") != 2 else 1))
    keep = {key: GLib.Variant("u", properties[key]) for key in ["layout-mode"]
            if properties.get("supports-changing-layout-mode")}
    proxy.call_sync("ApplyMonitorsConfig",
                    GLib.Variant("(uua(iiduba(ssa{sv}))a{sv})", (serial, 1, request, keep)), 0, -1, None)
    return wanted


def kde(main: bool, wanted: float | None) -> float:
    outputs = json.loads(run("kscreen-doctor", "-j"))["outputs"]
    found = next(output for output in outputs
                 if ((output["size"]["width"], output["size"]["height"]) == MAIN) == main)
    if wanted is None:
        return found["scale"]
    run("kscreen-doctor", f"output.{found['name']}.scale.{wanted}")
    return wanted


def sway(main: bool, wanted: float | None) -> float:
    outputs = json.loads(run("swaymsg", "-t", "get_outputs", "-r"))
    found = next(output for output in outputs
                 if ((output["current_mode"]["width"], output["current_mode"]["height"]) == MAIN) == main)
    if wanted is None:
        return found["scale"]
    run("swaymsg", "output", found["name"], "scale", str(wanted))
    return wanted


desktops = {"GNOME": gnome, "KDE": kde, "sway": sway}
scale = desktops[os.environ["XDG_CURRENT_DESKTOP"]](
    sys.argv[1] == "main", float(sys.argv[2]) if len(sys.argv) > 2 else None)
print(round(scale, 3))
