# User guide

This guide follows the panel, window by window. If WayBeam is not on your computer yet,
start with [Install](../README.md#install).

- [Connect a device](#connect-a-device)
- [Extend or mirror](#extend-or-mirror)
- [Options of a device](#options-of-a-device)
- [Touch](#touch)
- [Settings](#settings)
- [On the device](#on-the-device)
- [Problems](#problems)
- [Uninstall](#uninstall)

## Connect a device

Open the panel with `./desktop.sh --release`. Without a device it shows what to do:

<p align="center">
  <img src="images/panel-connect.png" alt="The panel without a device, with the steps for a USB cable" width="380">
</p>

**With a cable**, turn on USB debugging, connect the device and tap **Allow** on it. The
device appears in the panel by itself.

**Over Wi-Fi** you need Android 11 or newer, and the device and the computer in the same network:

1. On the device, open **Developer options**, then **Wireless debugging**, and turn it on.
2. In the panel, press **Add a device over Wi-Fi**. If no device is connected yet, open
   **Over Wi-Fi** and press **Enter the Wi-Fi address**.
3. The first time, tap **Pair device with pairing code** on the device. Copy the address and the
   code into step 1 of the window and press **Pair**.
4. Copy the address from the main **Wireless debugging** screen into step 2 and press **Connect**.
   Its port is not the one you used for pairing.

<p align="center">
  <img src="images/panel-wifi.png" alt="The window Connect over Wi-Fi with fields for pairing and connecting" width="380">
</p>

A device that is connected by cable and over Wi-Fi at the same time is one card in the panel.
Its options belong to the device, so they stay the same when you change the connection.

### Wi-Fi on Debian 12

The `adb` of Debian 12 is too old to pair. The Android build has already downloaded a newer one.
Make it the one that every program uses:

```bash
sudo ln -s ~/Android/Sdk/platform-tools/adb /usr/local/bin/adb
adb kill-server
```

If the file is not there yet, run `./waybeam android build` first.

### The app

When the panel shows **Install app** or **Update app**, press it and keep the device unlocked. If it
says that there is no app package, run `./waybeam device setup`, which builds the app first.
Some devices, for example from Xiaomi, also need **Install via USB** in Developer options.

## Extend or mirror

| | Extend desktop | Mirror a screen |
| --- | --- | --- |
| What the device shows | A new display with its own windows | A display that you already have |
| How it starts | At once with the EVDI driver. Otherwise your desktop asks for permission | Your desktop asks which screen to share |
| Touch | With the EVDI driver | Yes |

You arrange the new display like any other, in your desktop's display settings. There you also
set how large text and buttons are.

**Stop** ends the picture. The extra display disappears and its windows go back to the computer.
If the connection drops, the picture returns by itself as soon as the device is back. When the
device stays away for 15 seconds, WayBeam stops as if you had pressed **Stop**.

**Several devices.** Each device has its own card. When two or more are ready, a button
**Extend to … devices at once** appears above them. It needs the EVDI driver.

## Options of a device

Press **Options** on the card. A dot next to the button means that you changed something.
Changes apply the next time you start.

<p align="center">
  <img src="images/panel-options.png" alt="The Options window with quality, picture size, video format, way of extending, main screen and touch" width="380">
</p>

| Option | What it does |
| --- | --- |
| **Picture quality** | **Automatic** adjusts to the connection and the device. **Fixed** always uses your frame rate and data rate limit. **Saved profile** offers ready combinations of video format and data rate, all with 60 frames per second. |
| **Picture size** | **Match the device** is the sharpest. A smaller size needs less data and less work, so try it when the picture is not smooth. Some devices can't play video as large as their screen. WayBeam then sends the largest size they can play. |
| **Video format** | **H.264** works on every device. **H.265** needs less data, but the computer needs an encoder for it and the device must be able to play it. **RAW PNG** is an experiment without video compression. |
| **Extend desktop using** | **Automatic** takes the EVDI driver when it is ready and you use touch or the main screen, or when the desktop can't add a display. Touch counts only after you [allowed it](#allow-it-once). Otherwise it takes Wayland Portal. The line below shows which one it is now. |
| **Make it the main screen** | Moves the top bar and the app menu to the device while it is connected. GNOME with the EVDI driver only. |
| **Touch controls this computer** | Switches touch on or off for this device. |

## Touch

Touch works on the GNOME desktop with Android 7 or newer, over a cable or paired wireless
debugging. It works when you mirror a screen, and when the EVDI driver extends the desktop.

### Allow it once

In the panel, open **Settings**, then **Touch**, and press **Allow touch**. Or run:

```bash
sudo ./waybeam deps touch install   # allow
sudo ./waybeam deps touch remove    # take it back
```

The permission belongs to your user account. Afterwards every program that you run can imitate a
keyboard and a mouse, not only WayBeam. Steam sets the same permission.

> [!IMPORTANT]
> Whoever holds the device can use your computer. Over Wi-Fi, another device in the same network
> could pose as yours. Use a cable there, or switch touch off in **Options**. The
> [security notes](SECURITY_RELEASE.md#touch) explain this in detail.

### Gestures

| On the device | On the computer |
| --- | --- |
| Tap, or tap twice | Click, double click |
| Slide | Scroll. On a title bar: move the window |
| Tap, then press again and drag | Drag with the left mouse button: select text or files, move things |
| Tap with two fingers | Click with the right mouse button. In most programs you can also hold one finger |
| Pinch | Zoom, in programs that can |

- The first tap of "tap, then press again" is a real click. To select a link or a file name,
  begin next to it.
- GNOME's own programs, such as Text Editor, show a blue handle where you tapped, and pressing
  there again moves the handle. To select text in them, slide sideways.
- GNOME has gestures with three fingers. They don't work on a device that uses three fingers for
  gestures of its own, as many do. Turn those off in the device's settings, or tap
  **Activities** in the top bar.
- New windows open on the device, because a touch also brings the mouse pointer there.

### The whole desktop on the device

<p align="center">
  <img src="images/tablet-main-screen.png" alt="A tablet as the main screen, with GNOME's top bar, a text editor and the on-screen keyboard" width="620">
</p>

An extended display only shows the windows that you drag there. To get the top bar and the app
menu too, choose **Options > Make it the main screen**, or **Mirror a screen**.

When you move the top bar yourself while WayBeam runs, it stays where you put it. If you keep a
change in GNOME's display settings while the device is the main screen, GNOME remembers that too.
Change it back there.

To type on the device, turn on **Settings > Touch > Show the on-screen keyboard**. It is GNOME's
own keyboard and opens when you select a text field. The setting stays on without a device too.

## Settings

The gear at the top of the panel opens the settings of this computer.

<p align="center">
  <img src="images/panel-settings.png" alt="The Settings window with the background service, the display driver, touch and facts about this computer" width="380">
</p>

- **Background service** starts, stops, updates or removes the service. It runs only for your user
  account and starts with your session.
- **Virtual display driver (EVDI)** checks the driver. If something is missing, **Install driver**
  installs it. Stop all devices first. On Fedora, use `./install-waybeam --backend evdi` instead if
  you installed WayBeam with Wayland Portal: WayBeam itself must then be built again for the
  driver. A new login or a restart may be needed; see the [EVDI guide](EVDI_SETUP_GUIDE.md).
- **Touch** gives the permission and switches GNOME's on-screen keyboard.
- **About this computer** shows versions and the ways to capture. Include it when you report a problem.

## On the device

Open the WayBeam app, or let the panel open it. While nothing is running it says what to do next:

<p align="center">
  <img src="images/tablet-waiting.png" alt="The app: Connected to wbeam-fedora. Press Extend desktop or Mirror a screen in WayBeam on the computer." width="560">
</p>

During a picture, tap the small handle at the top edge. The bar shows the frame rate and has the
**Disconnect** button. Without touch, a tap anywhere opens it.

<p align="center">
  <img src="images/tablet-bar.png" alt="The bar over the picture with the frame rate and the Disconnect button" width="560">
</p>

The app keeps the screen on only while a picture is starting or running.

## Problems

| What you see | What to do |
| --- | --- |
| The device is not in the panel | Unlock it and tap **Allow** in the USB debugging message. Try another cable; some only charge. `adb devices` must list it as `device`. |
| "This computer has no permission to use the device" | Install the Android udev rules of your distribution, then reconnect the device. |
| "The service is not answering" | Wait a moment. If it stays, restart the service in **Settings**. |
| "The service needs an update" or "The app needs an update" | Press **Update service** or **Update app**. Both must have the version that the panel expects. |
| Extend desktop is grey, "Needs the display driver" | This desktop can't add a display by itself. Run `./install-waybeam --backend evdi`. |
| "Connected, but there is no picture" or "Still no picture" | Open your desktop's display settings and check that the WayBeam display is turned on. If it is, choose a smaller **Picture size**. |
| "The device is not showing the picture" | Wake and unlock the device, then open the WayBeam app. If it is open, stop and start again. |
| The picture is dark | On Fedora, GNOME dims all screens behind its "Welcome to Fedora" window. Close that window on the computer. |
| The picture is not smooth | See [Speed](#speed). |
| Touch does nothing | The hint under **Touch controls this computer** in **Options** says what is missing. |
| Memory grows with each start | A fault of EVDI 1.12.0, the version in Debian 12, not of WayBeam. Restart the computer after many starts, or install EVDI 1.13.1 or later. See the [compatibility matrix](EVDI_COMPATIBILITY_MATRIX.md). |

### Speed

A still screen sends almost nothing. Large changes, such as scrolling a full screen of text, are
limited by the video encoder. Fedora comes with OpenH264, which runs on the processor: in a
virtual computer with four cores it reached 7 to 18 frames per second for scrolling text at
2304 × 1440. A smaller **Picture size** is the quickest remedy. WayBeam uses NVIDIA's encoder
when GStreamer offers it, but that has not been tested on real hardware yet.

### Look closer

Run these in the `WBeam` directory:

| Command | Shows |
| --- | --- |
| `./waybeam host status` | The state of the service |
| `./waybeam version doctor` | Whether the app and the computer have the same version |
| `./waybeam watch streaming --once` | Running pictures, with frame rate and settings |
| `./waybeam deps virtual check --json` | What the EVDI driver is missing |
| `bash scripts/evdi-diagnose.sh --verbose` | A detailed check of the driver |
| `systemctl --user status wbeam-daemon.service` | The service as the system sees it |

The logs of the panel are in `logs/`, those of the service in `host/rust/logs/`. A program that was
installed from a package writes them to `~/.local/state/wbeam/logs/`. For touch, look for lines
with `wbeam-input` in the service's log. Logs can contain serial numbers and addresses: read them
before you share them.

## Uninstall

1. Remove the background service: in the panel, **Settings > Background service > Remove**. Or run:

   ```bash
   systemctl --user disable --now wbeam-daemon.service
   rm ~/.config/systemd/user/wbeam-daemon.service
   systemctl --user daemon-reload
   ```

2. Remove the app from the device: `adb uninstall com.wbeam`.
3. Take the touch permission back and remove the system files that setup created:

   ```bash
   sudo ./waybeam deps touch remove
   sudo rm -f /etc/modules-load.d/wbeam-evdi.conf /etc/modprobe.d/wbeam-evdi.conf \
     /etc/udev/rules.d/70-wbeam-evdi.rules /etc/ld.so.conf.d/displaylink-evdi.conf
   sudo udevadm control --reload-rules
   sudo ldconfig
   ```

   Not every computer has all of them; `rm -f` skips those that are missing. The driver stays loaded
   until the next restart.

4. Delete the `WBeam` directory. If you installed a package instead, remove it with
   `sudo apt remove wbeam` or `sudo dnf remove wbeam`.
5. Your settings and logs are in `~/.config/wbeam`, `~/.local/state/wbeam`, `~/.local/share/wbeam`
   and `~/.local/share/com.wbeam.desktop`. Delete them if you don't want to come back.
6. The Android tools in `~/Android/Sdk` and the packages that the installer added, such as
   `evdi-dkms`, stay. Remove them only if nothing else needs them.
