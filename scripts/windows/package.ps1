#requires -Version 7
# Assemble the same relocatable GStreamer prefix for the ZIP and WiX installer.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('x64','x86')][string]$Arch,
    [Parameter(Mandatory)][string]$Desktop,
    [Parameter(Mandatory)][string]$Server,
    [Parameter(Mandatory)][string]$Streamer,
    [Parameter(Mandatory)][string]$Display,
    [Parameter(Mandatory)][string]$GstRoot,
    [string]$VCRedistDir,
    [Parameter(Mandatory)][string]$OutDir,
    [ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [string]$Apk,
    [switch]$SkipMsi
)
$ErrorActionPreference = 'Stop'
$Arch = $Arch.ToLowerInvariant()
$machine = if ($Arch -eq 'x64') { 'Amd64' } else { 'I386' }
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
$OutDir = [IO.Path]::GetFullPath($OutDir)
$GstRoot = [IO.Path]::GetFullPath($GstRoot)
if ($VCRedistDir) {
    $VCRedistDir = (Resolve-Path -LiteralPath $VCRedistDir).Path
    if ((Split-Path -Leaf $VCRedistDir) -notmatch '^Microsoft\.VC\d+\.CRT$' -or
        (Split-Path -Leaf (Split-Path -Parent $VCRedistDir)) -ne $Arch) {
        throw "Expected $Arch\Microsoft.VC*.CRT from the Visual Studio Redistributable."
    }
}
if ($OutDir -eq $repo -or $OutDir.StartsWith("$repo\", [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Select an output directory outside the source checkout.'
}
if (!$Version) {
    $manifest = Get-Content -Raw -LiteralPath "$repo/desktop/apps/desktop-egui/Cargo.toml"
    if ($manifest -notmatch '(?m)^version\s*=\s*"(\d+\.\d+\.\d+)"') { throw 'Specify -Version X.Y.Z.' }
    $Version = $Matches[1]
}

# Read IMAGE_IMPORT_DESCRIPTOR.Name using the PE reader already in PowerShell.
# SDK files are inspected as data. This works for both architectures on x64.
function Get-ImportedDlls([string]$Path) {
    $pe = [Reflection.PortableExecutable.PEReader]::new([IO.File]::OpenRead($Path))
    try {
        if ($pe.PEHeaders.CoffHeader.Machine.ToString() -ne $machine) {
            throw "Expected $Arch binary at $Path"
        }
        $table = $pe.PEHeaders.PEHeader.ImportTableDirectory
        if (!$table.Size) { return }
        $imports = $pe.GetSectionData($table.RelativeVirtualAddress).GetReader()
        # 20-byte descriptors, 32-bit name RVA at byte 12, zero terminator.
        for ($offset = 12; $offset -lt $table.Size; $offset += 20) {
            $imports.Offset = $offset
            $address = $imports.ReadInt32()
            if (!$address) { break }
            $name = $pe.GetSectionData($address).GetReader()
            $name.ReadUTF8($name.IndexOf(0))
        }
    } finally { $pe.Dispose() }
}

$files = @{
    'bin\wbeam-desktop-egui.exe' = $Desktop
    'bin\wbeamd-server.exe' = $Server
    'bin\wbeamd-streamer.exe' = $Streamer
    'bin\waybeam-display.exe' = $Display
    'libexec\gstreamer-1.0\gst-plugin-scanner.exe' = "$GstRoot\libexec\gstreamer-1.0\gst-plugin-scanner.exe"
}
# The factory names chosen by wbeamd-streamer are loaded at runtime.
$plugins = @(
    'coreelements', 'app', 'd3d11', 'videoconvertscale', 'videorate', 'videoparsersbad',
    'mediafoundation', 'nvcodec', 'x264', 'openh264', 'x265', 'png', 'jpeg', 'multifile'
)
foreach ($plugin in $plugins) {
    $relative = "lib\gstreamer-1.0\gst$plugin.dll"
    $files[$relative] = Join-Path $GstRoot $relative
}
$pending = [Collections.Generic.Queue[string]]::new()
foreach ($source in $files.Values) { $pending.Enqueue([IO.Path]::GetFullPath($source)) }
while ($pending.Count) {
    foreach ($dll in Get-ImportedDlls $pending.Dequeue()) {
        if ($files.ContainsKey("bin\$dll")) { continue }
        $source = Join-Path $GstRoot "bin\$dll"
        # Include only release runtime DLLs imported by the payload. They
        # go through the same architecture and dependency checks as GStreamer.
        if ($VCRedistDir -and $dll -match '^(vcruntime|msvcp|concrt)140(_[a-z0-9_]+)?\.dll$') {
            $source = Join-Path $VCRedistDir $dll
            if (![IO.File]::Exists($source)) { throw "Missing $Arch redistributable DLL at $source" }
            $signature = Get-AuthenticodeSignature -LiteralPath $source
            if ($signature.Status -ne 'Valid' -or
                $signature.SignerCertificate.Subject -notmatch '(^|, )O=Microsoft Corporation(,|$)') {
                throw "Invalid Visual C++ redistributable signature on $source"
            }
        }
        if ([IO.File]::Exists($source)) {
            $files["bin\$dll"] = $source
            $pending.Enqueue($source)
        } elseif ($dll -match '^(gst|glib-|gobject-|gmodule-|gio-|orc-|x26[45]|openh264)') {
            throw "Missing GStreamer dependency $source"
        }
    }
}
if ($Apk) {
    if (!(Test-Path -LiteralPath $Apk -PathType Leaf)) { throw "APK not found at $Apk" }
    if (!$env:WBEAM_BUILD_REV -or !$env:WBEAM_ANDROID_SIGNER_SHA256) {
        throw 'Bundling an APK requires WBEAM_BUILD_REV and WBEAM_ANDROID_SIGNER_SHA256.'
    }
    $code = if ($env:WBEAM_VERSION_CODE) { $env:WBEAM_VERSION_CODE } else { 1 }
    $apkPath = (Resolve-Path -LiteralPath $Apk).Path
    $held = [IO.File]::Open($apkPath, 'Open', 'Read', 'Read')
    try {
        & "$PSScriptRoot\verify-apk.ps1" -Path $apkPath -Package com.wbeam -Revision $env:WBEAM_BUILD_REV `
            -SignerSha256 $env:WBEAM_ANDROID_SIGNER_SHA256 -VersionCode $code
        $verifiedApk = (Get-FileHash -LiteralPath $apkPath).Hash
    } finally {
        $held.Dispose()
    }
    $files['bin\wbeam-android.apk'] = $apkPath
}
$files['share\versions.txt'] = Join-Path $GstRoot 'share\versions.txt'

$name = "WayBeam-Windows-$Arch"
$stage = Join-Path $OutDir $name
# Refuse to clean an unrelated directory or follow a reparse point.
if (Test-Path -LiteralPath $stage) {
    $old = Get-Item -LiteralPath $stage -Force
    if ($old.Attributes.HasFlag([IO.FileAttributes]::ReparsePoint) -or
        $old.FullName -ne $stage -or !(Test-Path -LiteralPath "$stage\share\waybeam-package.txt")) {
        throw "Refusing to replace unrecognized package directory $stage"
    }
    Remove-Item -LiteralPath $stage -Recurse -Force
}
foreach ($entry in $files.GetEnumerator()) {
    $target = Join-Path $stage $entry.Key
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($target))
    Copy-Item -LiteralPath $entry.Value -Destination $target
}
if ($Apk -and (Get-FileHash -LiteralPath "$stage\bin\wbeam-android.apk").Hash -ne $verifiedApk) {
    throw 'The packaged Android app differs from the verified APK.'
}
# Preserve the upstream notices verbatim, including notices for transitive DLLs.
Copy-Item -LiteralPath "$GstRoot\share\licenses" -Destination "$stage\share" -Recurse
Set-Content -LiteralPath "$stage\share\waybeam-package.txt" -Value "WayBeam $Version ($Arch)"
Write-Output "Portable directory: $stage"

$zip = "$stage.zip"
if (Test-Path -LiteralPath $zip) { Remove-Item -LiteralPath $zip -Force }
[IO.Compression.ZipFile]::CreateFromDirectory($stage, $zip, 'Optimal', $true)
Write-Output "Portable ZIP: $zip"
if (!$SkipMsi) {
    wix build -arch $Arch -d "Stage=$stage" -d "Version=$Version" -pdbtype none -o "$stage.msi" "$PSScriptRoot\installer\WayBeam.wxs"
    if ($LASTEXITCODE) { throw "WiX build failed ($LASTEXITCODE)." }
    Write-Output "Installer: $stage.msi"
}
