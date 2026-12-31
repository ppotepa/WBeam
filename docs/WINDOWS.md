# WayBeam Windows preview

The native Rust panel uses egui with OpenGL. If OpenGL setup fails before
the first panel is created, Windows retries once using Direct3D 12 via wgpu.
An error after panel creation ends the window loop and goes to the log.
Build x86 with the [Windows build script](../scripts/windows/PACKAGING.md#direct3d-fallback-on-x86)
to include the 32-bit Direct3D alignment fix.
The standard Linux desktop and
Tauri sources remain available. This preview targets x64 Windows and x86
processes on x64 Windows (WOW64). Native 32-bit Windows has not been tested.
The [0.2.0 integration report in Polish](WINDOWS_INTEGRATION_PL.md) lists automated checks and
the hardware still needed for acceptance. The [acceptance checklist](WINDOWS_PROGRESS.md) records the earlier 0.1.3
hardware tests. Recheck those results with matching 0.2.0 builds of the panel,
host, streamer and Android app before release.

## What changed in 0.2.0

Video uses WBTP with a version 3 stream handshake. The host generates a
new key on Start, including after a host restart on the same port. The panel
passes it through ADB standard input to the protected Android launch alias.
Start the stream from the panel after restarting the host. A decoder reconnect
within a live session keeps the original key. A new connection can replace a silent
one after authenticating. The streamer checks the touch grant again on reconnect.

The panel reads the local API credential from the profile's
`wbeam-api-header` file. The device uses a separate token derived from the
session key. Keep both that file and the `wbeam-session-*` files private.
USB touch requires an additional grant for the exact wired connection.
Closing the panel revokes the grant. USB and Wi-Fi on Windows both use ADB.
Native USB accessory support remains on Linux.

## Test alongside the standard app

Set `$env:WBEAM_PROFILE = 'winegui'` in a fresh PowerShell session before
launching `bin\wbeam-desktop-egui.exe`. Select **Start host** in that panel.
The host inherits the profile. A missing or mismatched profile on the control
API prevents the preview panel from starting or stopping a stream. Closing
the shell leaves the normal launch configuration unchanged.

| Setting | Standard | Preview |
|---|---|---|
| Android app | `com.wbeam` | `com.wbeam.winegui` (WayBeam Preview) |
| Android video and control | assigned video port and 5001, with 5000 also forwarded | 15000 and 15001 |
| Host base and control | 5000 and 5001 by default | 25000 and 25001 |
| Host video | assigned per device | 25002–25999 |
| User data below `%LOCALAPPDATA%\WayBeam` | main folder | `Preview` |

Use the isolated APK for testing. Keep the existing app and its data.
Obtain the expected version and signing certificate SHA-256 from the trusted
build. The local debug key is stored under the matching Android build folder.
These commands export only its public certificate and verify the APK offline.

```powershell
$android = "$out\android"
keytool -exportcert -alias androiddebugkey -keystore "$android\android-home\debug.keystore" -storepass android -file "$android\debug-public.der"
if ($LASTEXITCODE) { throw 'Cannot export certificate' }
$verify = @{
    Apk = "$android\wbeam-winegui.apk"
    Revision = $revision
    VersionCode = 1
    SignerSha256 = (Get-FileHash "$android\debug-public.der").Hash
}
& ./scripts/windows/install-preview.ps1 @verify
& ./scripts/windows/check-apk.ps1 -AndroidBuild $android -Revision $revision -SignerSha256 $verify.SignerSha256
```

Only with permission to install on that device, use
`& ./scripts/windows/install-preview.ps1 @verify -Serial $serial -Install`.
Take the exact serial from `adb devices -l`, including spaces. The script
checks the package ID, both version fields and the pinned signer with
[apksigner](https://developer.android.com/tools/apksigner). It never uninstalls
or clears either app. The preview panel disables direct installs and sign-in
launch. Keep preview APKs separate from the standard installer payload.

Choose **Options**, set 1280×720 and 30 fps, then **Stream test pattern**.
This sends an animated scene with touch and desktop capture off. Check for
visible motion separately. Select **Stop display** before leaving the test.
Compare `adb -s $serial reverse --list` before and after. The preview should
release both of its routes and preserve every existing route. Avoid other
tools changing routes during shutdown. ADB has no conditional remove.

After an unexpected host exit, start the Preview host first. When its
control API is listening again, check the routes and choose Start for the
same device. During testing ADB requests stalled while Android kept trying
to reach the absent API via reverse forwarding. Avoid restarting a shared
ADB server or clearing unrelated routes. Starting the host alone leaves
the session idle until the PC explicitly requests a stream.

## Try Mirror

1. Choose one architecture. Use x64 on a 64-bit PC unless a 32-bit process is
   needed. Extract the entire ZIP into its own folder, or use the matching MSI.
   Both are unsigned development artifacts. The earlier 0.1.3 preview passed installation,
   same-version upgrade and removal in a Windows 10 Sandbox guest. Repeat these checks for 0.2.0.
2. Install Android SDK Platform Tools. Packages built with app-local
   Microsoft VC++ DLLs already include the required C++ runtime. For other
   builds install the matching Visual C++ v14 Redistributable. See the
   [packaging guide](../scripts/windows/PACKAGING.md).
   Put `adb.exe` on PATH, set `WBEAM_ADB_BIN` to its full path,
   or place the whole `platform-tools` folder under `bin`. The package
   supplies GStreamer. Keep its `bin`, `lib`, `libexec` and `share` together.
3. Put the matching Android build at `bin\wbeam-android.apk` or set
   `WBEAM_ANDROID_APK` before starting the panel. Debug APKs use a local test
   signing key. An existing installation signed by another key cannot be
   updated in place. Keep the existing app and obtain a matching signed APK
   in that case. The standard Windows panel uses Java and Android SDK Build
   Tools 35.0.0 under `ANDROID_HOME` to validate the APK. Set
   `WBEAM_ANDROID_SIGNER_SHA256` to the trusted certificate digest without
   colons. The version defaults to the panel build revision and code 1.
   Use `WBEAM_BUILD_REV` and `WBEAM_VERSION_CODE` for another trusted build.
   No APK is installed automatically.
4. Start `bin\wbeam-desktop-egui.exe` or use the WayBeam Start menu shortcut.
   Choose **Start host**. The first GStreamer scan can take over 30 seconds.
   Refresh if capture is still unavailable. The host defaults to loopback
   control port 5001. Keep the control and video listeners local.
5. For USB, enable Android USB debugging, connect a data cable and authorize
   the computer on the unlocked device. For Wi-Fi, use Android Wireless
   debugging. Use the pairing dialog's address and six-digit code to pair,
   then use the connection address from the main debugging screen. The two
   ports can differ. The app expects one active transport per tablet.
6. Install the Android app from its device card if needed. Start with
   1280×720 at 30 fps. Select **Mirror** to capture the primary screen.
   Video uses H.264. The host tries available encoders in order, starting with
   NVIDIA CUDA and NVENC, then Media Foundation, other hardware encoders,
   x264 and OpenH264. Each attempt waits for an encoded sample.
   A successful capability probe only checks that a pipeline can be built.
7. For USB touch, explicitly enable touch before starting the display.
   Android 7 or newer is required. Permission applies to that session.
   Stopping, closing the panel or losing authorization revokes it.
   The tray's **Quit panel** closes the UI. **Hide in system tray** keeps
   it running. Use **Stop** on each card to end streaming before quitting.
   A running host may remain after the panel exits.

The panel stores preferences in `%LOCALAPPDATA%\WayBeam\desktop-profiles.json`.
Sign-in launch is off by default. Turn it off in Settings before moving or
removing a portable copy. That option controls the current user's
`WayBeamDesktop` Run entry. No background service installation is required.

## Additional displays

Extend requires an independently signed and installed WayBeam IddCx adapter.
The ZIP and MSI contain only the helper. The experimental driver is x64 and
targets Windows build 19041 or newer. An x86 app on an x64 system uses the
same x64 driver. No native x86 driver is provided.

The device must be enumerated as `Root\WayBeamDisplay`. Staging the INF alone
does not create that device. The [driver build](../host/windows/display/build.ps1)
generates an unsigned catalog for validation. A release must go through
driver signing and testing on a dedicated machine. Do not disable Windows
driver signature enforcement. The helper's `--probe` tests the device handshake.
If Windows leaves the target disabled or cloned, select **Extend desktop to this
display** in Settings while the target exists. WayBeam will reject an
unverified target. It will not change other monitor paths automatically.

Each session owns a display handle. Closing the pipe releases that display.
The helper checks the monitor identity, independent source and target every
250 ms. The virtual display mode is 60 Hz. Successful monitor creation,
capture on different GPUs, changing modes and unplug recovery require tests
with a signed driver.

### Driver signing and test machine

After an x64 build with `-WdkRoot`, prepare the submission separately from
the desktop bundles. Keep LLVM's `llvm-pdbutil.exe` on PATH to validate the
DLL/PDB identifier, age and presence of full debug data.

```powershell
& ./scripts/windows/driver-submission.ps1 -DisplayBuild "$out\x64\display" -OutDir "$out\driver"
```

The unsigned CAB contains the DLL, INF, catalog and full PDB in one driver
subfolder. The script re-extracts it and compares hashes. Have the authorized
publisher follow [Microsoft's attestation procedure](https://learn.microsoft.com/en-us/windows-hardware/drivers/dashboard/code-signing-attestation)
to sign and submit the CAB. Extract the returned package into a new directory.
Use `& ./scripts/windows/driver-submission.ps1 -SignedDriver $signed` to
verify the returned catalog and membership of both INF and DLL with
[SignTool](https://learn.microsoft.com/en-us/windows-hardware/drivers/devtest/signtool).
An unsigned local catalog must fail this check.

Only after approval on a dedicated test machine, record physical monitor
positions, resolutions and rotation, provision the signed root adapter,
and run `waybeam-display.exe --probe`. Use **Extend desktop** with an
identifiable test window. Check WGC capture of the independent display.
Stop, change size, start again, then unplug. Check that the added target
disappears on Stop, loss of the device, or host exit. Compare all remaining
monitor paths with the original layout. Leave Windows protections enabled.

## Troubleshooting

- If the panel cannot find a service, check the sibling executables and
  `%LOCALAPPDATA%\WayBeam\logs`. Check for a host already using port 5001.
  An older host may have different capabilities. Use matching binaries from
  one build. The optional `WBEAM_CONTROL_PORT` selects a local control port.
  The preview always uses 25001. For unexpected exits inspect
  `desktop-egui.log` in the profile directory. It records startup, panic
  locations and normal window-loop exits. Check Windows Application events
  for native termination if the file ends without an exit record.
- Use `adb devices -l` to identify offline or unauthorized devices. Check
  `adb -s SERIAL reverse --list` for the device's routes. The host creates
  mappings for 5000 and the assigned video port and keeps 5001 for control.
  A stop removes only its own video entries. If removal cannot be confirmed,
  a marker under `%LOCALAPPDATA%\WayBeam\reverse-ports` prevents reassignment.
  Leave these markers in place while stale mappings may exist. New Windows
  routes use `--no-rebind`. The preview records ownership across daemon
  restarts and can recover a reserved port for the same serial.
- An absent or failed driver disables Extend. Use Mirror to test capture on
  the primary screen. A monitor layout change can require restarting an
  Extend session. Reconnect USB after unlocking if touch was unavailable.
- The APK, driver and Windows packages have separate signing requirements.
  Retain existing installations when testing an unsigned preview.

## Reproduce the build

Use PowerShell 7, Rust with an MSVC target, Visual Studio C++ build tools,
Windows SDK 10.0.26100.0, Git, curl and WiX 5.0.2. Set `$out` to an external
build directory with sufficient free space. Run each build in a separate
PowerShell process. The default SDK download is checksum-verified GStreamer
1.26.11. Pass `-GstRoot` to reuse an extracted MSVC prefix.

```powershell
pwsh -NoProfile -File ./scripts/windows/build.ps1 -Arch x64 -OutDir $out
pwsh -NoProfile -File ./scripts/windows/build.ps1 -Arch x86 -OutDir $out
```

Install the Rust target `i686-pc-windows-msvc` for x86. Use the x64 WDK
NuGet package's extracted `c` directory as `-WdkRoot` only on the x64 build
to additionally compile the driver. This does not sign, install or package
it. Pass the same `-Revision` to both builds and to the Android script when
building outside a normal Git revision.

```powershell
$revision = "0.2.0.$(git rev-parse --short=5 HEAD)"
pwsh -NoProfile -File ./scripts/windows/build-android.ps1 -OutDir "$out\android" -Revision $revision
pwsh -NoProfile -File ./scripts/windows/build-android.ps1 -OutDir "$out\android" -Revision $revision -Profile winegui
```

To include the Android cable interop tests, build the local TCP fixture and
set the following variable before the two Android builds. Use a build-drive
folder for the target directory. The fixture needs no physical USB device.

```powershell
cargo build --locked --release --manifest-path host/rust/Cargo.toml -p wbeamd-usb --example tunnel_host --target-dir "$out\tunnel"
$env:WBEAM_TUNNEL_HOST = "$out\tunnel\release\examples\tunnel_host.exe"
```

The optional debug APK build needs JDK 21, the Android SDK, platform 35 and
build tools 35.0.0. The script stages non-ignored sources and uses isolated Gradle
and Android user directories. Keep that Android user directory to reuse the
development signing key. To reuse those directories with a new output folder,
pass the earlier build folder as `-CacheDir`. See [packaging details](../scripts/windows/PACKAGING.md).
The manual Windows GitHub workflow builds both CPU architectures. Hardware
validation is separate.

## Local verification

For these commands use a build-drive TEMP and TMP, a writable external build
folder, Python 3 and the full GStreamer SDK. Set `$bin` to the packaged
`bin` folder. `WBEAM_DECODER_BIN` must point to a full SDK's `bin` matching
Python's bitness, even when the streamer is x86. The in-memory video decoder
requires the libav plugin.

```powershell
rustc --edition 2021 scripts/windows/mock-adb.rs -o "$out\mock-adb.exe"
python -B scripts/windows/check-video.py --streamer "$bin\wbeamd-streamer.exe" --size 1920x1080 --fps 60 --seconds 90 --sessions 1
python -B scripts/windows/check-host.py --server "$bin\wbeamd-server.exe" --mock-adb "$out\mock-adb.exe" --desktop-ui "$bin\wbeam-desktop-egui.exe" --preview --cycles 20 --restart --dual
python -B scripts/windows/test_android_metrics.py
```

Both checks use synthetic video unless `--desktop` is set. The host check
uses simulated ADB endpoints and a temporary local profile. Stop any running
preview host before using `--preview`. The test verifies ownership of the
loopback listener on each launch. Pass `--failure-dir "$out\failures"` to
retain full logs from failed runs. The restart test terminates only the
test daemon and requests the previous session again. The dual test exercises
720p30 and 1080p60. It simulates an unplug, keeps the second client connected
on its original socket and requires a contiguous frame sequence during the
outage and at least 60 frames after cleanup. A read gap above three seconds
fails this test. The idle and active measurements cover
ten seconds each. CPU is expressed in occupied logical cores. Working set
includes shared pages. A per-process value does not measure total system cost.

## Reading the Android measurements

`recv_fps` counts complete video access units. `decode_fps` includes decoded
pictures discarded for arriving late. On Android 14 and later, `present_fps`
uses [surface-rendered callbacks](https://developer.android.com/reference/android/media/MediaCodec.OnFrameRenderedListener).
They can arrive in batches. Without callbacks the rate stays zero. Older
releases estimate presentation from buffers submitted for rendering. Check
visible motion on the tablet separately.

## Physical checks

Use the preview host and the matching verified APK. Record the original
reverse listing and do not interrupt a shared debugging transport. For an
authorized Wi-Fi test, start the 720p30 pattern on the tablet. On an isolated
test link, briefly interrupt connectivity during the recovery observation.
Confirm visible motion resumes without manually restarting playback. Test a
host restart separately. For USB use the wired serial, 1920×1080 at 60 fps,
and Android 14 or newer. Run the two observations separately.

```powershell
python -B scripts/windows/check-android.py --serial "$wifiSerial" --seconds 90 --require-recovery > "$out\wifi.jsonl"
python -B scripts/windows/check-android.py --serial "$wifiSerial" --seconds 60 --measure-1080p60 > "$out\wifi-hd.jsonl"
python -B scripts/windows/check-android.py --serial "$usbSerial" --seconds 1800 --usb-1080p60 > "$out\usb.jsonl"
```

Select the matching pattern before each command. The optional second
command measures full HD over the selected link without assigning a USB
verdict. The observer reads the Android SDK level and host telemetry. It never
changes routes or controls playback. It checks the device, session, source,
geometry, host uptime and fresh client reports. Recovery requires five seconds
of motion before a reported disconnect and ten seconds after the final
interruption. Missing telemetry alone cannot establish a disconnect.
A stability run must span 1,800 seconds on the Android sample clock.
The USB check requires consecutive
trace IDs, stable connection identity and at least 58 time-weighted
presentation FPS. Confirm the picture visually and retain the reports.
Also record 20 consecutive physical Start/Stop cycles. With two physical
devices, use different sizes, record both serials, ports and telemetry,
then verify the second display continues while the first disconnects.

For an approved touch test, open the [local touch board](../host/windows/display/touch-test.html)
on a dedicated display. Reset browser zoom, enter full screen and check all
nine targets and simultaneous contacts at 100%, 125%, 150% and 200% Windows
scaling. Test focus loss, half-turns, app exit, reconnect and Stop. Verify
the board reports no stuck contacts and input stays on the intended
monitor. Reauthorize touch explicitly for each new USB session.
