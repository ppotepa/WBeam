#requires -Version 7
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutDir,
    [ValidateSet('x64','x86')][string]$Arch = 'x64',
    [switch]$Probe
)
$ErrorActionPreference = 'Stop'
$out = (Resolve-Path -LiteralPath $OutDir).Path
$repo = (Resolve-Path "$PSScriptRoot/../..").Path
if (($out + '\').StartsWith($repo + '\', [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Select an output directory outside the checkout.'
}
$name = "WayBeam-Windows-$Arch"
$stage = Join-Path $out $name
$check = Join-Path $out "check-$Arch-$([Guid]::NewGuid().ToString('N').Substring(0,8))"
[void][IO.Directory]::CreateDirectory($check)
[IO.Compression.ZipFile]::ExtractToDirectory("$stage.zip", "$check\portable")
function Get-PayloadHashes([string]$Directory) {
    Get-ChildItem -LiteralPath $Directory -File -Recurse | ForEach-Object {
        (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash
    } | Sort-Object
}
$reference = @(Get-PayloadHashes $stage)
if (!$reference.Count) { throw 'Empty staging directory' }
$zip = "$check\portable\$name"
foreach ($item in Get-ChildItem -LiteralPath $stage -File -Recurse) {
    $relative = [IO.Path]::GetRelativePath($stage, $item.FullName)
    $portable = Join-Path $zip $relative
    if ((Get-FileHash -LiteralPath $portable).Hash -ne (Get-FileHash -LiteralPath $item.FullName).Hash) {
        throw "Portable file differs: $relative"
    }
}
wix msi decompile -sui -x "$check\msi" -o "$check\installer.wxs" "$stage.msi"
if ($LASTEXITCODE) {throw 'MSI inspection failed'}
foreach ($payload in @($zip, "$check\msi\File")) {
    $hashes = @(Get-PayloadHashes $payload)
    if ($hashes.Count -ne $reference.Count -or (Compare-Object $reference $hashes)) {
        throw "Payload differs from staging: $payload"
    }
}
Write-Output "ZIP and MSI verified for $Arch ($($reference.Count) files each)"
if ($Probe) {
    $env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
    $env:GST_REGISTRY = "$check\registry.bin"
    foreach ($key in @('GST_PLUGIN_PATH','GST_PLUGIN_SYSTEM_PATH','GST_PLUGIN_PATH_1_0',
                        'GST_PLUGIN_SYSTEM_PATH_1_0','GST_PLUGIN_SCANNER','GST_PLUGIN_SCANNER_1_0')) {
        [Environment]::SetEnvironmentVariable($key,$null,'Process')
    }
    & "$zip\bin\wbeamd-streamer.exe" --probe-windows --encoder h264
    if ($LASTEXITCODE) { throw 'Clean environment streamer probe failed' }
}
Get-FileHash -LiteralPath "$stage.zip","$stage.msi" | ForEach-Object {
    "$($_.Hash.ToLowerInvariant())  $([IO.Path]::GetFileName($_.Path))"
} | Set-Content -LiteralPath "$stage.sha256" -Encoding ascii
