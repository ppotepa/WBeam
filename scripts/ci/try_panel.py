"""What try-panel.sh proves: a person's way through the panel, from the first start."""
import json
import os
import re
import shutil
import signal
import struct
import subprocess
import sys
import time
from pathlib import Path

import panel_ui as ui
import picture_client as app

here = Path(__file__).resolve().parent
runtime = Path(os.environ["XDG_RUNTIME_DIR"])
fake = Path(os.environ["WBEAM_FAKE_ADB"])
shots = Path(os.environ["WBEAM_PANEL_SHOTS"])
installed = Path("/usr/lib/waybeam")
version = (installed / "VERSION.txt").read_text().split("=", 1)[1].strip()
gnome, kde, sway = (sys.argv[1] == name for name in ("gnome", "kde", "sway"))
desk = ui.Desktop()
background = []
CABLE = "TESTPAD1\tdevice\n"
EXTEND = "Extend desktop to Test Slate"
STOP = "Stop Test Slate"
MIRROR = "Mirror a screen on Test Slate"


def step(text):
    print(f"[panel] {text}", flush=True)


def shot(name):
    if gnome or sway:
        time.sleep(0.5)
        path = str(shots / f"{name}.png")
        desk.shot(path) if gnome else subprocess.run(["grim", path], check=True)


def spawn(command, out=None, **env):
    log = open(out or runtime / "try/programs.log", "ab")
    child = subprocess.Popen(command, stdout=log, stderr=log, env={**os.environ, **env})
    background.append(child)
    return child


def panels():
    """The panel's processes by id, without what they started."""
    found = []
    for entry in Path("/proc").iterdir():
        if entry.name.isdigit():
            try:
                words = (entry / "cmdline").read_bytes().split(b"\0")
                alive = (entry / "stat").read_text().rsplit(")", 1)[1].split()[0] != "Z"
            except OSError:
                continue
            if alive and words[0].endswith(b"wbeam-desktop-tauri"):
                found.append(int(entry.name))
    return found


def shown():
    return ui.windows() > 0


def start_panel(*arguments, **env):
    spawn(["waybeam-desktop", *arguments], **env)
    ui.until(panels, what="the panel's process")


def quit_panel():
    for pid in panels():
        os.kill(pid, signal.SIGTERM)
    ui.until(lambda: not panels() and not shown(), what="the panel to end")
    for child in background:
        child.poll()


def show_again():
    spawn(["waybeam-desktop"])
    ui.until(shown, what="the window")


def close_window():
    """As a person does it, with the desktop's own shortcut."""
    if sway:
        subprocess.run(["swaymsg", '[app_id="wbeam-desktop-tauri"] kill'], check=True, capture_output=True)
    else:
        desk.keys("Alt", "F4")
    ui.until(lambda: not shown(), what="the window to hide")


def starts():
    """The times the panel opened the app for a picture, each with its key. After
    Stop it opens the app once more, without one."""
    try:
        return [line for line in (fake / "launches").read_text().splitlines() if "wbeam_key" in line]
    except OSError:
        return []


def layout():
    """The connected screens and which of them is the main one."""
    if sway:
        out = subprocess.run(["swaymsg", "-t", "get_outputs", "-r"], capture_output=True, text=True).stdout
        names = [output["name"] for output in json.loads(out) if output["active"]]
        # Sway has no main screen.
        return names, names[0]
    if kde:
        out = subprocess.run(["kscreen-doctor", "-j"], capture_output=True, text=True).stdout
        outputs = [output for output in json.loads(out)["outputs"] if output["enabled"]]
        main = next((output for output in outputs if output["priority"] == 1), outputs[0])
        return [output["name"] for output in outputs], main["name"]
    state = ui.call("org.gnome.Mutter.DisplayConfig", "/org/gnome/Mutter/DisplayConfig",
                    "org.gnome.Mutter.DisplayConfig.GetCurrentState")
    main = next(logical[5][0][0] for logical in state[2] if logical[4])
    return [monitor[0][0] for monitor in state[1]], main


def displays():
    return len(layout()[0])


def service(path, *more):
    header = f"@{runtime}/wbeam-api-header"
    out = subprocess.run(["curl", "-sS", "--noproxy", "*", "--max-time", "5", "-H", header, *more,
                          f"http://127.0.0.1:5001/v1/{path}"], capture_output=True, text=True).stdout
    return json.loads(out) if out else {}


def picture_from(launch, seconds):
    """The stand-in app asks for the picture with what the panel told "the app"."""
    port, key = re.search(r"--ei wbeam_stream_port (\d+) --es wbeam_key ([0-9a-f]{32})", launch).groups()
    out = runtime / "try/client.json"
    out.unlink(missing_ok=True)
    return spawn(["python3", str(here / "picture_client.py"), port, key, str(seconds)], out=out), out, port


def extend():
    seen = len(starts())
    ui.press(EXTEND)
    ui.until(lambda: len(starts()) > seen, what="the app to be opened on the device")
    return starts()[-1]


def turn(launch):
    """The device is turned, as the app says it, and the app connects until the picture has that shape."""
    port, key = re.search(r"--ei wbeam_stream_port (\d+) --es wbeam_key ([0-9a-f]{32})", launch).groups()
    deadline, turned = time.monotonic() + 40, None
    while time.monotonic() < deadline:
        try:
            link = app.Connection(int(port), key, min(deadline, time.monotonic() + 5))
            turned = turned or (link.height, link.width)
            link.send(app.AUTH, b"\x03")
            link.send(app.VIEW, struct.pack(">HH", *turned))
            while True:
                _, _, _, number, _, size = app.FRAME.unpack(link.read(app.FRAME.size))
                link.read(size)
                link.send(app.SHOWN, struct.pack(">I", number))
                if (link.width, link.height) == turned:
                    return turned
        except (OSError, TimeoutError):
            time.sleep(0.5)
    raise AssertionError("the picture never took the turned shape")


def usage():
    """Memory (MB) and processor seconds of the panel with its web view."""
    found = {}
    for entry in Path("/proc").iterdir():
        if entry.name.isdigit():
            try:
                found[int(entry.name)] = (entry / "stat").read_text().rsplit(")", 1)[1].split()
            except OSError:
                continue
    tree = set(panels())
    while True:
        more = {pid for pid, fields in found.items() if int(fields[1]) in tree} - tree
        if not more:
            break
        tree |= more
    memory, own, started = 0, 0, 0
    for pid in tree & set(found):
        own += int(found[pid][11]) + int(found[pid][12])
        # What it started and collected: adb, systemctl, curl.
        started += int(found[pid][13]) + int(found[pid][14])
        try:
            rollup = Path(f"/proc/{pid}/smaps_rollup").read_text()
            memory += int(re.search(r"^Pss:\s+(\d+)", rollup, re.M).group(1))
        except (OSError, AttributeError):
            pass
    ticks = os.sysconf("SC_CLK_TCK")
    return memory / 1024, own / ticks, started / ticks


def asked():
    files = (fake / "calls", runtime / "systemctl/calls")
    return sum(len(path.read_text().splitlines()) for path in files if path.exists())


def measure(label, seconds=30):
    time.sleep(3)
    _, own, started = usage()
    calls = asked()
    time.sleep(seconds)
    memory, own_after, started_after = usage()
    step(f"speed, {label}: {memory:.0f} MB, processor {100 * (own_after - own) / seconds:.1f}% of one core"
         f" and {100 * (started_after - started) / seconds:.1f}% in what it runs,"
         f" {60 * (asked() - calls) / seconds:.0f} adb and systemctl calls a minute")


def failed(*error):
    """What the panel showed when something did not happen."""
    sys.__excepthook__(*error)
    print(f"[panel][FAIL] the window says:\n{ui.words()}", flush=True)
    shot("failed")


sys.excepthook = failed
(fake / "devices").write_text(CABLE)
(fake / "installed").write_text(version + "\n")
computer = Path("/proc/sys/kernel/hostname").read_text().strip()

if os.environ.get("WBEAM_TEST_PORT_TAKEN"):
    # The set-up button starts a service that can't have its port.
    start_panel()
    ui.wait_text("Another account on this computer uses port 5001", 30)
    ui.press("Start again")
    time.sleep(8)
    ui.wait_text("Another account on this computer uses port 5001")
    assert "restart it in Settings" not in ui.words(), "a restart would not help"
    shot("port-taken")
    step("ok: says that another account has the port, also with the service set to run")
    # What the panel says to do.
    config = Path.home() / ".config/wbeam/wbeam.conf"
    config.parent.mkdir(parents=True, exist_ok=True)
    config.write_text("WBEAM_CONTROL_PORT=5101\nWBEAM_STREAM_PORT=5100\n")
    ui.press("Start again")
    ui.until(lambda: ui.find(EXTEND), 40, "the offer to extend on the other ports")
    assert "Another account" not in ui.words()
    launch = extend()
    assert "--ei wbeam_stream_port 51" in launch, launch
    client, seen, _ = picture_from(launch, 12)
    client.wait(timeout=40)
    assert json.loads(seen.read_text())["frames"] >= 1
    ui.press(STOP)
    step("ok: with other ports, as it says, there is a picture")
    quit_panel()
    sys.exit(0)

# The first start: nothing is set up, one button does it.
began = time.monotonic()
start_panel()
ui.until(lambda: ui.find("Install and turn on"), 30, "the set-up button")
step(f"speed, start: the window can be used after {time.monotonic() - began:.1f} s")
ui.wait_text(f"Android devices as displays for {computer}")
if kde:
    # KWin's test screen has no place in the order; a real main screen is its first.
    subprocess.run(["kscreen-doctor", f"output.{layout()[1]}.priority.1"], check=True, capture_output=True)
own_screen = layout()[1]
shot("01-first-start")
ui.press("Install and turn on")
if kde:
    # KDE lets the streamer add a display only once a desktop file names it.
    ui.wait_text("KDE is not ready yet", 30)
    shot("02-kde-not-ready")
    entry = Path.home() / ".local/share/applications/waybeam-streamer.desktop"
    entry.parent.mkdir(parents=True, exist_ok=True)
    entry.write_text(re.sub(r"(?m)^Exec=.*", f"Exec={installed}/bin/wbeamd-streamer",
                            (here / "../../config/waybeam-streamer.desktop").read_text()))
    ui.until(lambda: "KDE is not ready yet" not in ui.words(), 60, "KDE to allow the streamer")
    step("ok: KDE says what is missing, and notices when it no longer is")
ui.until(lambda: ui.find(EXTEND), 30, "the offer to extend")
assert service("health")["build_revision"] == version
assert (runtime / "systemctl/enabled").exists(), "the service would not start with the session"
step("ok: one press on the first start turns the service on")
shot("02-service-on")

# Extend, fetch the picture as the app does, stop.
launch = extend()
assert launch.startswith("TESTPAD1\t"), launch
client, seen, _ = picture_from(launch, 12)
ui.until(lambda: displays() == 2, what="a second display")
ui.until(lambda: ui.find(STOP), 30, "Stop")
time.sleep(5)
shot("03-picture")
client.wait(timeout=40)
picture = json.loads(seen.read_text())
assert picture["frames"] >= 1 and picture["starts_with_keyframe"], picture
step(f"ok: Extend gives a {picture['size'][0]}x{picture['size'][1]} picture to the app with the panel's key")
ui.press(STOP)
ui.until(lambda: displays() == 1, what="the display to go")
ui.until(lambda: ui.find(EXTEND), what="the offer to extend again")
assert len(starts()) == 1
step("ok: Stop ends it")

# Mirroring shows the screen there is, without a question from the desktop.
# Sway has that only through its portal.
if not sway or Path("/usr/share/xdg-desktop-portal/portals/wlr.portal").exists():
    seen_before = len(starts())
    ui.press(MIRROR)
    ui.until(lambda: len(starts()) > seen_before, what="the app to be opened for the mirror")
    client, seen, _ = picture_from(starts()[-1], 12)
    ui.until(lambda: ui.find(STOP), 30, "Stop")
    client.wait(timeout=40)
    picture = json.loads(seen.read_text())
    assert picture["frames"] >= 1 and displays() == 1, picture
    ui.press(STOP)
    ui.until(lambda: ui.find(MIRROR), 30, "the offer to mirror again")
    step(f"ok: Mirror gives a {picture['size'][0]}x{picture['size'][1]} picture of the screen, without a question")
else:
    ui.press(MIRROR)
    ui.wait_text("xdg-desktop-portal-wlr", 60)
    shot("03-no-portal")
    assert displays() == 1
    step("ok: without Sway's portal, Mirror says what to install")

if sway:
    ui.press("Options for Test Slate")
    ui.wait_text("Picture quality")
    assert "main screen" not in ui.words(), "Sway has no main screen to offer"
    shot("03-options")
    ui.press("Cancel")
    launch = extend()
    client, seen, _ = picture_from(launch, 15)
    ui.until(lambda: displays() == 2, what="a second display")
    ui.until(lambda: ui.find(STOP), 30, "Stop")
    client.wait(timeout=40)
    width, height = turn(launch)
    time.sleep(5)
    assert displays() == 2
    step(f"ok: turned to {width}x{height}")
    ui.press(STOP)
    ui.until(lambda: displays() == 1, what="the display to go")
else:
    # The new display as the main screen, and the old one back after Stop.
    ui.press("Options for Test Slate")
    ui.press("Make it the main screen")
    ui.press("Save")
    launch = extend()
    client, seen, _ = picture_from(launch, 15)
    ui.until(lambda: displays() == 2 and layout()[1] != own_screen, 30, "the new display to become the main screen")
    ui.until(lambda: ui.find(STOP), 30, "Stop")
    client.wait(timeout=40)
    width, height = turn(launch)
    time.sleep(5)
    assert displays() == 2 and layout()[1] != own_screen, f"turned, the main screen is {layout()[1]}"
    step(f"ok: turned to {width}x{height}, the added display is still the main screen")
    ui.press(STOP)
    ui.until(lambda: layout() == ([own_screen], own_screen), 30, "the old main screen")
    step("ok: the added display becomes the main screen, and the old one is back after Stop")
    ui.press("Options for Test Slate (changed)")
    ui.press("Make it the main screen")
    ui.press("Save")
    ui.until(lambda: ui.find("Options for Test Slate"), what="the options as before")

# Closing the window, once the user wants it to stay.
ui.press("Settings")
ui.press("Keep running in the background")
ui.until(lambda: ui.find("Start when you log in"), what="the start at login")
ui.press("Start when you log in")
if not gnome:
    assert "on-screen keyboard" not in ui.words(), "the keyboard switch is a setting of GNOME"
if sway:
    ui.wait_text("exec waybeam-desktop --hidden")
autostart = Path.home() / ".config/autostart/waybeam.desktop"
ui.until(autostart.exists, what="the login file")
shot("04-settings")
ui.press("Close")
if not kde:
    before = panels()
    close_window()
    assert panels() == before, "closing ended the program"
    second = spawn(["waybeam-desktop"])
    ui.until(shown, what="the window to come back")
    second.wait(timeout=10)
    assert panels() == before, "a second panel runs"
    step("ok: closing hides the window, a second start shows the same one")

    # A picture that ends without the user's doing is said while nobody looks.
    notices = runtime / "try/notices"
    spawn(["dbus-monitor", "--session",
           "type='method_call',interface='org.freedesktop.Notifications',member='Notify'"], out=notices)
    client, seen, port = picture_from(extend(), 100)
    ui.until(lambda: ui.find(STOP), 30, "Stop")
    measure("a picture runs, window shown")
    close_window()
    measure("a picture runs, window hidden")
    service(f"stop?serial=TESTPAD1&stream_port={port}", "-X", "POST")
    ui.until(lambda: "The picture on Test Slate stopped" in notices.read_text(), 30, "a notification")
    step("ok: a notification says that the picture stopped")
    client.kill()
    measure("hidden, nothing runs")
    show_again()

# "Start when it is connected", also while the window is hidden.
ui.press("Options for Test Slate")
ui.press("Start when it is connected")
ui.press("Save")
if not kde:
    close_window()
(fake / "devices").write_text("")
time.sleep(10)
before_plug = len(starts())
(fake / "devices").write_text(CABLE)
began = time.monotonic()
ui.until(lambda: len(starts()) > before_plug, 40, "a start by itself")
step(f"ok: connected again, it starts by itself after {time.monotonic() - began:.1f} s")
ui.until(lambda: displays() == 2, what="a second display")
show_again()
ui.until(lambda: ui.find(STOP), what="Stop")
ui.press(STOP)
ui.until(lambda: displays() == 1, what="the display to go")
time.sleep(8)
assert len(starts()) == before_plug + 1, "stopped, it started again"
step("ok: Stop holds it until the next connection")
# Off again, or every later start of the panel would start a picture too.
ui.press("Options for Test Slate (changed)")
ui.press("Start when it is connected")
ui.press("Save")
ui.until(lambda: ui.find("Options for Test Slate"), what="the options as before")

# The start at login: the desktop's own way of opening that file.
quit_panel()
spawn(["gio", "launch", str(autostart)])
ui.until(panels, what="the login start to start the program")
time.sleep(8)
assert not shown(), "the login start opened a window"
assert b"--hidden" in Path(f"/proc/{panels()[0]}/cmdline").read_bytes()
measure("started hidden at login")
spawn(["waybeam-desktop", "--hidden"])
time.sleep(3)
assert not shown() and len(panels()) == 1, "a second hidden start showed the window"
show_again()
step("ok: the login start runs without a window, and a start by the user shows it")

# Wireless debugging, announced the way Android does it.
wireless = []
if shutil.which("avahi-publish") and Path("/usr/bin/adb").exists():
    # The pretend tablet has an address of its own, one kept for examples.
    spawn(["avahi-publish", "-a", "-R", "testpad2.local", "192.0.2.44"])

    def announce(name, kind, port):
        spawn(["avahi-publish", "-s", "-H", "testpad2.local", name, kind, str(port)])

    announce("adb-TESTPAD2-abc", "_adb-tls-connect._tcp", 41234)
    ui.press("Add a device over Wi-Fi")

    def offered():
        names = (name for _, role, name in ui.nodes() if "button" in role)
        return next((name for name in names if re.match(r"Connect [\d.]+:41234$", name)), None)

    connect = ui.until(offered, 40, "the device in the Wi-Fi window")
    address = connect.split()[1]
    shot("05-wifi-found")
    ui.press("Pair with a QR code")
    if gnome and shutil.which("zbarimg"):
        # A camera's view of the code, as the device would read it.
        scanned = shots / "06-wifi-qr.png"

        def scan():
            desk.shot(str(scanned))
            out = subprocess.run(["zbarimg", "-q", "--raw", str(scanned)], capture_output=True, text=True).stdout
            return re.match(r"WIFI:T:ADB;S:([\w-]+);P:(\w+);;", out.strip())

        name, password = ui.until(scan, 20, "a readable QR code").groups()
        announce(name, "_adb-tls-pairing._tcp", 37123)
        ui.wait_text("Paired. Now connect.", 40)
        paired, secret = (fake / "pairings").read_text().split()
        assert paired == "192.0.2.44:37123" and secret == password, "adb pair got something else"
        wireless.append(password)
        step("ok: the QR code pairs with the device that scanned it")
        shot("07-wifi-paired")
    ui.press(connect)
    ui.until(lambda: not ui.find("Pair with a QR code"), 30, "the Wi-Fi window to close")
    ui.wait_text("Wi-Fi, Android 16")
    assert address == "192.0.2.44:41234", address
    wireless += ["192.0.2.44", "adb-TESTPAD2-abc"]
    step("ok: a device found on the network connects")
    shot("08-two-devices")
else:
    step("left out: no avahi or adb here, so no search of the network")

# The problem report names nobody.
ui.press("Settings")
ui.press("Save the report")
saved = ui.until(lambda: re.search(r"Saved to (\S+\.txt)", ui.words()), 40, "the report").group(1)
report = Path(saved).read_text()
keys = [line.split()[-1] for line in starts()]
private = ["TESTPAD1", "somebody", computer, *keys, *wireless]
found = [value for value in private if value in report]
assert not found, f"the report has {found}: " + next(line for line in report.splitlines() if found[0] in line)
assert "Test Slate" in report and "== service log ==" in report
step(f"ok: the report ({len(report.splitlines())} lines) has none of {len(private)} planted values")
ui.press("Close")

# Polish, chosen by the system's language.
quit_panel()
start_panel(LANG="pl_PL.UTF-8")
ui.until(lambda: ui.find("Rozszerz pulpit na Test Slate"), 30, "the Polish panel")
ui.wait_text("Dodaj urządzenie przez Wi-Fi")
assert "Extend desktop" not in ui.words()
shot("09-polish")
ui.press("Ustawienia")
ui.wait_text("Zgłoś problem")
shot("10-polish-settings")
ui.press("Zamknij")
step("ok: Polish with LANG=pl_PL.UTF-8")

# A package update: the running service is older than what is installed now.
quit_panel()
start_panel()
ui.until(lambda: ui.find(EXTEND), 30, "the panel")
(installed / "VERSION.txt").write_text("WBEAM_VERSION=99.0.0-test\n")
(fake / "installed").write_text("99.0.0-test\n")
ui.until(lambda: service("health").get("build_revision") == "99.0.0-test", 60, "the service to be updated")
# The panel reads the device again a moment after the new service answers.
ui.until(lambda: ui.find(EXTEND) and "needs an update" not in ui.words(), 40, "the offer to extend, with nothing to update")
step("ok: an older service is updated by itself")
quit_panel()
step("PASS")
