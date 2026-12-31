#requires -Version 7
# Run in its own pwsh process to isolate the MSVC and GStreamer environment.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutDir,
    [ValidateSet('x64','x86')][string]$Arch = 'x64',
    [string]$GstRoot,
    [string]$VCRedistDir,
    [string]$HostTargetDir,
    [string]$DesktopTargetDir,
    [string]$WdkRoot,
    [string]$Apk,
    [string]$Revision = $env:WBEAM_BUILD_REV,
    [switch]$SkipMsi
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$out = [IO.Path]::GetFullPath($OutDir)
if (($out + '\').StartsWith($root + '\', [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Select an output directory outside the checkout.'
}
$cpu = if ($Arch -eq 'x64') {'x86_64'} else {'i686'}
$target = "$cpu-pc-windows-msvc"
$job = Join-Path $out $Arch
$env:TEMP = $env:TMP = "$job\tmp"
if (!$HostTargetDir) { $HostTargetDir = "$job\cargo" }
if (!$DesktopTargetDir) { $DesktopTargetDir = $HostTargetDir }
foreach ($folder in @($env:TEMP, $HostTargetDir, $DesktopTargetDir)) {
    if (([IO.Path]::GetFullPath($folder) + '\').StartsWith($root + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Select target directories outside the checkout.'
    }
    [void][IO.Directory]::CreateDirectory($folder)
}
if (!$Revision) {
    $rev = git -C $root rev-parse --short=5 HEAD
    if ($LASTEXITCODE) {throw 'Pass -Revision or run from a Git checkout.'}
    $Revision = "0.2.0.$rev"
}
$env:WBEAM_BUILD_REV = $Revision
if (!$GstRoot) {
    & "$PSScriptRoot\get-gstreamer.ps1" -OutDir "$out\sdk" -Arch $Arch
    $GstRoot = if ($Arch -eq 'x64') {"$out\sdk\gst\msvc_x86_64"} else {"$out\sdk\gst\msvc_x86"}
}
$GstRoot = (Resolve-Path -LiteralPath $GstRoot).Path
$env:PATH = "$GstRoot\bin;$env:PATH"
$env:PKG_CONFIG = "$GstRoot\bin\pkg-config.exe"
$env:PKG_CONFIG_PATH = "$GstRoot\lib\pkgconfig"
$env:PKG_CONFIG_ALLOW_CROSS = '1'
$env:GST_REGISTRY = "$job\gst-registry.bin"
$env:GST_PLUGIN_SYSTEM_PATH_1_0 = "$GstRoot\lib\gstreamer-1.0"
& $env:PKG_CONFIG --modversion gstreamer-1.0
if ($LASTEXITCODE) {throw "GStreamer not found under $GstRoot"}

function Invoke-WayBeamCargo {
    # Compiling gives way to everything else: some tests, of this build and of
    # one beside it, watch the clock. Programs that this one starts inherit it.
    $compiles = $args[0] -eq 'build' -or $args -contains '--no-run'
    [Diagnostics.Process]::GetCurrentProcess().PriorityClass = if ($compiles) {'BelowNormal'} else {'Normal'}
    if (Get-Command rtk -ErrorAction SilentlyContinue) { & rtk cargo @args }
    else { & cargo @args }
    if ($LASTEXITCODE) {throw "Cargo failed ($args)"}
}
$desktop = @('--manifest-path', "$root\desktop\apps\desktop-egui\Cargo.toml")
$hostArgs = @('--manifest-path', "$root\host\rust\Cargo.toml", '-p', 'wbeamd-api',
    '-p', 'wbeamd-core', '-p', 'wbeamd-server', '-p', 'wbeamd-streamer', '-p', 'wbeamd-usb')
$flags = @('--locked','--release','--target',$target)
$env:CARGO_TARGET_DIR = [IO.Path]::GetFullPath($DesktopTargetDir)
$desktopFlags = $flags
$desktopRelease = "$env:CARGO_TARGET_DIR\$target\release"
if ($Arch -eq 'x64' -and (rustc -vV) -contains "host: $target") {
    $desktopFlags = @('--locked','--release')
    $desktopRelease = "$env:CARGO_TARGET_DIR\release"
}
if ($Arch -eq 'x86') {
    $override = & "$PSScriptRoot\prepare-wgpu-x86.ps1" -OutDir "$job\wgpu" -Manifest $desktop[1]
    $desktopFlags += @('--config', $override)
}
Invoke-WayBeamCargo test '--no-run' @desktopFlags @desktop
Invoke-WayBeamCargo test @desktopFlags @desktop
Invoke-WayBeamCargo build @desktopFlags @desktop
$env:CARGO_TARGET_DIR = [IO.Path]::GetFullPath($HostTargetDir)
Invoke-WayBeamCargo test @flags --manifest-path "$root\shared\protocol\rust\Cargo.toml" -p wbtp-core
Invoke-WayBeamCargo test '--no-run' @flags @hostArgs
Invoke-WayBeamCargo test @flags @hostArgs '--' '--test-threads=1'
Invoke-WayBeamCargo build @flags @hostArgs
$release = "$env:CARGO_TARGET_DIR\$target\release"
$display = "$job\display"
& "$root\host\windows\display\build.ps1" -Arch $Arch -OutDir $display -WdkRoot $WdkRoot
$package = @{
    Arch = $Arch
    Desktop = "$desktopRelease\wbeam-desktop-egui.exe"
    Server = "$release\wbeamd-server.exe"
    Streamer = "$release\wbeamd-streamer.exe"
    Display = "$display\waybeam-display.exe"
    GstRoot = $GstRoot
    VCRedistDir = $VCRedistDir
    OutDir = "$out\packages"
    Apk = $Apk
    SkipMsi = $SkipMsi
}
& "$PSScriptRoot\package.ps1" @package
if (!$SkipMsi) {
    & "$PSScriptRoot\check-package.ps1" -OutDir "$out\packages" -Arch $Arch
}
