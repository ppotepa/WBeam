# Windows packages

Extract the entire portable ZIP and run `bin\wbeam-desktop-egui.exe`. The MSI
installs the same files under Program Files and adds a **WayBeam** shortcut to
the Start menu. Choose one architecture per machine. Both installers use one
upgrade code and support replacement at the same product version.

Builds without local runtime DLLs need the Microsoft Visual C++ v14
Redistributable for the **package** architecture, including x86 on 64-bit
Windows. To include supported app-local runtime files, pass `-VCRedistDir`
to `build.ps1` or `package.ps1` with the matching Visual Studio
`VC\Redist\MSVC\<version>\<arch>\Microsoft.VC<toolset>.CRT` directory.
The packager checks signatures and architectures and includes only imported
release DLLs. Update these DLLs when updating the package. Check
[Microsoft's redistribution terms](https://learn.microsoft.com/en-us/cpp/windows/redistributing-visual-cpp-files?view=msvc-170)
before distributing a build outside your organization.
The Media Foundation encoder also needs Windows media components. Android
Platform Tools (ADB) and the virtual display driver are separate prerequisites
for their respective features. The included `waybeam-display.exe` is a helper.
The packages do not contain or install drivers, ADB or a system GStreamer SDK.

## Package existing release binaries

Use PowerShell 7 and WiX Toolset 5 (`wix` on PATH). Point `$out`, `TEMP` and
`TMP` at build directories outside the checkout. Use the matching SDK prefix
from `get-gstreamer.ps1`. The following example assumes `$release` holds the
four x64 release binaries and `$sdk` is the SDK extraction directory.

```powershell
$package = @{
    Arch = 'x64'
    Desktop = "$release\wbeam-desktop-egui.exe"
    Server = "$release\wbeamd-server.exe"
    Streamer = "$release\wbeamd-streamer.exe"
    Display = "$release\waybeam-display.exe"
    GstRoot = "$sdk\gst\msvc_x86_64"
    OutDir = $out
}
& ./scripts/windows/package.ps1 @package
```

For x86, use `Arch = 'x86'`, the `msvc_x86` prefix and the 32-bit executables.

### Direct3D fallback on x86

Use `scripts/windows/build.ps1 -Arch x86` to build the panel. A direct
`cargo build` without the override reproduces a startup panic on the
Windows 10 software Direct3D device when OpenGL 2.0 is unavailable.
The [Direct3D 12 stream layout](https://learn.microsoft.com/en-us/windows/win32/api/d3d12/ns-d3d12-d3d12_pipeline_state_stream_desc)
uses pointer alignment for each tag and data pair. The locked wgpu-hal
30.0.2 uses eight bytes even in a 32-bit process. The x86 build verifies
the crate archive against its pinned SHA-256, extracts a private copy under
`x86/wgpu` and uses Rust pointer alignment there. Its Cargo override applies
only to the desktop build and tests. The shared registry and x64 build
stay unchanged. Use separate output roots for concurrent jobs.

On dependency upgrades review `prepare-wgpu-x86.ps1`. Retire the override
when the upstream version passes the x86 shortcut test without OpenGL
acceleration. Keep the clean guest test below as the regression test.

### Package validation and Android options

`package.ps1` checks each PE machine type. It defaults to the desktop crate
version. Override it with `-Version X.Y.Z`, use `-SkipMsi` for a portable build
without WiX, or pass `-Apk <file>` to bundle an Android build as
`bin\wbeam-android.apk`. This option accepts only the standard Android app.
The packager verifies the application ID, version and certificate before
replacing a previous package. Use Java and Android SDK build tools 35.0.0.
Set `WBEAM_ANDROID_SIGNER_SHA256` to the trusted certificate fingerprint and
`WBEAM_BUILD_REV` to the expected version name (also set by `build.ps1`).
Set `WBEAM_VERSION_CODE` when the expected code differs from 1.
Distribute the isolated `com.wbeam.winegui` preview APK separately and verify
it with `install-preview.ps1`. Omit the APK for desktop-only releases.

The output directory contains `WayBeam-Windows-x64\`, `WayBeam-Windows-x64.zip`
and `WayBeam-Windows-x64.msi` or their x86 equivalents. Each run replaces
the generated staging directory. Keep personal files outside it. The script
does not sign the outputs.

## Driver symbols

The separate `driver-submission.ps1` CAB step checks that the display DLL
references `WayBeamDisplay.pdb` without a build path. Put `llvm-pdbutil.exe`
on PATH to verify that the PDB contains full debug information and matches
both the DLL's CodeView GUID and age. A rebuild can reuse the GUID with a
different age. A mismatch stops CAB creation. If LLVM is missing, the script
warns that symbol identity remains unverified. Keep the driver CAB separate
from the desktop installers.

## Runtime and validation

Keep the four programs and imported DLLs together in `bin`. GStreamer locates
its selected plugins in `lib\gstreamer-1.0` and its scanner in
`libexec\gstreamer-1.0`. No PATH change is needed for these components.
Keep the SDK version inventory and license notices in `share` with the
package. The inventory covers the full SDK. Review redistribution terms,
including x264 and x265, before publishing a release.

In a fresh PowerShell session, check an extracted ZIP with a new registry
cache and no SDK on PATH. The probe constructs a capture pipeline and reports
the selected encoder without starting a stream.

```powershell
$env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
$env:GST_REGISTRY_1_0 = "$env:TEMP\waybeam-$(New-Guid).bin"
& "$out\WayBeam-Windows-x64\bin\wbeamd-streamer.exe" --probe-windows --encoder h264
```

Inspect the MSI without installing it. WiX writes the extracted files under
their MSI identifiers. Match each `File` entry to its containing directories
in the decompiled XML to compare its hash with the staged file.

```powershell
wix msi decompile -sui -x "$out\verify-x64" -o "$out\verify-x64.wxs" "$out\WayBeam-Windows-x64.msi"
```

## Check install, upgrade and removal

Keep the baseline and candidate in separate directories. For each architecture
copy the matching `.msi`, `.zip` and `.sha256` files from each trusted build.
`check-package.ps1` writes the checksums after comparing the package contents.
The checksums detect mismatched files. They do not authenticate the publisher.

Use 64-bit PowerShell 7. The default dry run reads both MSI databases and
hashes the ZIP payloads in memory. It checks the architecture, product family,
machine scope, checksums and version order. An upgrade requires distinct
product codes. Different builds at the same version are supported.

```powershell
$test = @{
    Baseline = $previousPackages
    Candidate = $newPackages
    Arch = 'x64'
}
& ./scripts/windows/check-msi-lifecycle.ps1 @test
```

For the live test, use an elevated shell on a clean, disposable Windows image
with the matching VC++ runtime, or a fresh image without that runtime when
testing app-local DLLs. Take a snapshot first. Set `$reports` to an
external test output directory, then run the following command only on that
image. Repeat from the clean snapshot with `Arch = 'x86'` for WOW64.

```powershell
& ./scripts/windows/check-msi-lifecycle.ps1 @test -Execute -LaunchPanel -ProbeStreamer -LogDir $reports
```

The test refuses an existing WayBeam registration, installation folder or
Start menu shortcut. After install and upgrade, it checks that exactly one
expected product is registered, verifies the shortcut, and compares every
installed file to its path and SHA-256 digest in the matching ZIP.
`-LaunchPanel` also starts the upgraded app via its shortcut, waits for the
new process to initialize egui and saves its diagnostic log. `-ProbeStreamer`
starts the installed streamer with a fresh plugin registry, only Windows
directories on PATH and no inherited GStreamer settings. Removal
must leave no product, shortcut or package directory. The test stops on
the first failure, including a reboot request. Save the verbose installer
logs from the printed directory and restore the snapshot after each run.
Only a completed live run counts toward clean Windows acceptance.
