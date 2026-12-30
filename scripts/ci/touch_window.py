#!/usr/bin/env python3
"""Fills the newest display with a moving picture and prints each press on it: touch_window.py SECONDS"""
import math
import sys

import gi

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402

clock = [0.0]


def draw(widget, context):
    width, height = widget.get_allocated_width(), widget.get_allocated_height()
    context.set_source_rgb(0.1, 0.2, 0.3)
    context.paint()
    context.set_source_rgb(1, 0.8, 0.2)
    context.arc(width * (0.5 + 0.4 * math.sin(clock[0])), height / 2, height / 8, 0, 7)
    context.fill()


def tick(area):
    clock[0] += 0.05
    area.queue_draw()
    return True


def pressed(name, event):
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
window.connect("key-press-event", lambda _w, e: print("key", Gdk.keyval_name(e.keyval), flush=True))
screen = Gdk.Screen.get_default()
window.fullscreen_on_monitor(screen, screen.get_n_monitors() - 1)
window.show_all()
print("displays", screen.get_n_monitors(), flush=True)
GLib.timeout_add(16, tick, area)
GLib.timeout_add(int(float(sys.argv[1]) * 1000), Gtk.main_quit)
Gtk.main()
