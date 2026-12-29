# Security boundaries and release review

WayBeam uses ADB reverse for the normal USB workflow. Its control API and video
transport have separate listeners and neither provides application-level
authentication or TLS. Both listeners default to loopback for USB use.

## Listeners

| Interface | Current behavior | Operational requirement |
| --- | --- | --- |
| Control HTTP API, port `5001` by default | Binds to `127.0.0.1`; non-loopback binds require explicit opt-in | Keep local for USB use; any LAN access must be restricted to trusted peers |
| Framed video over TCP, port `5000` by default | Binds to `127.0.0.1`; non-loopback binds require a separate explicit opt-in | Keep local for USB use; inspect all per-device stream ports |

The video behavior is implemented in
[`transport/sender.rs`](../host/rust/crates/wbeamd-streamer/src/transport/sender.rs).
The two listeners have independent bind settings. Check actual sockets with
`ss -ltnp`, including each per-device port.

### Requests from web pages

The control API refuses requests that look like they come from a web page: a
request with an `Origin` header, a `Sec-Fetch-Site` other than `none` or
`same-origin` (so `same-site` and `cross-site` too), or a `Host` that is neither an
IP address nor `localhost` gets `403`. Programs on the same computer
can still call the API, because they send none of these headers.

An Android app built with a host name in `WBEAM_ANDROID_HOST` gets `403` too, because
a web page can use such a name as well. Build it with the computer's IP address.

### Explicit trusted-network access

The API includes unauthenticated session operations such as `/v1/start`,
`/v1/stop` and `/v1/apply`. To deliberately allow a trusted private LAN address,
configure both control and video when launching the daemon from a source checkout:

```bash
WBEAM_CONTROL_BIND_ADDR=192.168.1.20 \
WBEAM_ALLOW_UNAUTHENTICATED_LAN_CONTROL=1 \
WBEAM_STREAM_BIND_ADDR=192.168.1.20 \
WBEAM_ALLOW_UNAUTHENTICATED_LAN_STREAM=1 \
  bash host/scripts/run_wbeamd.sh 5001 5000
```

On source Android deployment, if `adb reverse` is unavailable and the
CLI selects an IP fallback automatically, it now requires matching explicit
control/video bind addresses and both opt-ins. It fails rather than silently
baking an unreachable address into the APK. Advanced explicitly supplied
`WBEAM_ANDROID_API_HOST`/`WBEAM_ANDROID_STREAM_HOST` addresses remain the
administrator's responsibility. A daemon configured only through a systemd
unit must also expose those matching settings to the deployment CLI.

The daemon binary accepts `--control-bind-address` and
`--allow-unauthenticated-lan-control`. The standalone streamer accepts
`--stream-bind-address` and `--allow-unauthenticated-lan-stream`; daemon-spawned
workers inherit the stream environment variables. An invalid or non-loopback
address without its opt-in fails before capture starts. The installer persists
explicitly supplied bind/opt-in variables in its user unit. Services using
`run_wbeamd.sh` can read these `WBEAM_*` keys from user configuration after a
restart; an existing systemd environment override takes precedence. A service
launching `wbeamd-server` directly instead needs the control CLI flags and
stream `Environment=` settings in its unit. The retained native service template
uses this direct form.

LAN mode adds no authentication, authorization or
encryption; do not expose these ports to the internet or untrusted peers.
Authenticated remote access requires protocol and client changes plus testing.

## Touch

A device that may send touches controls the computer, so touch has its own protection
on top of the listeners:

- For each start the panel makes a new random key. The app gets it with the command
  that launches it; the streamer reads it from a file in `$XDG_RUNTIME_DIR` that only
  this user can read. It is never part of the control API, which every app on the
  device can reach. **Stop** in the panel removes the key; **Disconnect** on the device
  ends the picture but keeps the key until the next start.
- The app never sends the key. It signs every message for one connection and one place
  in it, so another app that answers on our port can't learn the key or make up, change
  or repeat a touch.
  The format is in the [wire protocol](telemetry_schema.md#touch-messages).
- The streamer offers touch only for the display that EVDI adds or for the one that you
  chose to mirror, and only on loopback. Either way touch can reach the whole desktop, so
  whoever holds the device can use the computer. The device's card in the panel says so.
  The panel gives no key to devices older than Android 7 and none over `adb tcpip`,
  which is not encrypted.
- A second virtual device is a mouse. It brings the pointer to the display that you touch,
  and presses the left or right button for the [gestures](../README.md#touch) that need
  one. Only signed touches move it or press its buttons.
- Touches are dropped while the desktop does not show the display, because it would
  spread them over the others.
- Fingers and buttons are released at once when the connection ends, and after one second
  of silence.
  Touch pauses while another user is active at the computer, as long as the access to
  `/dev/uinput` comes from the rule below and not from a group or a wider file mode.

What it does not protect against:

- **The permission itself.** `/dev/uinput` is opened for the user who is logged in at
  the computer, by a udev rule with the `uaccess` tag. Every program of that user can
  then create input devices.
- **Other people logged in to the same computer.** The adb server listens on loopback
  without a password, so any local account can control the connected device, and with
  touch on also the computer through it. Switch touch off on a computer that several
  people use at the same time.
- **An untrusted network.** With wireless debugging adb encrypts the connection, but the
  computer does not check that the device is yours. Somebody in the same network can
  pose as it when you press Start, receive the key and control the computer. Use a cable
  or switch touch off there.
- **A malicious app on the device** that takes over our port after the connection dropped.
  It can show its own picture and pass real touches on, so a tap lands on something else
  than what you see. It also sees where you tap. Pressing Start again ends this.

## Other boundaries

- **Desktop WebView:** the main-window capability grants `core:default`.
  Production CSP permits bundled scripts and Tauri IPC; inline styles and
  specified image/font sources remain allowed. Vite/HMR and `unsafe-eval`
  occur only in `devCsp`. Native commands still require review independently
  of WebView permissions.
- **Native commands:** the desktop invokes ADB, systemctl, curl and setup
  helpers. Device serials in daemon URLs are percent-encoded query components;
  process arguments are passed through Rust `Command` APIs. Preserve these
  boundaries when adding commands.
- **Android networking:** HTTP control and framed TCP video use ADB reverse
  by default, with configurable host addresses. `usesCleartextTraffic` and
  the network security `base-config` allow cleartext globally; they are not
  a private-address allowlist.
- **EVDI setup:** package/module installation can require sudo or pkexec.
  Elevation belongs to an explicit installation action. Secure Boot enrollment
  remains a user/firmware action; see the [EVDI guide](EVDI_SETUP_GUIDE.md).
- **Diagnostics:** logs can contain raw device serials, host names, addresses,
  paths and command output. Installed-mode logs belong in user state storage.
  Redact evidence before sharing it publicly.
- **APK signing:** use protected keys and verify the certificate. A signature
  mismatch must not silently delete user data; see
  [Android release signing](ANDROID_RELEASE_SIGNING.md).

## Release verification

1. Test a production desktop build on Linux WebKit: rendering, Tauri `invoke`,
   service actions and modal actions. Separately check development HMR.
2. Test serials containing `&`, `#`, `=`, whitespace and non-ASCII; the daemon
   must receive one serial without injected query parameters. Check missing
   tools and timeouts for native commands.
3. Inspect **both** control and video listeners during a USB session and any
   explicitly configured LAN session. Verify firewall restrictions where needed.
4. Confirm settings, daemon logs and effective-runtime snapshots stay outside
   the read-only package tree; follow the [release checklist](release-checklist.md).
5. Review Android's exported USB receiver, enabled backup policy and collected
   logs before approving the release.

These checks do not constitute a pentest, kernel-driver audit or proof of
complete log redaction. Record unresolved findings with the release evidence.

Source contracts:
[Tauri configuration](../desktop/apps/desktop-tauri/src-tauri/tauri.conf.json),
[capability](../desktop/apps/desktop-tauri/src-tauri/capabilities/default.json),
[Android network policy](../android/app/src/main/res/xml/network_security_config.xml),
[manifest](../android/app/src/main/AndroidManifest.xml),
[control bind policy](../host/rust/crates/wbeamd-server/src/main.rs).
