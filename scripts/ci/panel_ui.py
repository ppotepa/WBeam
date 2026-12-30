"""Looks at the panel and works it as a person would, on a headless GNOME or KDE.

It reads and presses what a screen reader sees (AT-SPI). Keys and screenshots
come from the desktop itself (Mutter), so on KDE only AT-SPI is there.
"""
import subprocess
import time

import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi, Gio, GLib  # noqa: E402

PANEL = "wbeam-desktop-tauri"
KEYS = {"Alt": 0xFFE9, "F4": 0xFFC1, "Escape": 0xFF1B, "Return": 0xFF0D, "Tab": 0xFF09}
bus = Gio.bus_get_sync(Gio.BusType.SESSION)


def call(dest, path, method, args=None, result=None):
    interface, name = method.rsplit(".", 1)
    answer = bus.call_sync(dest, path, interface, name, args, result, Gio.DBusCallFlags.NONE, 10_000, None)
    return answer.unpack() if answer else None


def until(check, seconds=20, what="something"):
    deadline = time.monotonic() + seconds
    while True:
        found = check()
        if found:
            return found
        if time.monotonic() > deadline:
            raise AssertionError(f"waited {seconds} s in vain for {what}")
        time.sleep(0.2)


def nodes(node=None):
    """Every shown part of the panel, in reading order."""
    if node is None:
        desktop = Atspi.get_desktop(0)
        desktop.clear_cache()
        for index in range(desktop.get_child_count()):
            app = desktop.get_child_at_index(index)
            if app and PANEL in (app.get_name() or ""):
                yield from nodes(app)
        return
    try:
        children = [node.get_child_at_index(i) for i in range(node.get_child_count())]
        # Also what a scrolled part of the window holds.
        shown = node.get_state_set().contains(Atspi.StateType.VISIBLE)
        role, name = node.get_role_name(), node.get_name() or ""
        if not name and node.get_text_iface():
            name = Atspi.Text.get_text(node, 0, Atspi.Text.get_character_count(node))
    except GLib.Error:
        return
    if shown:
        yield node, role, name.replace("￼", "").strip()
    for child in children:
        if child:
            yield from nodes(child)


def windows():
    """How many windows of the panel are on the screen."""
    return sum(1 for _, role, _ in nodes() if role in ("frame", "window"))


def words():
    """All that can be read in the window."""
    return "\n".join(name for _, _, name in nodes() if name)


def find(name, roles=("button", "push button", "toggle button", "check box")):
    """A control of the page by what it is called; a check box's name goes on with its
    explanation. The title bar has a "Close" of its own, which is not meant."""
    page = False
    for node, role, found in nodes():
        page = page or role == "document web"
        if page and role in roles and (found == name or (role == "check box" and found.startswith(name + " "))):
            return node
    return None


def wait_text(text, seconds=20):
    return until(lambda: text in words(), seconds, f"the words {text!r}")


def press(name, seconds=20):
    node = until(lambda: find(name), seconds, f"a button {name!r}")
    until(lambda: node.get_state_set().contains(Atspi.StateType.ENABLED), seconds, f"{name!r} to be enabled")
    action = node.get_action_iface()
    assert action and action.do_action(0), f"{name!r} can not be pressed"
    time.sleep(0.4)


def dump():
    for _, role, name in nodes():
        print(f"  {role}: {name}" if name else f"  {role}")


class Desktop:
    """Keys and pictures from Mutter."""

    def __init__(self):
        self.input = None

    def keys(self, *names):
        service = "org.gnome.Mutter.RemoteDesktop"
        if not self.input:
            (self.input,) = call(service, "/org/gnome/Mutter/RemoteDesktop", f"{service}.CreateSession")
            call(service, self.input, f"{service}.Session.Start")
            time.sleep(0.5)
        codes = [KEYS.get(name) or ord(name) for name in names]
        for down, order in ((True, codes), (False, codes[::-1])):
            for code in order:
                call(service, self.input, f"{service}.Session.NotifyKeyboardKeysym", GLib.Variant("(ub)", (code, down)))
                time.sleep(0.05)
        time.sleep(0.6)

    def shot(self, path, monitor="Meta-0"):
        service = "org.gnome.Mutter.ScreenCast"
        (session,) = call(service, "/org/gnome/Mutter/ScreenCast", f"{service}.CreateSession", GLib.Variant("(a{sv})", ({},)))
        (stream,) = call(service, session, f"{service}.Session.RecordMonitor", GLib.Variant("(sa{sv})", (monitor, {})))
        loop, node = GLib.MainLoop(), []

        def added(_bus, _sender, _path, _interface, _signal, parameters):
            node.append(parameters.unpack()[0])
            loop.quit()

        watch = bus.signal_subscribe(None, f"{service}.Stream", "PipeWireStreamAdded", stream, None, Gio.DBusSignalFlags.NONE, added)
        call(service, session, f"{service}.Session.Start")
        GLib.timeout_add_seconds(5, loop.quit)
        loop.run()
        bus.signal_unsubscribe(watch)
        try:
            assert node, "the desktop gave no picture"
            subprocess.run(
                ["gst-launch-1.0", "-q", "pipewiresrc", f"path={node[0]}", "num-buffers=1", "!", "videoconvert", "!",
                 "pngenc", "!", "filesink", f"location={path}"],
                check=True, timeout=20,
            )
        finally:
            call(service, session, f"{service}.Session.Stop")
