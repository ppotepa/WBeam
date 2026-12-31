# WayBeam for Windows

> These results cover the 0.1.3 Windows preview. The [0.2.0 integration](WINDOWS_INTEGRATION_PL.md) needs a fresh hardware run.

27 of 32 checks passed locally (84.375%). All five open checks require physical
hardware or a signed driver. The scale counts checks and does not forecast
the remaining time.

The checklist counts 32 acceptance checks with equal weight. It tracks demonstrated
capabilities, not time spent. A build alone cannot pass a hardware check.

## Foundation

- [x] 01. Run the existing x64 and x86 servers and query their loopback APIs.
- [x] 02. Pass the seven shared WBTP tests for both Windows targets.
- [x] 03. Build the independent egui preview and pass its initial four tests on both targets.
- [x] 04. Verify GStreamer development files and usable capture and codec plugins on both targets.
- [x] 05. Pass API, core and server tests on Windows including file handling.
- [x] 06. Package and locate sibling executables, use native ADB reverse and preserve loopback defaults.
- [x] 07. Exercise start, failure, stop and reconnect paths without leaving a child process.

## Video

- [x] 08. Pass portable TCP readiness and disconnect tests.
- [x] 09. Build and execute the Windows streamer on both targets.
- [x] 10. Receive and decode synthetic WBTP H.264 frames locally.
- [x] 11. Verify Windows monitor capture and encoding locally.
- [x] 12. Exercise hardware acceleration and a software encoder alternative.
- [x] 13. Verify a Windows mirror session via the host control API.
- [ ] 14. Verify real USB display, reconnect and 1080p60 on an Android device.
- [x] 15. Verify wireless display and recovery on an Android device.

## Desktop

- [x] 16. Test device discovery, status and per-device controls in egui.
- [x] 17. Test mode, size, encoder and rate settings and persisted profiles.
- [x] 18. Verify Wi-Fi pairing and APK management paths.
- [x] 19. Provide tray controls and optional user autostart.
- [x] 20. Measure idle and active memory and CPU with a repeatable procedure.

## Input and extra displays

- [x] 21. Test authenticated touch decoding, cancellation and mapping on Windows.
- [ ] 22. Verify opt-in touch with a physical device across scaling and rotation.
- [x] 23. Build an IddCx driver and verify its installation metadata.
- [x] 24. Implement per-session virtual monitor lifetime and fail closed without a driver.
- [ ] 25. Obtain and validate a signed driver package on a Windows test machine.
- [ ] 26. Verify Extend, resolution changes and monitor removal on unplug.
- [ ] 27. Verify two simultaneous devices with independent sessions.

## Distribution and validation

- [x] 28. Build portable Windows bundles with matching application and runtime architectures.
- [x] 29. Build and verify Windows installer artifacts.
- [x] 30. Provide repeatable Windows build and CI checks.
- [x] 31. Run a sustained local stream test and record frame rate and resource use.
- [x] 32. Complete the independent review and document installation, limitations and recovery.

## Evidence

### Physical wireless validation on 2026-12-30

The TB336FU (Android API 36) displayed the animated 1280×720 pattern over
wireless ADB in the separate Preview app. Check 15 covers automatic recovery
of the **video connection**. A local relay cut the Preview TCP connection for
four seconds, leaving wireless debugging and all three existing reverse routes
available. Android resumed presentation 6.707 s after the cut without another
Start. Two new tablet screenshots confirmed motion. A radio outage, roaming,
USB and simultaneous Android devices remain unverified. A separate server
restart required another Start on the PC. The tablet then resumed playback.

All 20 physical Start/Stop cycles restored the original reverse routes.
Android reported 29.907 presentation FPS over 1,800.216 s at 720p30 with
no disconnect and no missing trace IDs. A separate 60.441 s wireless
1080p60 run reached 59.347 FPS. On the final x64 host a repeated TCP cut
recovered in 6.916 s. Starting the API before querying reverse routes also
allowed a forced daemon restart to complete without restarting shared ADB.

The final ZIP and MSI matched 211 files on x64 and 199 on x86. A disposable
Windows 10 Sandbox with vGPU disabled passed install, upgrade, shortcut
launch, cold H.264 capability detection and removal for both architectures.
The upgrade baseline was an intentionally versioned 0.1.2 fixture using
earlier binaries, not a historical release. The guest selected mf264 and
the development PC selected nvenc264. This probe does not encode frames.
Both guest panels initialized on Direct3D 12 after an OpenGL setup failure.
The x86 build uses the [pointer alignment fix](../scripts/windows/PACKAGING.md#direct3d-fallback-on-x86).

The [Polish test report](WINDOWS_DEVICE_PL.md) separates physical results,
simulations, installer checks and the remaining acceptance criteria.

### Historical baseline

Baseline at `2d2d86bb` used an x64 Windows 10 host. The x86 executables ran under
WOW64. The server reported no capture backend. The preview read the local host
probe and only ran ADB on demand. The existing Tauri app is retained.

## Earlier Windows preview results

The [Windows guide](WINDOWS.md) describes the build and smoke checks.
The first local NVENC benchmark received 5,377 synthetic frames in 90.01 s
at 1920×1080, 59.74 fps and 9.87 Mbit/s. Streamer working set was 242.4 MiB
at the end and 263.7 MiB at peak, with 1.029 logical cores occupied on
average. The receiver decodes the first group in memory and counts subsequent
packets. This does not measure Android presentation rate, latency or USB.
An independent plugin selection test with hardware encoders absent used x264.
Forcing an unsupported 4352×240 NVENC mode exercised fallback through Media
Foundation to x264.

The x64 UI measured 117.3 MiB idle and 119.3 MiB streaming in an initial
10-second sample per state. Values varied between launches. The corresponding
server measurements were 11.9 and 13.1 MiB. No comparable Windows Tauri
measurement is available. The UI tests cover profile replacement, the
control API and simulated Android pairing, install and discovery. Actual
tray clicks and sign-in registry changes were not exercised on this machine.

The independent review found a video tunnel lifetime issue, retained input
authorization on a manual restart, a missing parent-death mechanism, encoder
startup failures, and virtual display cleanup and topology risks. Checks now
cover revocation, unconfirmed port quarantine, a forced daemon exit, two
simulated ADB endpoints with concurrent captures, stale-frame rejection and
the helper's identity and clone checks. The host can report ready before its
first GStreamer scan has finished. The probe does not confirm a first frame.

The first driver build reported InfVerif warning 2084 for the inbox WUDFRd
reference. Both desktop architectures target the same x64 driver. Current
driver and installer evidence is recorded below.

### Initial packaged release builds

The initial local packaging runs passed 155 host and streamer tests per
architecture, 12 default panel tests and four protocol core tests per
architecture. The separate ADB integration fixture also passed on both
targets, bringing panel coverage to 13 tests each. SHA-256 comparison of
the ZIP contents and extracted MSI payload against staging covered 208 files
on x64 and 197 files on x86.

The packaged x64 synthetic NVENC run received 5,398 frames in 90.02 s
(59.97 fps, 8.94 Mbit/s). The streamer averaged 0.506 logical cores with
a 185.6 MiB end working set and 203.8 MiB peak. The test decoder processes
the first eight access units and checks for actual decoded output.

| Process | Idle MiB | Streaming MiB | Streaming CPU in cores |
|---|---:|---:|---:|
| x64 panel | 63.2 | 63.6 | 0.008 |
| x64 host | 11.9 | 12.9 | 0.005 |
| x86 panel | 58.8 | 59.4 | 0.006 |
| x86 host | 10.9 | 11.8 | 0.005 |

These are individual ten-second measurements with a simulated device and
the primary desktop captured at 1280×720. The panel was started with
SW_HIDE. Driver, window visibility, system load and warm caches can affect
working set. No GPU-memory measurements were made.

An earlier x64 UI measurement ended because the panel exited unexpectedly.
The cause was not established. Later packaged runs completed the same
measurement. Early dual-stream tests also exposed a mock listing error.
The fixture now distinguishes the terse ADB device state from the long
listing with model information. The video sender waits for a new keyframe
before forwarding dependent frames after a reconnect.

## Earlier isolated preview validation, before physical testing on 2026-12-30

At this checkpoint six physical checks remained open. No tablet app, existing ADB route,
host driver installation or Windows protection was changed. A read-only
check found one TB336FU on wireless ADB with `com.wbeam` version
`0.1.3-alpha.5` and device ports 5000, 5001 and 5002 in use.

| Test | Result |
|---|---|
| Android | Standard and preview each passed 116 tests. The verifier accepted the matching APKs and rejected the wrong package, version name, code and signer. |
| Rust | Each architecture passed 169 host and streamer tests, four protocol core tests and 18 panel tests in each profile, including mock ADB. |
| Packaged host | 20 consecutive synthetic 720p30 Start/Stop cycles, 40 decoded connections. Mean startup 3.97 seconds, range 1.71–12.29. The three simulated legacy routes survived every cycle. |
| Packaged x64 NVENC | 5,406 synthetic 1080p60 access units in 90 seconds over loopback, 60.07 FPS and 8.94 Mbit/s. The receiver decoded the first eight units. This does not establish Android or USB performance. |
| Recovery | A separate forced restart restored the preview session on 25002. Concurrent simulated clients decoded 720p30 on 25002 and 1080p60 on 25003. The second reconnected after the first went offline. |
| Touch | Windows input tests passed on x64 and x86. Board events were simulated at four scale factors. No live touch was injected. |
| Driver | InfVerif /u, /w and /h and Inf2Cat passed without 2084. Verified matching full symbols, rejected stale symbols, checked all four files in the CAB. SignTool rejected the unsigned catalog as expected. |
| Packaging | Matched 208 x64 and 197 x86 payload files and passed clean-environment GStreamer probes. Both MSI packages passed install, same-version upgrade and removal in a Windows 10 Sandbox guest. |

An earlier test timed out at cycle 14 with the host still starting. The
test now lets the host's 45-second watchdog report failures. During the
separate restart check a poll reached a closing socket. The harness now
checks release of both ports before launching the replacement. The restart
result covers an explicit client resume request. The later physical run
described above covers wireless video recovery and visible presentation.

The packaged x64 preview panel used 63.9 MiB idle and 64.2 MiB streaming.
The packaged standard x86 panel measured 60.2 and 61.4 MiB. In a separate
hidden-window comparison without a host, five samples gave a median
119.7 MiB for x64 egui and 302.5 MiB for Tauri including six WebView2
children (21.1 MiB for its parent). The comparison used an external copy
of the same Tauri frontend with Unix-only touch and secret delivery disabled,
a distinct app ID and mock ADB. The working-set sum includes shared pages.
The 100 MiB idle target was not met consistently. No crash dump or event
identified the original unexpected exit. Per-profile lifecycle and panic
logging is now available.
