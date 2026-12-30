#requires -Version 7
# Verification is offline. Only -Install contacts the named device.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Apk,
    [Parameter(Mandatory)][ValidateNotNullOrEmpty()][string]$Revision,
    [Parameter(Mandatory)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string]$SignerSha256,
    [ValidateRange(1,2147483647)][int]$VersionCode = 1,
    [string]$BuildTools = "$env:ANDROID_HOME\build-tools\35.0.0",
    [string]$Serial,
    [switch]$Install
)
$ErrorActionPreference = 'Stop'
$package = 'com.wbeam.winegui'
$path = (Resolve-Path -LiteralPath $Apk).Path
# Keep the verified file open for reading throughout the install.
$held = [IO.File]::Open($path, 'Open', 'Read', 'Read')
try {
    $expected = @{
        Path = $path
        Package = $package
        Revision = $Revision
        SignerSha256 = $SignerSha256
        VersionCode = $VersionCode
        BuildTools = $BuildTools
    }
    & "$PSScriptRoot\verify-apk.ps1" @expected
    Write-Output "APK SHA-256 $((Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash)"
    if ($Install) {
        if ([string]::IsNullOrWhiteSpace($Serial)) { throw 'Specify a single target with -Serial.' }
        $state = & adb.exe -s $Serial get-state
        if ($LASTEXITCODE -or $state -ne 'device') { throw 'Device unavailable.' }
        # Android enforces signer continuity and rejects downgrades. Never uninstall or clear data.
        $result = & adb.exe -s $Serial install -r $path
        if ($LASTEXITCODE -or $result -notcontains 'Success') { throw "Preview install failed. $result" }
        $installed = & adb.exe -s $Serial shell dumpsys package $package
        if ($LASTEXITCODE -or !($installed -cmatch "^\s*versionCode=$VersionCode\b") -or
                !($installed -cmatch "^\s*versionName=$([regex]::Escape($Revision))\s*$")) {
            throw 'Cannot confirm installed preview version.'
        }
        Write-Output "Installed $package $Revision on $Serial"
    }
} finally {
    $held.Dispose()
}
