# WayBeam Desktop for Windows

WayBeam uses an Android device as a display for the Windows desktop. Select
**Start host** to run the sibling `wbeamd-server.exe` in your Windows session.
The host runs the sibling `wbeamd-streamer.exe` and uses the GStreamer runtime
included in the ZIP or MSI. For **Extend desktop**, the host also needs a working
WayBeam virtual display driver and its sibling `waybeam-display.exe` helper.

Connect Android through USB debugging or **Add a device over Wi-Fi**, which
uses Android Wireless debugging. WayBeam carries video and control over ADB
reverse. Android must have the WayBeam app. To install it from the panel,
place `wbeam-android.apk` next to WayBeam Desktop or set `WBEAM_ANDROID_APK`
to the APK path.

The panel reads ADB from `WBEAM_ADB_BIN`, a sibling `adb.exe`, a sibling
`platform-tools/adb.exe` or PATH. The host listens on `127.0.0.1:5001` by
default. Set `WBEAM_CONTROL_PORT` when using a different local control port.

Under **Options**, choose a standard or adaptive profile, resolution, frame
rate and bitrate for each device. The Windows panel uses H.264. While the
display is active, its card shows the host state and available live
statistics. On an Android 7 or newer USB device, select **Allow touch control
for this session** before starting the display to opt in. Closing the panel
revokes touch authorization.

Settings can hide the panel in the Windows tray or opt in to starting at
sign-in. Click the tray icon to restore the panel. Use **Stop** before closing
if you want the active video session to end. See the [Windows preview
guide](../../../docs/WINDOWS.md) for the full build, setup and test procedure.

## Build and test

Build from the repository root with Rust, the MSVC build tools and the
Windows SDK. Set `CARGO_TARGET_DIR` to the build output directory.

```powershell
cargo test --locked --release --manifest-path desktop/apps/desktop-egui/Cargo.toml
cargo build --locked --release --manifest-path desktop/apps/desktop-egui/Cargo.toml
```

For x86, install Rust's `i686-pc-windows-msvc` target and pass
`--target i686-pc-windows-msvc`. The headless tests use simulated devices and
a loopback mock of the host API.
