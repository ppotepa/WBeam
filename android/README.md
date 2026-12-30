# Android app

The receiver of [WayBeam](../README.md): it shows the computer's picture, sends touch, pen,
mouse, keys and text back, and exchanges clipboard, sound and files. One APK for Android 5 and
newer (`minSdk 21`, `targetSdk 35`), Java, application id `com.wbeam`.

## Build and test

```bash
./waybeam android build        # the APK
./waybeam android deploy-all   # build, install and start on every connected device
scripts/check.sh app           # unit tests, APK build and lint, as GitHub does
```

See [build and start](../docs/DEVELOPMENT.md#build-and-start). App, panel and service must come
from the same version. Tests run on the computer, without a device; a change of behaviour needs
one that fails without it.

## Code

Under [`app/src/main/java/com/wbeam/`](app/src/main/java/com/wbeam/):

| Package | What it does |
| --- | --- |
| `stream/` | Video connection: frames, decoder, reconnects, picture shape |
| `input/` | Signed messages to the computer: touch, pen, mouse, keys, on-screen keyboard |
| `sound/` | The computer's sound |
| `share/` | Clipboard and "Send to computer" |
| `usb/` | The cable without USB debugging: a tunnel that stands in for `adb reverse` |
| `api/` | HTTP requests and status polling |
| `startup/`, `ui/` | Screen without a picture, bar over the picture |
| `telemetry/` | Numbers about playing, for the service |

`MainActivity` puts them together. What goes over the wire is described in
[between the parts](../docs/DEVELOPMENT.md#between-the-parts). The app reaches the computer on
`127.0.0.1`, through `adb reverse` or through the tunnel of `usb/`; touch, keys and clipboard are
sent only that way.

Texts are in `res/values` and `res/values-pl`; a test keeps the two together.
