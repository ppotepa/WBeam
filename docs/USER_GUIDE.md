# User guide

- [Connect a device](#connect-a-device)
- [Extend or mirror](#extend-or-mirror)
- [Touch, pen, keyboard and mouse](#touch-pen-keyboard-and-mouse)
- [Sound, clipboard and files](#sound-clipboard-and-files)
- [Options of a device](#options-of-a-device)
- [Settings](#settings)
- [Problems](#problems)
- [Uninstall](#uninstall)

## Connect a device

### With a cable

1. On the device, open **Settings > About** and tap **Build number** seven times. This unlocks **Developer options**.
2. In **Developer options**, turn on **USB debugging**.
3. Connect the cable and tap **Allow** on the device.

The device appears in the panel by itself. Some devices, for example from Xiaomi, also need **Install via USB** in
Developer options before the panel can put the app on them.

### With a cable, without Developer options

You can leave USB debugging off. Then you put the app on the device yourself, and files can only be sent from the
device to the computer.

1. On the device, open the [download page](https://github.com/ppotepa/WBeam/releases/latest), download the file that
   ends in `.apk` and open it. Android asks whether the browser may install apps. Open WayBeam once.
2. Connect the cable. The device appears in the panel as "USB, without debugging". Press **Connect**.
3. Unlock the device and accept the question that Android shows.

If the device does not appear, choose **File transfer** in the USB message on the device. This way was tried only with
a pretend device so far.

### Over Wi-Fi

You need Android 11 or newer, and the device and the computer in the same network. On the device, open
**Developer options > Wireless debugging** and turn it on. In the panel, press **Add a device over Wi-Fi**:

<p align="center">
  <img src="images/panel-wifi.png" alt="The window Connect over Wi-Fi with the devices it found and a QR code for pairing" width="380">
</p>

- **The first time,** press **Pair with a QR code**. On the device, tap **Pair device with QR code** and scan it. A
  device without a camera shows a code of six digits instead: tap **Pair device with pairing code** there, and
  **Enter code** in the panel.
- **Later,** the device is in the list. Press **Connect**.

Some networks, such as those of hotels and offices, keep devices apart. Then the list stays empty; use a cable.

### The app

**Extend desktop** and **Mirror a screen** put the app on the device, or update it, before they start. Keep the device
unlocked meanwhile. While nothing runs, the app says what to do next:

<p align="center">
  <img src="images/tablet-waiting.png" alt="The app: Connected to the computer. Press Extend desktop or Mirror a screen in WayBeam on the computer." width="560">
</p>

## Extend or mirror

| | Extend desktop | Mirror a screen |
| --- | --- | --- |
| The device shows | A new display with its own windows | A display that you already have |
| It starts | At once on GNOME, KDE and Sway. Elsewhere with the [EVDI driver](DRIVER.md) | At once on GNOME and KDE. Elsewhere your desktop asks which screen |

You arrange the new display like any other, in your desktop's display settings (on Sway, in its configuration file).
On GNOME, KDE and Sway its text starts as large as on the device itself, after Android's **Display size** setting; to
change it, set the display's **Scale** there (on Sway, `swaymsg output <name> scale 1.5`, until the next start). GNOME
and KDE remember the place and the scale for the next time.

**KDE.** Right after you install WayBeam, log out and sign in again. Only then can KDE add the display.

**Turning.** On GNOME, KDE and Sway the new display turns when you turn the device. A mirrored screen keeps its
shape.

**The whole desktop on the device.** A new display shows only the windows that you drag there. To get your panels and
new windows too, choose **Options > Make it the main screen** (GNOME and KDE), or mirror a screen.

<p align="center">
  <img src="images/tablet-main-screen.png" alt="A tablet as the main screen, with GNOME's top bar and a text editor" width="620">
</p>

**Stop.** Press **Stop** in the panel. On the device, tap the small handle at the top edge; the bar has
**Disconnect**. The new display disappears and its windows go back to the computer. If the connection drops, the
picture returns by itself. When the device stays away for 15 seconds, WayBeam stops as if you had pressed **Stop**.

<p align="center">
  <img src="images/tablet-bar.png" alt="The bar over the picture with the frame rate and the buttons Keyboard and Disconnect" width="560">
</p>

**Several devices.** Each has its own card. When two or more are ready, **Extend to … devices at once** appears above
them. Desktops other than GNOME, KDE and Sway need the [EVDI driver](DRIVER.md) for that.

## Touch, pen, keyboard and mouse

| On the device | On the computer |
| --- | --- |
| Tap, or tap twice | Click, double click |
| Slide | Scroll. On a title bar: move the window |
| Tap, then press again and drag | Drag with the left button: select text or files, move things |
| Tap with two fingers | Click with the right button. In most programs you can also hold one finger |
| Pinch | Zoom, in programs that can |

- The first tap of "tap, then press again" is a real click. To select a link or a file name, begin next to it.
- GNOME's own programs, such as Text Editor, show a handle where you tapped, and pressing there again moves the
  handle. To select text in them, slide sideways.
- GNOME has gestures with three fingers. They don't work on a device that uses three fingers for gestures of its own.
  Turn those off in the device's settings.
- On Sway the fingers work like a mouse. A tap clicks and a slide scrolls; there is no pinch.

**Pen.** On GNOME and KDE a pen draws with pressure and tilt, and its buttons and eraser work. While the pen is
near, the hand on the glass counts for nothing. For pressure, allow it once in **Settings > Touch, pen and
keyboard**; without it, the pen works as a mouse. On Sway it always works as a mouse.

**Keyboard and mouse** that are connected to the device type and point on the computer. Shortcuts of Android itself,
such as those with the Windows key, stay on the device. Without a keyboard, tap **Keyboard** in the bar at the top edge. GNOME types only the characters
that the computer's keyboard layout has; paste others from the clipboard.

**The permission.** On GNOME 43 and newer, KDE Plasma 6 and Sway, fingers and keys need no permission. Pen pressure,
and everything with the EVDI driver, does: every program that you run can then imitate a keyboard and a mouse, not
only WayBeam. In a terminal:

```bash
sudo waybeam deps touch install   # allow
sudo waybeam deps touch remove    # take it back
```

## Sound, clipboard and files

Both options are off at first. Turn them on for a device in **Options**, under **Sound and sharing**.

- **Play sound on the device** plays the computer's sound there while the picture runs, and not on the computer's own
  speakers.
- **Share the clipboard and files.** Text that you copy on one can be pasted on the other. It reaches the device only
  while the app is open there. Very long texts stay where they are, and passwords that a password manager marks as
  secret are never sent. This needs Android 7 or newer.
  To send files to the computer, share them on the device while the picture runs and choose **Send to computer**. They
  land in your Downloads folder.

**To the device** you can send files without any option: drop them on its card in the panel, or press **Send a file**.
They land in its Download folder. This does not work on a cable without Developer options.

## Options of a device

Press **Options** on the card. Changes apply the next time you start.

<p align="center">
  <img src="images/panel-options.png" alt="The Options window of a device" width="380">
</p>

| Option | What it does |
| --- | --- |
| **Picture quality** | **Automatic** follows your connection while the picture runs. **Fixed** keeps your frame rate and data rate. |
| **Picture size** | **Match the device** is the sharpest. A smaller size needs less data and less work, so try it when the picture is not smooth. A device that can't play video as large as its screen gets the largest size it can play. |
| **Video format** | **H.264** works on every device. **H.265** needs less data, but the computer has to encode it and the device has to play it. |
| **Screen to mirror** | Which of your screens the device shows, on GNOME and KDE. |
| **Extend desktop using** | **Automatic** takes your desktop's own way if it has one, then the EVDI driver or your desktop's **Screen sharing**. |
| **Make it the main screen** | Your panels and new windows go to the device while it is connected. If you move the main screen yourself, it stays where you put it. On GNOME and KDE. |
| **Touch controls this computer** | Fingers, pen, keyboard and mouse of this device. |
| **Sound and sharing** | See [above](#sound-clipboard-and-files). |
| **Start when it is connected** | Does what you did last, as soon as you plug the device in. The panel has to be open or running in the background. |

## Settings

<p align="center">
  <img src="images/panel-settings.png" alt="The Settings window" width="380">
</p>

- **Background service** sends the pictures. It runs only for your user account and starts with your session.
- **Touch, pen and keyboard** gives the permission described above and switches GNOME's on-screen keyboard.
- **Display driver (EVDI)** checks and installs the [EVDI driver](DRIVER.md). GNOME, KDE and Sway don't need it.
- **Background.** WayBeam can keep running when you close its window, and start when you log in. Both are needed for
  devices that start when they are connected.
- **New versions** asks GitHub once a day whether there is a newer version. It is off at first.
- **Report a problem** saves a text file with versions and logs to your Downloads. Names, addresses and serial numbers
  are replaced. Read it, and attach it when you describe the problem.
- **Language:** English or Polish.

## Problems

| What you see | What to do |
| --- | --- |
| The device is not in the panel | Unlock it and tap **Allow** in the USB debugging message. Try another cable; some only charge. |
| "This computer is not allowed to use the device" | Install the Android udev rules of your distribution (`android-sdk-platform-tools-common` on Debian and Ubuntu, `android-tools` on Fedora), then reconnect the device. |
| "The app on this device comes from a different maker" | It comes from another source, for example from your own build. Press **Replace the app**. |
| "The device blocked the installation" | In Developer options, allow **Install via USB**, then try again. |
| "KDE is not ready yet" | Log out and sign in again. |
| "This desktop session can't be used" | Log out. On the login screen, pick the session with "Wayland" in its name. |
| "Connected, but there is no picture" | Open your desktop's display settings and check that the WayBeam display is turned on. |
| "The device is not showing the picture" | Wake and unlock the device, then open the WayBeam app. If it is open, stop and start again. |
| The picture is not smooth | Choose a smaller **Picture size**. Over Wi-Fi, stay near the router and use its 5 GHz network. |
| Touch does nothing | The hint under **Touch controls this computer** in **Options** says what is missing. |
| "The Android tools on this computer (adb) are too old to pair over Wi-Fi" | See [below](#pairing-on-debian-12). |
| The picture is dark | On Fedora, GNOME dims all screens behind its "Welcome to Fedora" window. Close that window. |
| "Port 5001 belongs to another account on this computer" | Somebody else who is signed in runs WayBeam too. From a source checkout, run `./install-waybeam --control-port 5101 --stream-port 5100`. With a package, write the lines `WBEAM_CONTROL_PORT=5101` and `WBEAM_STREAM_PORT=5100` into `~/.config/wbeam/wbeam.conf`, then press **Start again** in the panel, or **Stop** and **Start** for the service in **Settings**. |

**Speed.** WayBeam uses the video encoder of your graphics card if GStreamer offers it, and otherwise the processor.
With the processor alone, scrolling a full screen of text can drop to a few pictures per second on a slow computer. A
still screen sends almost nothing.

In a terminal, `waybeam status` shows the service, the devices and the running pictures, and `waybeam logs -f` what the
service writes. In a source checkout the command is `./waybeam`.

### Pairing on Debian 12

The `adb` of Debian 12 is too old to pair over Wi-Fi. Download Google's
[platform tools](https://developer.android.com/tools/releases/platform-tools), and make their `adb` the one that every
program uses:

```bash
sudo install -m 755 platform-tools/adb /usr/local/bin/adb
adb kill-server
```

## Uninstall

Close WayBeam first. If **Keep running in the background** is on, turn it off in **Settings** before you close it.

```bash
waybeam uninstall              # the service of your account, its settings and the permission; --dry-run only shows them
sudo apt remove waybeam        # Debian, Ubuntu
sudo dnf remove waybeam        # Fedora
adb uninstall com.wbeam        # the app, with the device connected; or remove it on the device
```

Removing the package ends the service and the panel of everybody who still has them running. What `waybeam uninstall`
would have removed stays in each home directory: `~/.config/wbeam`, `~/.local/state/wbeam`,
`~/.local/share/com.wbeam.desktop`, `~/.cache/com.wbeam.desktop` and `~/.config/systemd/user/wbeam-daemon.service`.

From a source checkout, run `./waybeam uninstall` and delete the directory. The EVDI driver stays, see
[its page](DRIVER.md#remove). The permissions are the whole computer's: another account that uses WayBeam from source
gets them back with `./install-waybeam`, and for touch with `./waybeam deps touch install`.
