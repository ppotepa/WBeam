# Run the wrapper from a staged source tree. No Gradle output goes to the checkout.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutDir,
    [string]$CacheDir = $OutDir,
    [ValidateSet('standard','winegui')][string]$Profile = 'standard',
    [string]$Revision = $env:WBEAM_BUILD_REV
)
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$out = [IO.Path]::GetFullPath($OutDir)
$cache = [IO.Path]::GetFullPath($CacheDir)
if (($out + '\').StartsWith($root + '\', [StringComparison]::OrdinalIgnoreCase) -or
    ($cache + '\').StartsWith($root + '\', [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Choose a build directory outside the checkout.'
}
if (!$Revision) {
    $rev = git -C $root rev-parse --short=5 HEAD
    if ($LASTEXITCODE) {throw 'Pass -Revision or run from a Git checkout.'}
    $Revision = "0.2.0.$rev"
}
$env:WBEAM_BUILD_REV = $Revision
if (!(Test-Path -LiteralPath "$env:JAVA_HOME\bin\java.exe")) {
    $env:JAVA_HOME = Split-Path -Parent (Split-Path -Parent (Get-Command javac.exe).Source)
}
$env:GRADLE_USER_HOME = "$cache\gradle-home"
$env:ANDROID_USER_HOME = "$cache\android-home"
$env:TEMP = $env:TMP = "$out\tmp"
$src = "$out\stage-$([Guid]::NewGuid().ToString('N').Substring(0,8))"
foreach ($path in @($env:GRADLE_USER_HOME, $env:ANDROID_USER_HOME, $env:TEMP, "$src\config")) {
    [void][IO.Directory]::CreateDirectory($path)
}
Copy-Item -LiteralPath "$root\config\branding.json" -Destination "$src\config"
$files = git -C $root ls-files --cached --others --exclude-standard -- android
if ($LASTEXITCODE -or !$files) { throw 'Could not list Android sources' }
foreach ($relative in $files) {
    [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName("$src\$relative"))
    [IO.File]::Copy("$root\$relative","$src\$relative")
}
Push-Location "$src\android"
try {
    & .\gradlew.bat --no-daemon --max-workers=2 --project-cache-dir "$out\cache" "-PWBEAM_PROFILE=$Profile" :app:testDebugUnitTest :app:assembleDebug
    if ($LASTEXITCODE) { throw 'Android build failed.' }
    $name = if ($Profile -eq 'winegui') { 'wbeam-winegui.apk' } else { 'wbeam-android.apk' }
    Copy-Item -LiteralPath .\app\build\outputs\apk\debug\app-debug.apk -Destination "$out\$name" -Force
    Write-Output "Debug APK $out\$name ($Revision)"
} finally {
    Pop-Location
}
