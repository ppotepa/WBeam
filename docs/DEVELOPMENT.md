# Work on WayBeam

## Build and start

`./install-waybeam` brings the packages, builds everything and starts the service. After a change:

| Changed | Command |
| --- | --- |
| Service or streamer (`host/rust`) | `./waybeam host build && systemctl --user restart wbeam-daemon.service` |
| Panel (`desktop/apps/desktop-tauri`) | `./desktop.sh`, or `./desktop.sh --dev` to reload the page while you edit |
| App (`android`) | `./waybeam android deploy-all` |

All parts have to come from the same version. `./waybeam version doctor` compares them.

### Tools on Debian and Ubuntu

The installer adds the video libraries, but these have to be there first. On Fedora it brings everything itself.
First the system packages. Wait until they are there: what is pasted behind a `sudo` command gets lost.

```bash
sudo apt install git curl unzip adb nodejs npm openjdk-17-jdk-headless \
  libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libxdo-dev
```

Then Rust and the Android tools:

```bash
# Rust. The version in the system packages is too old.
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y

# Android command-line tools, to build the app. The last line shows Google's licences.
mkdir -p ~/Android/Sdk/cmdline-tools
curl -fLo /tmp/android-tools.zip https://dl.google.com/android/repository/commandlinetools-linux-14742923_latest.zip
unzip -q /tmp/android-tools.zip -d /tmp/android-tools
mv /tmp/android-tools/cmdline-tools ~/Android/Sdk/cmdline-tools/latest
~/Android/Sdk/cmdline-tools/latest/bin/sdkmanager --licenses
```

## Tests

On Debian or Ubuntu, install `jq`, `rpm`, `cpio` and `desktop-file-utils` for the shell and
package checks. The RPM check extracts the payload with `rpm2cpio` and `cpio`. Run the Linux
host tests with a temporary directory on a filesystem that supports Unix permissions.
In WSL, a Windows share without Unix metadata can report mode 0777 for a private file.

The [Windows build and checks](WINDOWS.md#reproduce-the-build) use PowerShell and the MSVC
toolchain. The [integration report in Polish](WINDOWS_INTEGRATION_PL.md) records the tested scope.

```bash
scripts/check.sh                 # all tests for Linux and Android
scripts/check.sh host panel      # only these: scripts, panel, host, native, app
```

`pwsh scripts/local-ci.ps1` runs all of this in containers on a Windows computer, builds and tries the packages, and
does the Windows part too. [Make a release](RELEASING.md#the-pipeline-on-your-own-computer) describes it.

A change of behaviour needs a test that fails without it. Tests must not need a device, a desktop or the network.

## The parts

```mermaid
flowchart LR
    Panel["Panel<br>Tauri, SolidJS"] -->|"HTTP, port 5001"| Service["wbeamd-server"]
    Service -->|"starts, one for each device"| Streamer["wbeamd-streamer"]
    Desktop["GNOME, KDE, Sway, portal or EVDI"] -->|"pictures"| Streamer
    Streamer <-->|"port 5000 and up, through adb"| App["Android app"]
```

| Place | What it does |
| --- | --- |
| `host/rust/crates/wbeamd-server` | HTTP API, one session for each device, main screen on KDE |
| `host/rust/crates/wbeamd-core` | Life of a session: start, watch, repair, stop, data rate |
| `host/rust/crates/wbeamd-api` | Requests, answers and their limits |
| `host/rust/crates/wbeamd-streamer` | Takes the picture, encodes and sends it; gives touch, pen, keys and mouse to the desktop |
| `host/rust/crates/wbeamd-usb` | Devices on a cable without USB debugging: finding them, and the tunnel |
| `shared/protocol` | The frames on the wire |
| `desktop/apps/desktop-egui` | Native Windows panel for Standard and Preview |
| `host/windows/display` | Windows display helper and IddCx driver sources |
| `scripts/windows` | Windows builds, packaging, simulated ADB and video checks |
| `desktop/apps/desktop-tauri/src` | The panel. `domain/` decides, `components/` draws |
| `desktop/apps/desktop-tauri/src-tauri` | Its Rust side: adb, service, requests |
| `android/app` | The app: receives, decodes, sends input |
| `wbeam`, `scripts/` | Command line, installer, packages |

**Settings.** An environment variable goes before `~/.config/wbeam/wbeam.conf`, and that goes before
`config/wbeam.conf`. Packages live in `/usr/lib/waybeam`, which has the same layout as a checkout, with the programs
in `bin/`. Names that computers read keep the old short name `wbeam`.

## Between the parts

App, panel and service always have the same version, so nothing old has to be understood.

### Session file

The panel writes `$XDG_RUNTIME_DIR/wbeam-session-<stream port>` before a start, readable only by the user, with
`name=value` lines: `display_id`, `key` (32 hex digits), and `touch`, `main_screen`, `clipboard`, `audio` as 0 or 1.
The app gets the same key when the panel opens it, by the activity-alias `.PanelLaunch`, which needs
`android.permission.DUMP` (adb has it, apps do not). A session named by any other launch is ignored.

### HTTP API

The service writes a new secret to `$XDG_RUNTIME_DIR/wbeam-api-header` at each start, as a complete header:

```bash
curl -H @"$XDG_RUNTIME_DIR/wbeam-api-header" http://127.0.0.1:5001/v1/status
```

`/health` works without it. The app never sends its key: with the first 32 characters of
`hex(HMAC-SHA256(key, "api"))` as bearer it may, as long as that session exists, read the status of its own session, report how it plays, stop it, and,
with sharing on, send files while the picture runs. Requests from web pages are refused. The routes are in
`wbeamd-server/src/server/routes.rs`.

### Picture connection

The app connects through `adb reverse`. The streamer sends a HELLO with the size, the format and flags: 0x01 H.265,
0x04 input allowed, 0x08 the app must prove the key, 0x40 audio, 0x80 clipboard. Frames follow as described in
`shared/protocol`. A frame with the flag 0x08 is no picture: its first byte says clipboard text (1) or audio (2,
a time in ms and one Opus packet of 20 ms).

The first frame after a correct proof of the key is the computer's own proof, such a frame with the first byte 0 and
the first 16 bytes of HMAC-SHA256(key, "computer" || session id as u64). The app shows nothing and sends nothing but
its proof before it. Without a key the streamer closes every connection.

The app sends messages signed with the key, all numbers big endian:

| Type | Content |
| --- | --- |
| 0 proof of the key | version u8 = 3 |
| 1 touch, 2 cancel | see `input/wire.rs` |
| 3 pen | time u32, flags u8 (1 near, 2 down, 4 eraser, 8 and 16 buttons), x u16, y u16, pressure u16, tilt x i8, tilt y i8 |
| 4 key | Linux key code u16, down u8 |
| 5 text | UTF-8 from an on-screen keyboard |
| 6 mouse | x u16, y u16, buttons u8, wheel y i16, wheel x i16 (120 is one step) |
| 7 clipboard | UTF-8, up to 60000 bytes |
| 8 view | width u16, height u16: the pixels that the app can fill now |
| 9 shown | number of the frame that was just drawn |

Positions go from 0 to 65535 across the picture.

### The tunnel on a cable without USB debugging

The service switches the device to an Android accessory (requests 51 to 53) when the user presses **Connect**. One pair
of byte streams then carries what `adb reverse` carries otherwise. A frame is channel u16, kind u8, length u32 and data:

| Kind | Content |
| --- | --- |
| 1 open | port u16. Only the app opens, and only the control port and the port of its own session |
| 2 data | up to 64 KiB |
| 3 credit | u32: so many more bytes may come. Both sides begin with 256 KiB for each channel |
| 4 close | both directions, no answer |
| 5 control | channel 0, one JSON object |

The app begins with `{"hello":1, …}`: name, Android version, size, density and the largest picture of its decoders. The
service answers with `{"session":{…}}`, which holds what the app gets over adb when it is opened, and `{"end":true}`.
The service may ask for a new hello with `{"hello":1}`. `scripts/ci/try-usb.sh` tries all this with a pretend device,
`scripts/ci/try-tunnel.sh` tries both ends against each other.

### Service and streamer

The first line that the service writes to the streamer's input is `attached`: from then on the end of the input ends the
streamer. Lines such as `bitrate 20000` follow. The streamer prints lines that begin with
`WBEAM_EVENT:` and contain JSON.

## Where the picture comes from

| Name | Way | Extend | Touch |
| --- | --- | --- | --- |
| `gnome` | Mutter's own interfaces | GNOME 43 and newer | through the same session |
| `kde` | KWin's screencast and fake input protocols | KDE Plasma 6 | through KWin; a pen with pressure through `/dev/uinput` |
| `wlroots` | Sway's commands and `wlr-screencopy` | Sway | virtual pointer and keyboard |
| `wayland_portal` | ScreenCast portal, asks the user | where the portal can add a display | on GNOME and KDE, with `/dev/uinput` |
| `evdi` | Display driver, see [DRIVER.md](DRIVER.md) | everywhere | on GNOME and KDE, with `/dev/uinput` |

Automatic takes the desktop's own way if it has one, otherwise the portal or the driver. Mirroring uses `gnome`,
`kde` or the portal.
