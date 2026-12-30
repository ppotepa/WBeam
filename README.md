<p align="center">
  <a href="docs/assets/wbeam.svg"><img src="docs/assets/wbeam.png" alt="WayBeam logo" width="96" height="96"></a>
</p>

<h1 align="center">WayBeam</h1>

<p align="center"><strong>Your Android tablet or phone as a display for Linux, with touch.</strong></p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#first-picture">First picture</a> ·
  <a href="docs/USER_GUIDE.md">User guide</a> ·
  <a href="docs/WINDOWS.md">Windows preview</a> ·
  <a href="#if-something-does-not-work">Help</a> ·
  <a href="docs/README.md">All documentation</a>
</p>

<p align="center">
  <img src="docs/images/extended-desktop.png" alt="A Linux desktop with a code editor and the WayBeam panel, and next to it a tablet that shows another window of the same desktop" width="860">
</p>

<p align="center"><em>One desktop on two screens: the computer on the left, a tablet on the right.</em></p>

- **Extend the desktop.** The device becomes one more display. Drag windows to it.
- **Mirror a screen.** The device shows a display that you already have.
- **Touch.** Tap, scroll, drag and pinch on the device to use the computer.
- **Cable or Wi-Fi.** Both go through Android's own debugging connection (`adb`).
- **Several devices at once**, each with its own size, quality and touch setting.

The computer runs a small background service. A panel window starts and stops the
picture, and an app on the device shows it.

## What works where

| | Fedora 43 (GNOME 49) | Debian 12 (GNOME 43) | Ubuntu 24.04 (GNOME) | Other Wayland desktops |
| --- | --- | --- | --- | --- |
| Extend the desktop | Yes | Yes, with the EVDI driver | Expected, not tested yet | Not tested |
| Mirror a screen | Yes | Yes | Expected, not tested yet | Not tested |
| Touch | Yes | Yes | Expected, not tested yet | No, GNOME only |

"Yes" means tried with one real tablet and a virtual computer. It is not a promise for every
graphics card and kernel. On Ubuntu 24.04 the installation below was tried up to the finished
programs, but not yet with a picture on a device.
X11 sessions are not supported.

**On the device** you need Android 5 or newer for a cable, Android 7 for touch and
Android 11 for Wi-Fi. For Android 4.2 to 4.4 see the [Android notes](android/README.md#compatibility-and-transport).

## Install

There are no ready packages yet, so you build WayBeam from source. The installer does most
of it. Run everything as your normal user; it asks for the administrator password when
it needs it.

### 1. Prepare the computer

**Fedora:** `sudo dnf install git` is enough. The installer brings the rest.

**Debian 12 and Ubuntu 24.04:** the installer adds the video libraries, but these tools must be
there first:

```bash
sudo apt update
sudo apt install git curl unzip adb nodejs npm openjdk-17-jdk-headless \
  libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev

# Rust. The version in the system packages is too old.
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
. "$HOME/.cargo/env"

# Android command-line tools, needed to build the app. The last line shows Google's licenses.
mkdir -p ~/Android/Sdk/cmdline-tools
curl -fLo /tmp/android-tools.zip https://dl.google.com/android/repository/commandlinetools-linux-14742923_latest.zip
unzip -q /tmp/android-tools.zip -d /tmp/android-tools
mv /tmp/android-tools/cmdline-tools ~/Android/Sdk/cmdline-tools/latest
~/Android/Sdk/cmdline-tools/latest/bin/sdkmanager --licenses
```

### 2. Prepare the device

1. Open **Settings**, then **About**, and tap **Build number** seven times. This unlocks **Developer options**.
2. In **Developer options**, turn on **USB debugging**.
3. Connect the cable and tap **Allow** on the device.

No cable? Then use [Wi-Fi](docs/USER_GUIDE.md#connect-a-device) later: type `skip` when the installer
asks for the device, and run `./waybeam device setup` once it is connected. That builds the app and
puts it on the device.

### 3. Run the installer

```bash
git clone https://github.com/ppotepa/WBeam.git
cd WBeam
./install-waybeam
```

It asks how to capture the screen, shows its plan and waits for your yes:

| Choice | Take it when | Good to know |
| --- | --- | --- |
| **1. Wayland Portal** | You want to mirror a screen, or to try WayBeam without a driver | Your desktop asks for permission when you start. It can't extend the desktop on Debian 12, and it has touch only when you mirror. |
| **2. EVDI virtual display** | You want an extra display with touch, or several devices at once | Installs a kernel driver. If your computer uses Secure Boot, read [this](docs/INSTALLER_WIZARD.md#secure-boot) first. |

To add the driver later, run `./install-waybeam --backend evdi`.

`./install-waybeam --dry-run` prints the plan and changes nothing. All options are in the
[installation guide](docs/INSTALLER_WIZARD.md).

### 4. Open the panel

```bash
./desktop.sh --release
```

The first start builds the panel, which takes a few minutes.

## First picture

<p align="center">
  <img src="docs/images/panel-ready.png" alt="The panel with a tablet that is ready, and the buttons Extend desktop and Mirror a screen" width="380">
  &nbsp;
  <img src="docs/images/panel-live.png" alt="The panel while the extra display is on, with the picture size, the frame rate and the Stop button" width="380">
</p>

1. If the panel says that the background service is off, press **Turn on**. Press **Install app** or
   **Update app** if the device's card shows it.
2. To use touch, open **Settings** (the gear) and press **Allow touch**. You do this only once.
3. Press **Extend desktop** or **Mirror a screen**. If your desktop asks what to share,
   choose the screen there.
4. Press **Stop** when you are done. The extra display disappears and its windows go back to
   the computer. The same happens 15 seconds after you unplug the device.

**Options** on the device's card sets quality, size and touch. The [user guide](docs/USER_GUIDE.md)
explains every choice.

## Touch

<p align="center">
  <img src="docs/images/tablet-main-screen.png" alt="A tablet as the main screen: GNOME's top bar, a text editor and the on-screen keyboard" width="620">
</p>

After you press **Settings > Allow touch** once, your fingers work like this:

| On the device | On the computer |
| --- | --- |
| Tap, or tap twice | Click, double click |
| Slide | Scroll. On a title bar: move the window |
| Tap, then press again and drag | Drag with the left mouse button: select text or files, move things |
| Tap with two fingers | Click with the right mouse button. In most programs you can also hold one finger |
| Pinch | Zoom, in programs that can |

A handle at the top edge of the device opens a bar with **Disconnect**. How to get the
top bar and a keyboard on the device, as in the picture, is in the
[user guide](docs/USER_GUIDE.md#touch).

> [!IMPORTANT]
> With touch on, whoever holds the device can use your computer. Over Wi-Fi, use touch
> only in a network that you trust. Details: [security notes](docs/SECURITY_RELEASE.md#touch).

## If something does not work

| What you see | What to do |
| --- | --- |
| The device is not in the panel | Unlock it and tap **Allow** in the USB debugging message. Try another cable; some only charge. |
| "The app needs an update" | Press **Update app**. The app and the computer must have the same version. |
| "Connected, but there is no picture" | Open your desktop's display settings and check that the WayBeam display is turned on. |
| "The device is not showing the picture" | Wake and unlock the device, then open the WayBeam app. |
| Extend desktop is grey | This desktop can't add a display by itself. Run `./install-waybeam --backend evdi`. |
| "The adb on this computer is too old to pair over Wi-Fi" | See [Wi-Fi on Debian 12](docs/USER_GUIDE.md#wi-fi-on-debian-12). |
| Touch does nothing | Look in **Settings > Touch** and in the device's **Options**. The hint there says what is missing. |

More cases, logs and diagnostic commands are in the [user guide](docs/USER_GUIDE.md#problems).

## Update and remove

To update, stop the picture, connect your devices and run this in the `WBeam` directory:

```bash
git pull
./waybeam host build
systemctl --user restart wbeam-daemon.service
./waybeam android deploy-all
(cd desktop/apps/desktop-tauri && npm install)
./desktop.sh --release
```

To remove WayBeam, follow [Uninstall](docs/USER_GUIDE.md#uninstall).

## How it works

```mermaid
flowchart LR
    Panel["Panel"] -->|"start, stop"| Service["Background service"]
    Service --> Streamer["Capture and video encoder"]
    Screen["EVDI display or Wayland Portal"] --> Streamer
    Streamer -->|"H.264 over adb"| App["Android app"]
    App -->|"touch"| Streamer
```

The service and the encoder are written in Rust, the panel in Tauri and SolidJS, the app in
Java. Both network ports listen only on this computer; `adb` carries them to the device.
Read the [security notes](docs/SECURITY_RELEASE.md) before you change that.

To work on the code, start with the [architecture](docs/repo-structure.md) and the
[development workflow](docs/agents.workflow.md).

## Name and license

The program is called **WayBeam**. The repository, the packages and the settings keep their
older name, `wbeam`; see [branding](docs/BRANDING.md).

The package files name the MIT license, but the repository has no `LICENSE` file yet, so the
terms are not settled.
