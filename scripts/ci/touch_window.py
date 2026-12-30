#!/usr/bin/env python3
"""Fills the newest display with a moving picture and prints each press on it:
touch_window.py SECONDS [busy [PART]]

"busy" paints other noise each time into a PARTth of the window's width and
height (4), which is much to encode and still cheap to draw."""
import math
import os
import sys

import cairo
import gi

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402

clock = [0.0]


noise = []


def make_noise(width, height, grain=8):
    for _ in range(8):
        small = cairo.ImageSurface.create_for_data(
            bytearray(os.urandom(width // grain * (height // grain) * 4)),
            cairo.FORMAT_RGB24, width // grain, height // grain)
        large = cairo.ImageSurface(cairo.FORMAT_RGB24, width, height)
        context = cairo.Context(large)
        context.scale(grain, grain)
        context.set_source_surface(small)
        context.get_source().set_filter(cairo.FILTER_NEAREST)
        context.paint()
        noise.append(large)


shown = []


def draw(widget, context):
    width, height = widget.get_allocated_width(), widget.get_allocated_height()
    if shown != [width, height]:
        # In the units of the desktop: pixels divided by the scale.
        shown[:] = width, height
        print("window", width, height, flush=True)
    if "busy" in sys.argv:
        if not noise:
            part = int(sys.argv[3]) if len(sys.argv) > 3 else 4
            make_noise(width // part, height // part)
        clock[0] += 1
        context.set_source_rgb(0.1, 0.2, 0.3)
        context.paint()
        context.set_source_surface(noise[int(clock[0]) % len(noise)], width // 3, height // 3)
        context.paint()
        return
    context.set_source_rgb(0.1, 0.2, 0.3)
    context.paint()
    context.set_source_rgb(1, 0.8, 0.2)
    context.arc(width * (0.5 + 0.4 * math.sin(clock[0])), height / 2, height / 8, 0, 7)
    context.fill()


def tick(area):
    clock[0] += 0.05
    area.queue_draw()
    return True


# Keys and buttons that are down before a press; nothing of them may stick.
HELD = (Gdk.ModifierType.SHIFT_MASK | Gdk.ModifierType.CONTROL_MASK | Gdk.ModifierType.MOD1_MASK
        | Gdk.ModifierType.MOD4_MASK | Gdk.ModifierType.SUPER_MASK | Gdk.ModifierType.BUTTON1_MASK
        | Gdk.ModifierType.BUTTON2_MASK | Gdk.ModifierType.BUTTON3_MASK)


def held(event):
    if event.state & HELD:
        print("held", int(event.state & HELD), flush=True)


def pressed(name, event):
    held(event)
    x, y = event.get_coords()[-2:]
    size = window.get_size()
    print(name, round(x / size[0], 3), round(y / size[1], 3), flush=True)
    return True


window = Gtk.Window(decorated=False)
area = Gtk.DrawingArea()
area.connect("draw", draw)
window.add(area)
window.add_events(Gdk.EventMask.TOUCH_MASK | Gdk.EventMask.BUTTON_PRESS_MASK | Gdk.EventMask.KEY_PRESS_MASK)
window.connect("touch-event", lambda _w, e: pressed(e.type.value_nick, e))
window.connect("button-press-event", lambda _w, e: pressed(f"button-{e.get_button()[1]}", e))
window.connect("key-press-event", lambda _w, e: (held(e), print("key", Gdk.keyval_name(e.keyval), flush=True)))
screen = Gdk.Screen.get_default()
window.fullscreen_on_monitor(screen, screen.get_n_monitors() - 1)
window.show_all()
print("displays", screen.get_n_monitors(), flush=True)
GLib.timeout_add(16, tick, area)
GLib.timeout_add(int(float(sys.argv[1]) * 1000), Gtk.main_quit)
Gtk.main()
