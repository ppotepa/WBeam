#requires -Version 7
# Tries a finished Windows build with a stand-in for ADB: the panel's own test, and
# the packaged host with synthetic video. No device, driver or user profile is used.
# Run it in its own pwsh process, after build.ps1 and, for both profiles, build-android.ps1.
[CmdletBinding()]
param(
    # The -OutDir of build.ps1.
    [Parameter(Mandatory)][string]$OutDir,
    [Parameter(Mandatory)][string]$AndroidBuild,
    [Parameter(Mandatory)][string]$Revision,
    # The SDK of get-gstreamer.ps1, whose x64 decoder looks at the video.
    [Parameter(Mandatory)][string]$DecoderRoot,
    [ValidateSet('x64','x86')][string]$Arch = 'x64'
)
$ErrorActionPreference = 'Stop'
$out = (Resolve-Path -LiteralPath $OutDir).Path
$android = (Resolve-Path -LiteralPath $AndroidBuild).Path
$job = "$out\$Arch"
$run = "$job\simulated"
$env:TEMP = $env:TMP = "$job\tmp"
foreach ($folder in $env:TEMP, $run) { [void][IO.Directory]::CreateDirectory($folder) }

$adb = "$run\mock-adb.exe"
& rustc --edition 2021 -O -o $adb "$PSScriptRoot\mock-adb.rs"
if ($LASTEXITCODE) { throw 'Could not build the stand-in for ADB' }

$certificate = "$run\signer.der"
& keytool.exe -exportcert -alias androiddebugkey -keystore "$android\android-home\debug.keystore" -storepass android -file $certificate 2>$null
if ($LASTEXITCODE) { throw 'Could not read the certificate of the app' }
$signer = (Get-FileHash -LiteralPath $certificate -Algorithm SHA256).Hash.ToLowerInvariant()
if ($Arch -eq 'x64') {
    & "$PSScriptRoot\check-apk.ps1" -AndroidBuild $android -Revision $Revision -SignerSha256 $signer
}

$deps = if ($Arch -eq 'x64') { "$job\cargo\release\deps" } else { "$job\cargo\i686-pc-windows-msvc\release\deps" }
$tests = Get-ChildItem -LiteralPath $deps -Filter 'wbeam_desktop_egui-*.exe' | Sort-Object LastWriteTime | Select-Object -Last 1
if (!$tests) { throw "The panel's test program is missing in $deps" }
foreach ($profile in 'standard', 'winegui') {
    $user = "$run\user-$profile-$([Guid]::NewGuid().ToString('N').Substring(0,8))"
    [void][IO.Directory]::CreateDirectory($user)
    $panel = @{
        WBEAM_PROFILE = $profile
        WBEAM_ADB_BIN = $adb
        WAYBEAM_TEST_LOG = "$user\commands.txt"
        WBEAM_ANDROID_APK = "$android\wbeam-android.apk"
        WBEAM_ANDROID_SIGNER_SHA256 = $signer
        WBEAM_BUILD_REV = $Revision
        LOCALAPPDATA = $user
        APPDATA = $user
    }
    # Without a pipe after it: that would go on before the program ends.
    $test = Start-Process -FilePath $tests.FullName -ArgumentList 'android_with_mock_adb', '--ignored' -Environment $panel `
        -NoNewWindow -Wait -PassThru -RedirectStandardOutput "$user\test.log" -RedirectStandardError "$user\error.log"
    Get-Content -LiteralPath "$user\test.log", "$user\error.log"
    if ($test.ExitCode -or !(Select-String -LiteralPath "$user\test.log" -Pattern '1 passed' -Quiet)) {
        throw "The panel's ADB test failed for $profile"
    }
}

$env:WBEAM_DECODER_BIN = "$DecoderRoot\bin"
$server = "$out\packages\WayBeam-Windows-$Arch\bin\wbeamd-server.exe"
$options = @('--server', $server, '--mock-adb', $adb, '--dual', '--cycles', '1', '--failure-dir', "$run\failures")
# The Preview has fixed ports, so only one of two checks at a time can use it.
if ($Arch -eq 'x64') { $options += '--preview', '--restart' }
& python -B "$PSScriptRoot\check-host.py" @options
if ($LASTEXITCODE) { throw "The packaged host failed for $Arch" }
Write-Output "Simulated devices passed for $Arch"
