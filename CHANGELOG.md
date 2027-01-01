# Changes

The newest version is at the top. Each heading is the version of a release.

## 0.2.0

The first version with packages, for Debian 12 and 13, Ubuntu 24.04 and Fedora 43.

The test versions (beta) come first. Their packages were installed on clean systems and tried on GNOME and Sway with
a pretend device, not with a real one yet. Trials with a real tablet, where the text below names them, were made with
earlier builds.

**Windows preview**

- There are no packages for download yet, only [the source](https://github.com/ppotepa/WBeam/blob/master/docs/WINDOWS.md#reproduce-the-build).
- The [egui panel](https://github.com/ppotepa/WBeam/blob/master/docs/WINDOWS.md) supports x64 and x86 under WOW64. The matching Android preview
  uses its own package and ADB ports, so you can keep the standard app installed.
- Each start creates a new key. Reconnecting to a running stream requires proof of that key.
  Touch also needs the user's permission for the wired connection.
- The [integration report](https://github.com/ppotepa/WBeam/blob/master/docs/WINDOWS_INTEGRATION_PL.md) lists the automated checks and the
  remaining physical tests. The Linux features below have different hardware requirements.

**The picture**

- GNOME 43 and newer, KDE Plasma 6 and Sway add the display themselves: no driver, no question, no restart. The EVDI
  driver is needed only on other desktops. KDE and Sway were tried in a virtual machine, not on a computer yet.
- The new display turns with the device and follows the size of the app's window.
- Text on the new display is as large as on the device itself; a scale that you set in the display settings wins.
- You choose which of your screens to mirror, on GNOME and KDE without a question from the desktop.
- On GNOME and KDE the new display can be your main screen.
- The data rate follows the connection while the picture runs, without a pause. The delay is measured and shown.
- WayBeam tries the video encoders of the computer before it starts and takes the best one that works. Intel, AMD and
  NVIDIA encoders are supported, but were not tried on real hardware yet.
- No frame is left out any more in a way that smears the picture.

**From the device**

- Fingers, a pen with pressure and tilt, a keyboard, a mouse and the on-screen keyboard use the computer. On GNOME,
  KDE and Sway this needs no permission, except the pressure of a pen. On Sway fingers and pen work as a mouse.
- The computer's sound can play on the device, and the clipboard can be shared.
- Files go both ways: "Send to computer" in the share menu of Android, and dropping files on the device's card.

**Every day**

- A cable works also without Developer options on the device. So far this was tried only with a pretend device.
- Pair over Wi-Fi with a QR code; known devices are found by themselves.
- Start by itself when a device is connected, run in the background, start at login.
- Polish and English.
- The service and the app on the device bring themselves up to date.
- "Save the report" collects logs without names, addresses and serial numbers.

**Safety**

- Only the WayBeam app that the panel started gets the picture, and only your account can control the service.
- Screenshots and logs of the device are no longer stored on the computer.

**Gone**

- X11 sessions, Android 4, the RAW PNG format, saved profiles and the tuning programs.
