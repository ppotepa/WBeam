#requires -Version 7
<#
.SYNOPSIS
The whole pipeline on this computer, without GitHub Actions.

.DESCRIPTION
Builds and tests the commit HEAD for Linux, Android and Windows, tries the packages
and, with -Push, pushes the branch when everything passed. The Linux part runs
scripts/ci/local.sh with podman in a WSL distribution of its own, which the first run
sets up below the build directory. See docs/RELEASING.md.

.EXAMPLE
pwsh scripts/local-ci.ps1 -BuildRoot X:\Build\WBeam\local-ci
The first run. The directory is kept in this checkout's git config for the next ones.

.EXAMPLE
pwsh scripts/local-ci.ps1 -Push

.EXAMPLE
pwsh scripts/local-ci.ps1 -Tag v0.2.0-beta.1 -Push -Draft
Also pushes the tag and makes the draft release. Needs the key of the app, see docs/RELEASING.md.
#>
[CmdletBinding()]
param(
    [string]$BuildRoot,
    [ValidatePattern('^v\d+\.\d+\.\d+(-(alpha|beta|rc)\.\d+)?$')][string]$Tag,
    [ValidateSet('all','linux','windows')][string]$Only = 'all',
    [switch]$Push,
    [switch]$Draft
)
$ErrorActionPreference = 'Stop'
$env:WSL_UTF8 = '1'
$distro = 'wbeam-ci'
$rust = '1.99.0' # The same as in scripts/ci/local.sh.
$repo = (Resolve-Path "$PSScriptRoot/..").Path
$began = Get-Date
if ($Push -and $Only -ne 'all') { throw '-Push needs the whole pipeline, without -Only' }
if ($Draft) {
    if (!$Tag -or !$Push) { throw '-Draft needs -Tag and -Push' }
    if (!$env:WBEAM_ANDROID_KEYSTORE_PATH) { throw 'A release needs the key of the app: set the four WBEAM_ANDROID_... variables of docs/RELEASING.md' }
}

function Invoke-Native([string]$What, [scriptblock]$Command) {
    & $Command
    if ($LASTEXITCODE) { throw "$What failed ($LASTEXITCODE)" }
}
function Invoke-Git { git -c "safe.directory=$($repo -replace '\\','/')" -C $repo @args }

if (!$BuildRoot) { $BuildRoot = $env:WBEAM_CI_ROOT }
if (!$BuildRoot) { $BuildRoot = Invoke-Git config --local waybeam.ciRoot }
if (!$BuildRoot) { throw 'Name a directory for the builds once, with some 60 GB free: -BuildRoot D:\Build\WBeam\local-ci' }
$root = [IO.Path]::GetFullPath($BuildRoot)
if (($root + '\').StartsWith($repo + '\', [StringComparison]::OrdinalIgnoreCase)) { throw 'Choose a build directory outside the checkout' }
if ($root.StartsWith('\\')) { throw 'Choose a build directory on a local drive' }
foreach ($folder in 'download', 'tmp', 'logs') { [void][IO.Directory]::CreateDirectory("$root\$folder") }
Invoke-Native 'git config' { Invoke-Git config --local waybeam.ciRoot ($root -replace '\\','/') }
$env:TEMP = $env:TMP = "$root\tmp"
try { $lock = [IO.File]::Open("$root\lock", 'OpenOrCreate', 'ReadWrite', 'None') }
catch { throw "Another run is going on in $root" }

$commit = Invoke-Git rev-parse HEAD
$branch = Invoke-Git branch --show-current
$changes = Invoke-Git status --porcelain
if ($changes) {
    if ($Push) { throw "Commit these changes first, or leave out -Push:`n$($changes -join "`n")" }
    Write-Warning 'Changes without a commit are not part of this run.'
}
if ($Push -and !$branch) { throw '-Push needs a branch' }
$version = (Select-String -LiteralPath "$repo\config\wbeam.conf" -Pattern '^WBEAM_VERSION_BASE=(.+)$').Matches[0].Groups[1].Value
$revision = "$version.$($commit.Substring(0,5))"
$out = "$root\out\$($Tag ? $Tag : $revision)"
[void][IO.Directory]::CreateDirectory($out)
Write-Output "Commit $commit ($branch), output in $out"

function ConvertTo-WslPath([string]$Path) { '/mnt/' + $Path.Substring(0,1).ToLowerInvariant() + ($Path.Substring(2) -replace '\\','/') }

function Initialize-Distribution {
    if ((wsl.exe -l -q) -contains $distro) { return }
    Write-Output "Setting up the WSL distribution $distro in $root\wsl"
    $file = 'ubuntu-noble-wsl-amd64-wsl.rootfs.tar.gz'
    $from = 'https://cloud-images.ubuntu.com/wsl/releases/24.04/current'
    Invoke-Native 'Download' { curl.exe --proto '=https' -fsSL "$from/SHA256SUMS" -o "$root\download\SHA256SUMS" }
    $line = Select-String -LiteralPath "$root\download\SHA256SUMS" -Pattern "^([0-9a-f]{64})\s+$([regex]::Escape($file))$"
    if (!$line) { throw "No checksum for $file" }
    $image = "$root\download\$file"
    $hash = $line.Matches[0].Groups[1].Value
    if (!(Test-Path -LiteralPath $image) -or (Get-FileHash -LiteralPath $image).Hash -ne $hash) {
        Invoke-Native 'Download' { curl.exe --proto '=https' -fsSL --retry 3 "$from/$file" -o $image }
        if ((Get-FileHash -LiteralPath $image).Hash -ne $hash) { throw "Unexpected checksum for $image" }
    }
    Invoke-Native 'wsl --import' { wsl.exe --import $distro "$root\wsl" $image --version 2 }
    $setup = ConvertTo-WslPath "$repo\scripts\ci\local\setup-wsl.sh"
    # A checkout on Windows can have CRLF.
    Invoke-Native 'Setup' { wsl.exe -d $distro -u root -- bash -c "tr -d '\r' < '$setup' | bash" }
    Invoke-Native 'wsl --terminate' { wsl.exe --terminate $distro | Out-Null }
}

# Runs programs side by side, each with a log, and shows how they end.
function Start-Program([string]$Name, [string]$Program, [string[]]$Arguments, [switch]$Show) {
    $log = "$root\logs\$Name.log"
    # Start-Process joins the arguments with spaces.
    $quoted = $Arguments | ForEach-Object { if ($_ -match '[\s"]') { '"' + ($_ -replace '"','\"') + '"' } else { $_ } }
    $process = Start-Process -FilePath $Program -ArgumentList $quoted -PassThru -NoNewWindow `
        -RedirectStandardOutput $log -RedirectStandardError "$log.err"
    [void]$process.Handle # Without it the exit code is lost.
    [pscustomobject]@{ Name = $Name; Process = $process; Log = $log; Show = $Show; Lines = 0; Began = Get-Date }
}
function Wait-Jobs([object[]]$Jobs) {
    if (!$Jobs) { return }
    $failed = @()
    $waiting = [Collections.Generic.List[object]]::new([object[]]$Jobs)
    while ($waiting.Count) {
        Start-Sleep -Milliseconds 500
        foreach ($job in @($waiting)) {
            $ended = $job.Process.HasExited
            if ($job.Show) {
                $lines = @(Get-Content -LiteralPath $job.Log)
                $lines | Select-Object -Skip $job.Lines | ForEach-Object { Write-Host $_ }
                $job.Lines = $lines.Count
            }
            if (!$ended) { continue }
            $job.Process.WaitForExit()
            [void]$waiting.Remove($job)
            $seconds = [int]((Get-Date) - $job.Began).TotalSeconds
            if ($job.Process.ExitCode) {
                $failed += $job.Name
                Write-Host "[ci] FAIL  $($job.Name) ($seconds s), see $($job.Log)"
                Get-Content -LiteralPath $job.Log -Tail ($job.Show ? 0 : 30) | Write-Host
                Get-Content -LiteralPath "$($job.Log).err" -Tail 40 | Write-Host
            } else { Write-Host "[ci] ok    $($job.Name) ($seconds s)" }
        }
    }
    if ($failed) { throw "Failed: $($failed -join ', ')" }
}
function Start-Script([string]$Name, [string]$File, [string[]]$Arguments) {
    Start-Program $Name 'pwsh.exe' (@('-NoProfile', '-NonInteractive', '-File', $File) + $Arguments)
}

# Both parts take the commit from a bundle, so that the checkout can be edited meanwhile.
$bundle = "$root\source.bundle"
Invoke-Native 'git bundle' { Invoke-Git bundle create -q $bundle HEAD }
$linux = $Only -ne 'windows'
$windows = $Only -ne 'linux'
# Tests that wait for something fail on a computer without a free moment, so a
# few threads stay free: Linux gets half of the others, each Windows build a quarter.
$threads = [math]::Max(4, [Environment]::ProcessorCount - 4)
$threads -= $threads % 4
$jobs = @()
# A mistake on the way must not leave the others running.
trap {
    foreach ($job in $jobs) { if (!$job.Process.HasExited) { $job.Process.Kill($true) } }
    if ($linux) { wsl.exe --terminate $distro | Out-Null }
    $lock.Dispose()
    break
}

if ($linux) {
    Initialize-Distribution
    $source = '/root/waybeam-ci/source'
    $script = "$root\linux.sh"
    $fetch = "set -eu`nmkdir -p /root/waybeam-ci`nrm -rf /root/waybeam-ci/source`n" +
        "git clone -q '$(ConvertTo-WslPath $bundle)' $source`ngit -C $source checkout -q --detach $commit`n" +
        "export WBEAM_CI_DIR=/root/waybeam-ci WBEAM_CI_OUT=/root/waybeam-ci/out WBEAM_CI_THREADS=$($windows ? $threads / 2 : $threads)`n" +
        "exec bash $source/scripts/ci/local.sh $($Tag ? "--tag $Tag " : '')`"`$@`"`n"
    [IO.File]::WriteAllText($script, $fetch)
    # Passwords go through the environment and not through a command line.
    $env:WSLENV = (@($env:WSLENV) + 'WBEAM_ANDROID_KEYSTORE_PATH/p', 'WBEAM_ANDROID_STORE_PASSWORD', 'WBEAM_ANDROID_KEY_ALIAS',
        'WBEAM_ANDROID_KEY_PASSWORD' | Where-Object { $_ }) -join ':'
    $enter = @('-d', $distro, '-u', 'root', '--', 'bash', (ConvertTo-WslPath $script))
    $jobs += Start-Program 'linux' 'wsl.exe' ($enter + 'checks', 'app', 'package', 'install', 'repository') -Show
}
if ($windows) {
    # A compiler of its own, so that neither the version nor the x86 target depends on the user's.
    $env:RUSTUP_HOME = "$root\rustup"
    $env:RUSTUP_TOOLCHAIN = $rust
    $env:CARGO_BUILD_JOBS = "$($threads / 4)"
    Invoke-Native 'rustup' { rustup toolchain install $rust --profile minimal --target i686-pc-windows-msvc --no-self-update 2>&1 | Out-File "$root\logs\rustup.log" }
    $win = "$root\windows"
    $code = "$win\source"
    if (Test-Path -LiteralPath $code) { Remove-Item -LiteralPath $code -Recurse -Force }
    Invoke-Native 'git clone' { git clone -q $bundle $code 2>&1 | Out-File "$root\logs\clone.log" }
    Invoke-Native 'git checkout' { git -C $code checkout -q --detach $commit }
    foreach ($arch in 'x64', 'x86') {
        $cpu = $arch -eq 'x64' ? 'x86_64' : 'x86'
        if (!(Test-Path -LiteralPath "$root\sdk\$cpu.ready")) {
            Write-Output "Preparing GStreamer for $arch"
            & "$code\scripts\windows\get-gstreamer.ps1" -OutDir "$root\sdk" -Arch $arch | Out-File "$root\logs\sdk-$arch.log"
            [void](New-Item -ItemType File "$root\sdk\$cpu.ready")
        }
    }
    $vs = & (Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Microsoft Visual Studio\Installer\vswhere.exe') -latest -products '*' -property installationPath
    foreach ($arch in 'x64', 'x86') {
        $cpu = $arch -eq 'x64' ? 'x86_64' : 'x86'
        $arguments = @('-Arch', $arch, '-OutDir', $win, '-GstRoot', "$root\sdk\gst\msvc_$cpu", '-Revision', $revision)
        # Without these a new Windows cannot start the programs.
        $runtime = Get-ChildItem -Path "$vs\VC\Redist\MSVC\*\$arch\Microsoft.VC*.CRT" -Directory -ErrorAction SilentlyContinue | Sort-Object FullName | Select-Object -Last 1
        if ($runtime) { $arguments += '-VCRedistDir', $runtime.FullName }
        $jobs += Start-Script "windows-$arch" "$code\scripts\windows\build.ps1" $arguments
    }
    $android = "$win\android"
    Get-ChildItem -Path $android -Directory -Filter 'stage-*' -ErrorAction SilentlyContinue | Remove-Item -Recurse -Force
    $both = "$root\android.ps1"
    Set-Content -LiteralPath $both -Value @"
`$ErrorActionPreference = 'Stop'
foreach (`$profile in 'standard', 'winegui') {
    & '$code\scripts\windows\build-android.ps1' -OutDir '$android' -Revision '$revision' -Profile `$profile
}
python -B '$code\scripts\windows\test_android_metrics.py'
if (`$LASTEXITCODE) { throw 'The tests of the measuring tools failed' }
"@
}
Wait-Jobs $jobs

# What needs the computer to answer in time comes after what compiles.
$jobs = @()
if ($linux) { $jobs += Start-Program 'linux-trials' 'wsl.exe' ($enter + 'trials', 'draft') -Show }
if ($windows) { $jobs += Start-Script 'windows-android' $both }
Wait-Jobs $jobs
$jobs = @()
if ($windows) {
    foreach ($arch in 'x64', 'x86') {
        $jobs += Start-Script "windows-simulated-$arch" "$code\scripts\windows\check-simulated.ps1" @('-Arch', $arch, '-OutDir', $win,
            '-AndroidBuild', $android, '-Revision', $revision, '-DecoderRoot', "$root\sdk\gst\msvc_x86_64")
    }
}
Wait-Jobs $jobs

if ($linux) {
    $target = ConvertTo-WslPath $out
    Invoke-Native 'Copy' { wsl.exe -d $distro -u root -- bash -c "cd /root/waybeam-ci/out && cp -r . '$target/'" }
}
if ($windows) {
    [void][IO.Directory]::CreateDirectory("$out\windows")
    Copy-Item -Path "$win\packages\WayBeam-Windows-*" -Include '*.zip', '*.msi', '*.sha256' -Destination "$out\windows" -Force
    Copy-Item -LiteralPath "$android\wbeam-winegui.apk" -Destination "$out\windows" -Force
}
[void][IO.Directory]::CreateDirectory("$out\logs")
Copy-Item -Path "$root\logs\*" -Destination "$out\logs" -Force
$minutes = [math]::Round(((Get-Date) - $began).TotalMinutes, 1)
[ordered]@{ commit = $commit; branch = $branch; tag = $Tag; parts = $Only; rust = $rust; minutes = $minutes; passed = (Get-Date -AsUTC -Format s) + 'Z' } |
    ConvertTo-Json | Set-Content -LiteralPath "$out\passed.json"
Write-Output "Everything passed in $minutes min: $out"

if ($Push) {
    if ((Invoke-Git rev-parse HEAD) -ne $commit) { throw 'There is a new commit since the start, so nothing was pushed' }
    Invoke-Native 'git push' { Invoke-Git push origin "${commit}:refs/heads/$branch" }
}
if ($Draft) {
    $name = $Tag.Substring(1)
    # A second run of a tag replaces its draft. What was published stays.
    $isDraft = gh release view $Tag --repo ppotepa/WBeam --json isDraft --jq .isDraft 2>$null
    if ($isDraft -eq 'false') { throw "$Tag is already published. Make a new tag." }
    if ($isDraft -eq 'true') { Invoke-Native 'gh release delete' { gh release delete $Tag --repo ppotepa/WBeam --yes } }
    Invoke-Native 'git push' { Invoke-Git push origin "${commit}:refs/tags/$Tag" }
    $release = @($Tag, '--repo', 'ppotepa/WBeam', '--draft', '--verify-tag', '--title', "WayBeam $name", '--notes-file', "$out\notes.md")
    if ($Tag.Contains('-')) { $release += '--prerelease' }
    Invoke-Native 'gh release create' { gh release create @release (Get-ChildItem -LiteralPath "$out\dist" -File).FullName }
}
$lock.Dispose()
