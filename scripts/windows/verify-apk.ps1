# The caller keeps a read-only handle on the APK until ADB has consumed it.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Path,
    [Parameter(Mandatory)][ValidateSet('com.wbeam','com.wbeam.winegui')][string]$Package,
    [Parameter(Mandatory)][ValidateNotNullOrEmpty()][string]$Revision,
    [Parameter(Mandatory)][ValidatePattern('^[0-9A-Fa-f]{64}$')][string]$SignerSha256,
    [ValidateRange(1,2147483647)][int]$VersionCode = 1,
    [string]$BuildTools = "$env:ANDROID_HOME\build-tools\35.0.0"
)
$ErrorActionPreference = 'Stop'
$metadata = & "$BuildTools\aapt2.exe" dump badging $path
if ($LASTEXITCODE -or $metadata[0] -cnotmatch "^package: name='([^']+)' versionCode='([0-9]+)' versionName='([^']+)'") {
    throw 'Cannot read APK package and version.'
}
if ($Matches[1] -cne $package -or $Matches[2] -ne "$VersionCode" -or $Matches[3] -cne $Revision) {
    throw "Expected $package version $Revision ($VersionCode). Found $($metadata[0])"
}
$certs = & java.exe -jar "$BuildTools\lib\apksigner.jar" verify --print-certs $path
if ($LASTEXITCODE) { throw 'APK signature verification failed.' }
$signers = @($certs -cmatch '^Signer #[0-9]+ certificate SHA-256 digest: ')
if ($signers.Count -ne 1 -or $signers[0] -ne "Signer #1 certificate SHA-256 digest: $SignerSha256") {
    throw 'Unexpected APK signing certificate.'
}
Write-Output "Verified $package $Revision ($VersionCode)"
