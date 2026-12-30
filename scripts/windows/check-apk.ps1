#requires -Version 7
# Offline integration test using both real APKs signed by the same development key.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$AndroidBuild,
    [Parameter(Mandatory)][string]$Revision,
    [Parameter(Mandatory)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string]$SignerSha256,
    [ValidateRange(1,2147483647)][int]$VersionCode = 1
)
$ErrorActionPreference = 'Stop'
$preview = "$AndroidBuild\wbeam-winegui.apk"
$standard = "$AndroidBuild\wbeam-android.apk"
$expected = @{ Revision = $Revision; SignerSha256 = $SignerSha256; VersionCode = $VersionCode }
& "$PSScriptRoot\verify-apk.ps1" -Path $standard -Package com.wbeam @expected
& "$PSScriptRoot\install-preview.ps1" -Apk $preview @expected
$otherPin = if ($SignerSha256 -eq ('0' * 64)) { '1' * 64 } else { '0' * 64 }
$cases = @(
    @{ Apk = $standard }
    @{ Revision = "$Revision-mismatch" }
    @{ VersionCode = $(if ($VersionCode -eq 1) { 2 } else { 1 }) }
    @{ SignerSha256 = $otherPin }
)
foreach ($case in $cases) {
    $invalid = $expected.Clone()
    $invalid.Apk = $preview
    foreach ($key in $case.Keys) { $invalid[$key] = $case[$key] }
    $reason = if ($case.ContainsKey('SignerSha256')) {
        'Unexpected APK signing certificate.'
    } else { 'Expected com.wbeam.winegui version ' }
    try {
        & "$PSScriptRoot\install-preview.ps1" @invalid
        throw "Verifier accepted an incorrect $($case.Keys)."
    } catch {
        if (!$_.Exception.Message.StartsWith($reason)) { throw }
        Write-Output "Rejected incorrect $($case.Keys)"
    }
}
