<p align="center">
  <a href="docs/assets/wbeam.svg"><img src="docs/assets/wbeam.png" alt="WayBeam logo" width="104" height="104"></a>
</p>

<h1 align="center">WayBeam</h1>

<p align="center"><strong>A Linux display on your Android device, over USB.</strong></p>

<p align="center">
  <a href="#quick-start">Quick start</a> ·
  <a href="docs/README.md">Documentation</a> ·
  <a href="docs/repo-structure.md">Architecture</a> ·
  <a href="docs/agents.workflow.md">Development</a> ·
  <a href="https://github.com/ppotepa/WBeam/releases">Releases</a>
</p>

WayBeam captures an EVDI virtual display or a Wayland ScreenCast source, encodes
H.264/H.265 where supported, and streams to an Android decoder. The Rust daemon
owns capture and sessions; the Tauri desktop app handles setup and controls.
The standard USB path uses `adb reverse`, so it needs no Wi-Fi configuration.

**Status:** source development. Fedora 43 and Ubuntu 24.04 with GNOME Wayland
are release acceptance targets, not a claim of hardware certification. See the
[release checklist](docs/release-checklist.md) for the evidence required before
publication.

The application is now **WayBeam**. Existing package IDs, settings and service
names remain compatible; see [branding and upgrades](docs/BRANDING.md).

## Quick start

For this quick start, use a Linux Wayland session, a data-capable USB cable, and an Android device
with USB debugging enabled. **Android 5.0 / API 21+ is needed for the standard
`adb reverse` path.** The app's configured minimum is API 17; older devices need
a separately configured direct/tethered connection. See [Android setup](android/README.md).

```bash
git clone https://github.com/ppotepa/WBeam.git
cd WBeam

./install-waybeam --dry-run
./install-waybeam --backend wayland
./desktop.sh
```

The installer prepares the host, a systemd user service and Android onboarding.
Accept the USB debugging prompt on the device and the ScreenCast permission
dialog on the host. Source builds also require Rust/Cargo, Node/npm, a supported
JDK and the Android SDK; automatic provisioning differs by distribution.
Read the [installer guide](docs/INSTALLER_WIZARD.md) for prerequisites, EVDI
selection and the Debian/Ubuntu limits; use the [Fedora guide](docs/FEDORA_43_SETUP.md)
for its full bootstrap flow.

Already developing from a checkout? `./redeploy-local` rebuilds and deploys the
host, desktop and Android app. It stops the current daemon, replaces its user
service setup and deploys to connected devices; see the
[development workflow](docs/agents.workflow.md).

## Desktop preview

<p align="center">
  <a href="docs/screenshot.png"><img src="docs/screenshot.png" alt="WayBeam desktop showing a connected Android tablet, streaming state and service controls" width="320"></a>
</p>

<p align="center"><em>Repository screenshot from an earlier development build; labels and version numbers may differ from the current UI.</em></p>

## Using the panel

Turn the service on, connect a device by cable or with **Add a device over
Wi-Fi**, and let the panel install the app if it asks. Then choose what the
device shows:

- **Extend desktop** adds a new display.
- **Mirror a screen** shows a display you already have. It always goes through
  desktop screen sharing, so your desktop asks which screen to share.

Size, quality and the way of extending are in **Options** on the device's card.

### Touch

You can use the computer with your fingers:

| On the device | On the computer |
| --- | --- |
| Tap, or tap twice | Click, double click |
| Slide | Scroll. On a title bar: move the window |
| Tap, then press again and drag | Drag with the left mouse button: select text or files, move things |
| Tap with two fingers | Click with the right mouse button. In most programs you can also hold one finger |
| Pinch | Zoom, in programs that can |

A handle at the top edge of the device opens the bar with **Disconnect**.

- The first tap of "tap, then press again" is a real click. To select a link or a file
  name, begin next to it.
- GNOME's own programs, such as Text Editor, show a blue handle where you tapped, and
  pressing there again moves the handle. To select text in them, slide sideways.
- GNOME has gestures with three fingers. They don't work on a device that uses three
  fingers for gestures of its own, as many do. Turn those off in the device's settings,
  or tap **Activities** in the top bar.

- To use the whole desktop from the device, choose **Mirror a screen**, or extend the
  desktop with **Options > Make it the main screen**. The second one moves the top bar
  and the app menu to the device while it is connected. A plain extended display only
  shows the windows that you drag there.
- To type, turn on **Settings > Touch > Show the on-screen keyboard**. This is GNOME's
  own keyboard; it opens when you select a text field.
- New windows open on the device, because a touch also brings the mouse pointer there.
- If you keep a change in GNOME's display settings while the device is the main screen,
  GNOME remembers that too. Change it back there.
- It works on the GNOME desktop, on Android 7 or newer, over a cable or paired wireless
  debugging. Extending with touch needs the EVDI driver.
- It needs a permission once: **Settings > Touch > Allow touch**, or
  `sudo ./waybeam deps touch install`. The permission belongs to your user account, so
  afterwards every program that you run can imitate a keyboard and a mouse. Steam sets
  the same one. `sudo ./waybeam deps touch remove` takes it back.
- **Options** switches touch off for a device. Do that on Wi-Fi networks you do not
  trust, or use a cable: see the [security notes](docs/SECURITY_RELEASE.md#touch).

## Capture paths

| Path | When to use it | Requirements and limits |
| --- | --- | --- |
| **Wayland Portal** (`wayland_portal`) | Capture a source offered by the compositor | ScreenCast portal, PipeWire and user consent. Every portal can mirror; adding a display needs its "virtual" source, which GNOME 43 (Debian 12), for example, does not have. The installer calls this option `wayland`. |
| **EVDI** (`evdi`) | Create and capture a virtual display | A compatible kernel module and `libevdi`, device permissions and an EVDI-enabled streamer. See the [setup guide](docs/EVDI_SETUP_GUIDE.md) and [compatibility matrix](docs/EVDI_COMPATIBILITY_MATRIX.md). |
| **X11 — legacy** | Retained implementation and historical diagnostics | Remains in the repository. It is outside the current release UI, automatic selection and supported runtime paths. |

With **Automatic** in Options, Extend desktop uses EVDI when it is ready and you want
touch or the main screen, or when Wayland Portal can't add a display or does not answer.
Otherwise it uses Wayland Portal. A successful
dependency check does not prove that capture or Android decoding works; confirm
an actual moving image on the device.

## Everyday commands

Run from the repository root:

| Task | Command |
| --- | --- |
| Open the desktop app | `./desktop.sh` |
| Rerun Android onboarding | `./waybeam device setup` |
| Check daemon and device versions | `./waybeam host status` · `./waybeam version doctor` |
| Inspect active streams | `./waybeam watch streaming --once` |
| Check EVDI prerequisites | `./waybeam deps virtual check --json` |
| Allow or forbid touch | `sudo ./waybeam deps touch install` · `sudo ./waybeam deps touch remove` |
| Tune encoding profiles | `./waybeam host tuner` |
| Show all CLI groups | `./waybeam help` |

For a persistent daemon, use `systemctl --user status wbeam-daemon.service`.
`./waybeam host run` is a separate foreground mode. Configuration and log locations are
in the [repository guide](docs/repo-structure.md#runtime-files).

## Troubleshooting

| Symptom | First check |
| --- | --- |
| Device missing or unauthorized | Run `adb devices`; unlock the device and accept USB debugging. |
| Connected, but no image | Check `./waybeam host status`, `./waybeam version doctor` and `./waybeam watch streaming --once`; confirm Portal consent or EVDI readiness. |
| Touch does nothing | Look in **Settings > Touch** and in the device's **Options**. The reason is in the service's [log file](docs/repo-structure.md#runtime-files), on lines with `wbeam-input`, or, if the panel held touch back, in its `connect` log. |
| EVDI does not start | Run `bash scripts/evdi-diagnose.sh --verbose`; follow the [EVDI guide](docs/EVDI_SETUP_GUIDE.md). |
| Memory grows with each stream start (EVDI 1.12.0, Debian 12) | Restart the computer after many starts, or install EVDI 1.13.1 or later; see the [compatibility matrix](docs/EVDI_COMPATIBILITY_MATRIX.md). |
| Encoder or desktop dependencies missing | Follow the distribution prerequisites in the [installer guide](docs/INSTALLER_WIZARD.md) or [Fedora guide](docs/FEDORA_43_SETUP.md). |

The control API and video TCP listener both default to loopback (`127.0.0.1`),
on ports `5001` and `5000`. Direct/LAN access needs explicit opt-in for each
listener. Read the
[security and network model](docs/SECURITY_RELEASE.md) before using a direct/LAN
connection or changing bind settings.

## Uninstall

1. Stop the background service and remove it. In the panel, open **Settings**, then
   **Background service**, and choose **Remove**. Or run:

   ```bash
   systemctl --user disable --now wbeam-daemon.service
   rm ~/.config/systemd/user/wbeam-daemon.service
   systemctl --user daemon-reload
   ```

2. Remove the package: `sudo apt remove wbeam` on Debian or Ubuntu, `sudo dnf remove wbeam`
   on Fedora.
3. Remove the app from the phone or tablet: `adb uninstall com.wbeam`.
4. Remove the system files that setup created, then reload the udev rules:

   ```bash
   sudo rm -f /etc/modules-load.d/wbeam-evdi.conf /etc/modprobe.d/wbeam-evdi.conf \
     /etc/udev/rules.d/70-wbeam-evdi.rules \
     /etc/modules-load.d/wbeam-touch.conf /etc/udev/rules.d/70-wbeam-touch.rules \
     /etc/ld.so.conf.d/displaylink-evdi.conf
   sudo udevadm control --reload-rules
   sudo ldconfig
   ```

   The last file exists only on Fedora, and only when setup found the DisplayLink
   `libevdi.so` in `/usr/libexec/displaylink` and the linker did not already know
   `libevdi`. The `rm` is harmless when the file is absent. The EVDI module stays
   loaded until the next restart. Packages that the installer added, such
   as `evdi-dkms`, stay installed; remove them with your package manager if you no
   longer need them.

## Documentation and licensing

The [documentation index](docs/README.md) covers setup, architecture, the live
wire/telemetry contract, testing, signing and release acceptance.

Cargo and RPM metadata declare MIT, but the repository has no root `LICENSE`
file. Publication requires the owner to confirm the terms and add that file;
packaging metadata alone is not a license grant.
