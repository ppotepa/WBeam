#!/usr/bin/env python3
"""Gives a GNOME without a screen a keyboard: without one no window gets the focus
that wl-copy and wl-paste need. Runs until it is killed."""
import time

from gi.repository import Gio, GLib

NAME = "org.gnome.Mutter.RemoteDesktop"
# Also closes the overview, which GNOME starts with and where no window has the focus.
ESCAPE = 1

bus = Gio.bus_get_sync(Gio.BusType.SESSION)


def call(path, interface, method, arguments=None):
    return bus.call_sync(NAME, path, interface, method, arguments, None, Gio.DBusCallFlags.NONE, 5000, None)


session = call("/org/gnome/Mutter/RemoteDesktop", NAME, "CreateSession").unpack()[0]
call(session, f"{NAME}.Session", "Start")
for down in (True, False):
    call(session, f"{NAME}.Session", "NotifyKeyboardKeycode", GLib.Variant("(ub)", (ESCAPE, down)))
while True:
    time.sleep(60)
