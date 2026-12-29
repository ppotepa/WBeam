# Source installer

The installer prepares a source checkout, builds the host daemon and streamer,
installs a systemd user service, builds the Android app and puts it on your device.
Run it as your normal desktop user from the repository root; package operations
request `sudo`. For the short way, follow [Install](../README.md#install) in the
README; this guide has the details. For the build/deploy development loop, use
`./redeploy-local` instead.

## Choose a setup path

```bash
./install-waybeam                           # asks which way to capture
./install-waybeam --dry-run                 # inspect the plan
./install-waybeam --backend wayland         # Wayland Portal setup
./install-waybeam --backend evdi            # EVDI virtual display setup
```

`./waybeam install` is an alias for the same wizard.

| Selection | Meaning |
| --- | --- |
| `wayland` | Setup for Wayland Portal capture. Requires a working Wayland session, compositor portal and PipeWire. Needs no driver. Every portal can mirror a screen; adding a display needs its "virtual" source, which GNOME 43 (Debian 12) does not have. |
| `evdi` | Setup for EVDI capture. Requires a compatible kernel module, userspace library and DRM device access. Adds displays without asking, also for several devices, and lets an extended display take touches. |
| `auto` (default) | Prompts interactively; selects `wayland` with `--yes` or outside an interactive terminal. |

To add the driver later, run the installer again with `--backend evdi`. It installs
the driver and builds the streamer for it. **Install driver** in the panel's Settings
does only the first part, which is enough where `libevdi` was there at the first
build: on Debian and Ubuntu, but not on Fedora.

The installer writes the selected backend into the service environment:
`evdi` or `wayland_portal`. This fixes the daemon default for that installation;
the choice in the panel, or in an API call, still takes precedence. Explicit control/video
bind variables supplied to the installer are persisted as well; see the
[network policy](SECURITY_RELEASE.md) for the required LAN opt-ins.

X11 code and helpers remain as a legacy path. The current installer rejects
`--backend x11` and the daemon's normal start path accepts only available EVDI
or Wayland Portal backends. X11 is not an automatic fallback.

## What is installed

| Host | Automatic dependency work |
| --- | --- |
| Fedora | Calls [`fedora-setup.sh`](../scripts/fedora-setup.sh) for native build tools, Tauri/GStreamer dependencies and Android SDK. Adds `--with-evdi` when selected. See [Fedora setup](FEDORA_43_SETUP.md). |
| Debian / Ubuntu | Installs native host build libraries with `apt`, including `libevdi0-dev` on Debian 12 and `libevdi-dev` on Ubuntu; adds DKMS, running-kernel headers and `evdi-dkms` for EVDI. |
| Other distributions | Automatic wizard installation stops; prepare dependencies manually and use `--skip-system-deps`. |

The Debian/Ubuntu branch does not install everything: Rust/Cargo, ADB, the Android
JDK/SDK and the desktop's Node/Tauri dependencies must be there first. The commands
for them are in [Prepare the computer](../README.md#1-prepare-the-computer). Portal
runtime services must also be installed and active, as they are on a GNOME desktop.
Source builds need network access to fetch dependencies.

The remaining stages are:

1. Build `wbeamd-server` and `wbeamd-streamer` through `./waybeam host build`.
2. Write `~/.config/systemd/user/wbeam-daemon.service` and enable/start it.
3. Report binary, service and local control API status.
4. Select an authorized ADB device, run `./waybeam android deploy`, and report
   host/APK version parity with `./waybeam version doctor`.

Without an authorized device, stage 4 waits. Press Enter to look again, or type
`skip`. After `skip` the app is not built; run `./waybeam device setup` later.

EVDI setup may require matching kernel headers, module signing/MOK enrollment,
a new login for group membership, or a reboot. `--yes` accepts the setup plan;
it cannot complete firmware or Android trust prompts.

### Secure Boot

With Secure Boot the computer loads only drivers that are signed with a known key.
`mokutil --sb-state` says whether it is on. The EVDI driver is built on your computer,
so its key must be enrolled once:

- **Fedora:** the installer asks for a one-time password and then stops. Restart, choose
  **Enroll MOK**, **Continue**, **Yes** and type the password. Then run
  `./install-waybeam --backend evdi` again.
- **Debian and Ubuntu:** the installer goes on and warns that EVDI did not load. On Debian run
  `sudo mokutil --import /var/lib/dkms/mok.pub`, restart and enroll the key in the same way.
  Ubuntu asks for the password by itself while it installs the driver.

These steps follow the scripts and the distributions' tools; nobody has recorded them on a
computer with Secure Boot yet.

## Useful options

```bash
./install-waybeam --yes --backend wayland --skip-device
./waybeam device setup                     # retry phone onboarding only
./waybeam device setup --android-serial SERIAL
```

The phone needs USB debugging enabled and its authorization prompt accepted.
Some devices also require permission to install via USB. With multiple devices,
select one interactively or supply `--android-serial`.

Use `--skip-system-deps`, `--skip-build`, `--skip-service` or `--skip-device`
to omit an already completed stage. `--control-port` and `--stream-port`
default to `5001` and `5000`. See `./install-waybeam --help` for all options.

## State and verification

The wizard writes `${XDG_STATE_HOME:-$HOME/.local/state}/wbeam/install-state.json`
with the selected backend, distro, service/device status and reboot indicator.
A missing or unauthorized phone can leave onboarding pending without failing
host setup. The validation stage reports readiness; a successful wizard exit
is not proof that a stream rendered on the device.

After setup:

```bash
systemctl --user status wbeam-daemon.service
./waybeam host probe --json
./waybeam version doctor
```

Open the panel with `./desktop.sh --release`, start a picture as described in the
[user guide](USER_GUIDE.md) and check that the device shows it. Touch needs one more
permission, which the installer does not grant; see [Touch](USER_GUIDE.md#allow-it-once).

This wizard builds from source. There are no published packages yet; the
[release checklist](release-checklist.md) lists what they need first.
