<p align="center">
  <a href="docs/assets/wbeam.svg"><img src="docs/assets/wbeam.png" alt="WayBeam logo" width="96" height="96"></a>
</p>

<h1 align="center">WayBeam</h1>

<p align="center"><strong>Your Android tablet or phone as an extra display for Linux, with touch.</strong></p>

<p align="center">
  <a href="#install">Install</a> ·
  <a href="#first-picture">First picture</a> ·
  <a href="docs/USER_GUIDE.md">User guide</a> ·
  <a href="docs/WINDOWS.md">Windows preview</a> ·
  <a href="docs/USER_GUIDE.md#problems">Help</a>
</p>

<p align="center">
  <img src="docs/images/extended-desktop.png" alt="A Linux desktop with a code editor and the WayBeam panel, and next to it a tablet that shows another window of the same desktop" width="860">
</p>

- **Extend the desktop** onto the device, or **mirror** a screen that you already have.
- **Use the computer from it:** fingers, a pen, and a keyboard or mouse connected to the device.
- **Take the sound, the clipboard and files along**, if you want.
- **Cable or Wi-Fi**, several devices at once, portrait or landscape.
- **A cable is enough.** You can also use it without turning on Developer options on the device.
- **No account, and on GNOME, KDE and Sway no driver.** What you see and type stays between your computer and your
  device.

**Windows users** can try the [Windows preview](docs/WINDOWS.md) with the native egui panel.
It uses ADB over USB or Wi-Fi. Mirror and the test pattern work without a virtual display driver.
Extend requires a signed IddCx driver. The installation instructions below cover Linux.

## What works where

| Desktop | Extend | Mirror | Touch and keys | Where it was tried |
| --- | --- | --- | --- | --- |
| GNOME 43 and newer | Yes | Yes | Yes | GNOME 43 and 49, in real sessions with a real tablet |
| KDE Plasma 6 | Yes | Yes | Yes | Plasma 6.7, in a real session in a virtual machine with a real tablet |
| Sway | Yes | Yes, your desktop asks which screen | On the new display, fingers work as a mouse | Sway 1.11, in the same way. Mirror only in a container |
| Other Wayland desktops | With the [EVDI driver](docs/DRIVER.md) | Yes, your desktop asks which screen | Not yet | Not tried |

GNOME and KDE can also make the device your main screen. Packages are made for Debian 12 and 13, Ubuntu 24.04 and
Fedora 43. X11 sessions are not supported.

The device needs Android 5 or newer with a cable, and Android 11 or newer over Wi-Fi. Touch and the shared clipboard
need Android 7 or newer.

## Install

### With a package

Version 0.2.0 is being tested: so far there are only test versions (beta), without packages for Windows.

Download the package for your system from the [releases](https://github.com/ppotepa/WBeam/releases) and install it:

```bash
sudo apt install ./waybeam_*.deb        # Debian, Ubuntu
sudo dnf install ./waybeam-*.rpm        # Fedora
```

Then open **WayBeam** from the app menu. On KDE, log out and sign in again once before you extend the desktop.

The package source, which brings new versions with your system's updates, **is not online yet**. Once it is, add it
instead of downloading the file:

```bash
# Debian, Ubuntu
sudo wget -O /etc/apt/keyrings/waybeam.asc https://ppotepa.github.io/WBeam/waybeam.asc
sudo wget -O /etc/apt/sources.list.d/waybeam-stable.sources https://ppotepa.github.io/WBeam/waybeam-stable.sources
sudo apt update && sudo apt install waybeam

# Fedora
sudo curl -fsSLo /etc/yum.repos.d/waybeam-stable.repo https://ppotepa.github.io/WBeam/waybeam-stable.repo
sudo dnf install waybeam
```

Test versions (alpha, beta) have a source of their own: write `beta` in place of `stable`.

### From the source

On Fedora this is all. On Debian and Ubuntu, [prepare a few tools](docs/DEVELOPMENT.md#tools-on-debian-and-ubuntu) first.

```bash
git clone https://github.com/ppotepa/WBeam.git
cd WBeam
./install-waybeam
./desktop.sh --release
```

The installer shows its plan and asks before it changes anything. It downloads the build tools and builds all parts,
so the first time takes a while.

## First picture

1. **On the device,** open **Settings > About** and tap **Build number** seven times. Then open **Developer options**
   and turn on **USB debugging**.
2. **Connect the cable** and tap **Allow** on the device. There are other ways too: [Wi-Fi](docs/USER_GUIDE.md#over-wi-fi),
   or a cable [without Developer options](docs/USER_GUIDE.md#with-a-cable-without-developer-options).
3. **In the panel,** press **Turn on** if the background service is off, then **Extend desktop** or
   **Mirror a screen**. The panel puts its app on the device by itself.

<p align="center">
  <img src="docs/images/panel-ready.png" alt="The panel with a tablet that is ready, and the buttons Extend desktop and Mirror a screen" width="380">
  &nbsp;
  <img src="docs/images/panel-live.png" alt="The panel while the extra display is on, with the picture size, the frame rate and the Stop button" width="380">
</p>

**Stop** ends the picture, and the windows go back to the computer. The same happens 15 seconds after you unplug the
device.

## Touch

| On the device | On the computer |
| --- | --- |
| Tap, or tap twice | Click, double click |
| Slide | Scroll. On a title bar: move the window |
| Tap, then press again and drag | Drag with the left button: select text or files, move things |
| Tap with two fingers | Click with the right button |
| Pinch | Zoom, in programs that can |

On Sway the fingers work like a mouse, so there is no pinch and a slide does not move windows.

> [!IMPORTANT]
> Whoever holds the device can use your computer. You can switch touch off for each device in **Options**. What
> WayBeam protects and what it does not is in [SECURITY.md](SECURITY.md).

## More

- [User guide](docs/USER_GUIDE.md): every window and option, problems, uninstall
- [Display driver](docs/DRIVER.md): for desktops that can't add a display
- [Work on WayBeam](docs/DEVELOPMENT.md): parts, tests, how they talk to each other
- [Changes](CHANGELOG.md)

WayBeam is free software under the [MIT License](LICENSE). The repository and some files keep its older name, `wbeam`.
