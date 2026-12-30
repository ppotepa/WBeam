"""Takes the panel's pictures for the documents, docs/images/panel-*.png, on a real
GNOME desktop: only the window, light, English, two device pixels per point.

try-panel.sh runs it in place of its trial with WBEAM_TEST_PICTURES=DIR. It needs
python3-pillow too, and `--hostname my-computer` to give the computer that name.
"""
import os
import re
import subprocess
import sys
import time
from pathlib import Path

from gi.repository import GLib
from PIL import Image, ImageChops, ImageDraw

import panel_ui as ui

here = Path(__file__).resolve().parent
runtime = Path(os.environ["XDG_RUNTIME_DIR"])
fake = Path(os.environ["WBEAM_FAKE_ADB"])
out = Path(os.environ["WBEAM_TEST_PICTURES"])
installed = Path("/usr/lib/waybeam")
ui.KEYS["F10"] = 0xFFC7
desk = ui.Desktop()
EXTEND = "Extend desktop to My tablet"
STOP = "Stop My tablet"
# The top bar of the desktop, in pixels of the picture.
BAR = 72
DISPLAY = ("org.gnome.Mutter.DisplayConfig", "/org/gnome/Mutter/DisplayConfig")


def setting(schema, key, value):
    subprocess.run(["gsettings", "set", f"org.gnome.{schema}", key, value], check=True)


def two_pixels_per_point():
    state = ui.call(*DISPLAY, f"{DISPLAY[0]}.GetCurrentState")
    connector, modes = state[1][0][0][0], state[1][0][1]
    mode = next(mode[0] for mode in modes if mode[6].get("is-current"))
    wanted = (state[0], 1, [(0, 0, 2.0, 0, True, [(connector, mode, {})])], {})
    ui.call(*DISPLAY, f"{DISPLAY[0]}.ApplyMonitorsConfig", GLib.Variant("(uua(iiduba(ssa{sv}))a{sv})", wanted))


def screen():
    """The desktop as a picture, and the box of the window on it. The background
    is pure magenta, which nothing of the panel is; shadows only darken it."""
    time.sleep(1.5)
    path = runtime / "try/screen.png"
    desk.shot(str(path))
    image = Image.open(path).convert("RGB")
    green = image.getchannel("G").point(lambda value: 255 if value >= 30 else 0)
    ImageDraw.Draw(green).rectangle((0, 0, image.width, BAR), fill=0)
    return image, green.getbbox()


def keep(image, name, shape=None):
    """256 colours keep the file small; outside `shape` it is transparent."""
    colours = image.quantize(255, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)
    colours.putpalette((colours.getpalette() + [0] * 768)[:768])
    if shape:
        colours.paste(255, (0, 0), shape.point(lambda value: 255 if value < 128 else 0))
        colours.info["transparency"] = 255
    colours.save(out / f"panel-{name}.png", optimize=True)
    print(f"[pictures] panel-{name}.png {image.width}x{image.height}", flush=True)


def window(name):
    """The window below its title bar, down to where its content ends."""
    image, (left, top, right, bottom) = screen()
    assert right - left == 960, f"the window is {right - left} pixels wide"
    # The window is 720 points high here, the rest above that is the title bar.
    content = image.crop((left, bottom - 1440, right, bottom))
    page = Image.new("RGB", content.size, content.getpixel((4, content.height - 40)))
    ends = ImageChops.difference(content, page).crop((8, 0, content.width - 8, content.height - 8)).getbbox()[3]
    keep(content.crop((0, 0, content.width, min(content.height, ends + 32))), name)


def dialog(name):
    """The open dialog alone: the only bright thing over the darkened window."""
    image, (left, top, right, bottom) = screen()
    # Below the title bar, which is bright too.
    content = image.crop((left, top + 110, right, bottom))
    red, green, blue = content.split()
    bright = ImageChops.darker(red, ImageChops.darker(green, blue)).point(lambda value: 255 if value >= 180 else 0)
    box = content.crop(bright.getbbox())
    corners = Image.new("L", box.size, 0)
    ImageDraw.Draw(corners).rounded_rectangle((0, 0, box.width - 1, box.height - 1), radius=28, fill=255)
    keep(box, name, corners)


def launches():
    try:
        return [line for line in (fake / "launches").read_text().splitlines() if "wbeam_key" in line]
    except OSError:
        return []


def failed(*error):
    """What the panel showed when something did not happen."""
    sys.__excepthook__(*error)
    print(f"[pictures][FAIL] the window says:\n{ui.words()}", flush=True)
    desk.shot(str(out / "failed.png"))


sys.excepthook = failed
out.mkdir(parents=True, exist_ok=True)
setting("desktop.background", "picture-options", "none")
setting("desktop.background", "color-shading-type", "solid")
setting("desktop.background", "primary-color", "#ff00ff")
setting("desktop.interface", "enable-animations", "false")
two_pixels_per_point()

version = (installed / "VERSION.txt").read_text().split("=")[1].strip().removesuffix("-test")
(installed / "VERSION.txt").write_text(f"WBEAM_VERSION={version}\n")
(fake / "installed").write_text(f"{version}\n")
(fake / "devices").write_text("")
subprocess.Popen(["waybeam-desktop"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
ui.until(lambda: ui.find("Install and turn on"), 30, "the set-up button")
ui.press("Install and turn on")
ui.wait_text("Connect an Android device", 40)
time.sleep(3)
window("connect")

(fake / "devices").write_text("TESTPAD1\tdevice\n")
ui.until(lambda: ui.find(EXTEND), 30, "the offer to extend")
time.sleep(3)
window("ready")


def started():
    # A slow read of the devices makes the panel refuse a press; a person presses again.
    if not launches() and ui.find(EXTEND):
        ui.press(EXTEND)
        time.sleep(5)
    return launches()


launch = ui.until(started, 60, "the app to be opened on the device")[-1]
port, key = re.search(r"--ei wbeam_stream_port (\d+) --es wbeam_key ([0-9a-f]{32})", launch).groups()
with open(runtime / "try/client.json", "wb") as log:
    client = subprocess.Popen(
        ["python3", str(here / "picture_client.py"), port, key, "60",
         "--report", f"http://127.0.0.1:5001/v1/client-metrics?serial=TESTPAD1&stream_port={port}"],
        stdout=log, stderr=log)
time.sleep(5)
# Something that moves on the new display, so that there is a rate to show.
moving = subprocess.Popen(["python3", "-W", "ignore", str(here / "touch_window.py"), "40", "busy", "16"],
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
ui.until(lambda: re.search(r"fps, .*Mbit/s, \d+ ms", ui.words()), 40, "the rate and the delay")
time.sleep(8)
window("live")
print("[pictures]", re.search(r"\d+ × .*delay", ui.words()).group(0), flush=True)
moving.kill()
ui.press(STOP)
ui.until(lambda: ui.find(EXTEND), 30, "extend again")
client.kill()

# As high as the desktop, so that a long dialog needs no scrolling.
desk.keys("Alt", "F10")
time.sleep(2)
ui.press("Options for My tablet")
dialog("options")
desk.keys("Escape")
ui.press("Settings")
ui.wait_text("About this computer")
time.sleep(3)
dialog("settings")
desk.keys("Escape")
desk.keys("Alt", "F10")
(fake / "mdns").write_text("adb-TESTPAD2-abc\t_adb-tls-connect._tcp.\t192.168.1.20:41234\n")
ui.press("Add a device over Wi-Fi")
ui.until(lambda: ui.find("Connect 192.168.1.20:41234"), 40, "a found device")
ui.press("Pair with a QR code")
time.sleep(3)
dialog("wifi")
total = sum(path.stat().st_size for path in out.glob("panel-*.png"))
print(f"[pictures] {total // 1024} KB in all", flush=True)
