# Android Client

The `:app` Gradle module provides the Android receiver (`com.wbeam` by default),
MediaCodec video decoding, connection diagnostics and client metrics. Session lifecycle and adaptation remain owned by the host daemon.

## Build and Deploy

Run from the repository root after [source setup](../docs/INSTALLER_WIZARD.md):

```bash
./waybeam android build
./waybeam android deploy
./waybeam version doctor
```

For multiple devices, set `WBEAM_ANDROID_SERIAL=<serial>` before a command or use
`./waybeam android deploy-all`. Accept USB debugging authorization on the device.
Signed release builds have separate
[signing requirements](../docs/ANDROID_RELEASE_SIGNING.md).

## Compatibility and Transport

[`app/build.gradle`](app/build.gradle) builds one APK with `minSdk=21` (Android 5)
and `compileSdk=targetSdk=35`. The build scripts still pass `WBEAM_MIN_SDK`; it
has no effect.

H.264/H.265 availability depends on the device decoder; validate real devices with
the [release checklist](../docs/release-checklist.md).

The transport is TCP through **ADB reverse**. Both host listeners bind loopback by
default, so a direct network address also requires the explicit
[trusted-interface configuration](../docs/SECURITY_RELEASE.md).

## Code Map

Under [`app/src/main/java/com/wbeam/`](app/src/main/java/com/wbeam/):

| Package | Responsibility |
|---|---|
| `stream/` | WBTP parsing, H.264/H.265 MediaCodec decoding, reconnects |
| `api/` | Host HTTP client and status polling |
| `input/` | Signed messages to the computer (key proof, picture size, shown frames, touch), full-screen mode |
| `telemetry/` | Client metrics for the computer |
| `startup/`, `ui/` | Connection screen, bar over the picture, lifecycle and activity coordinators |

See [wire and telemetry contracts](../docs/telemetry_schema.md).
