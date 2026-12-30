#requires -Version 7
# Dry run by default. Only execute on a disposable, clean Windows test image.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][string]$Baseline,
    [Parameter(Mandatory)][string]$Candidate,
    [Parameter(Mandatory)][ValidateSet('x64','x86')][string]$Arch,
    [string]$LogDir,
    [switch]$LaunchPanel,
    [switch]$ProbeStreamer,
    [switch]$Execute
)
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or ![Environment]::Is64BitProcess) { throw 'Use 64-bit PowerShell 7 on Windows.' }
$installer = New-Object -ComObject WindowsInstaller.Installer
$upgradeCode = '{F4857540-94C7-4827-8AED-C86945EFE5F2}'
$name = "WayBeam-Windows-$Arch"
$platform = if ($Arch -eq 'x64') { 'x64' } else { 'Intel' }
$programs = if ($Arch -eq 'x64') { 'ProgramFiles' } else { 'ProgramFilesX86' }
$target = Join-Path ([Environment]::GetFolderPath($programs)) 'WayBeam'
$shortcut = Join-Path ([Environment]::GetFolderPath('CommonPrograms')) 'WayBeam.lnk'

function Read-WayBeamRelease([string]$Directory) {
    $folder = (Resolve-Path -LiteralPath $Directory).Path
    $msi = "$folder\$name.msi"
    $zip = "$folder\$name.zip"
    $checksums = Get-Content -LiteralPath "$folder\$name.sha256"
    foreach ($path in $msi, $zip) {
        $digest = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash
        if ($checksums -notcontains "$digest  $([IO.Path]::GetFileName($path))") {
            throw "Checksum mismatch or missing checksum for $path"
        }
    }

    # Read the MSI database without executing the package or any custom actions.
    $database = $installer.OpenDatabase($msi, 0)
    $properties = @{}
    $view = $database.OpenView('SELECT Property, Value FROM Property')
    try {
        $view.Execute()
        while ($row = $view.Fetch()) { $properties[$row.StringData(1)] = $row.StringData(2) }
    } finally { $view.Close() }
    $template = $database.SummaryInformation(0).Property(7)
    if ($template.Split(';')[0] -ne $platform -or $properties.UpgradeCode -ne $upgradeCode -or
        $properties.ProductName -ne 'WayBeam' -or $properties.Manufacturer -ne 'WayBeam' -or
        $properties.ALLUSERS -ne '1' -or $properties.ProductVersion -notmatch '^\d+\.\d+\.\d+$' -or
        $properties.ProductCode -notmatch '^\{[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}\}$') {
        throw "Expected a WayBeam per-machine $Arch package at $msi"
    }

    # Hash by installation-relative path. No extraction or staging tree is needed.
    $files = @{}
    $archive = [IO.Compression.ZipFile]::OpenRead($zip)
    try {
        foreach ($entry in $archive.Entries) {
            if (!$entry.Name) { continue }
            $parts = $entry.FullName.Replace('\','/').Split('/')
            if ($parts.Length -lt 3 -or $parts[0] -ne $name -or
                $parts[1] -notin 'bin','lib','libexec','share' -or
                $parts -contains '..' -or $parts -contains '.' -or $parts -contains '' -or
                $entry.FullName.Contains(':')) {
                throw "Unexpected ZIP path $($entry.FullName)"
            }
            $relative = $parts[1..($parts.Length - 1)] -join '\'
            $stream = $entry.Open()
            try { $files.Add($relative, (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash) }
            finally { $stream.Dispose() }
        }
    } finally { $archive.Dispose() }
    foreach ($exe in 'wbeam-desktop-egui','wbeamd-server','wbeamd-streamer','waybeam-display') {
        if (!$files.ContainsKey("bin\$exe.exe")) { throw "Missing $exe.exe in $zip" }
    }
    [pscustomobject]@{
        Msi = $msi
        Code = $properties.ProductCode
        Version = [version]$properties.ProductVersion
        Files = $files
    }
}

function Assert-WayBeamAbsent {
    if (@($installer.RelatedProducts($upgradeCode)).Count -or (Test-Path -LiteralPath $shortcut)) {
        throw 'WayBeam registration or Start menu shortcut exists. Use a clean test image.'
    }
    foreach ($root in 'ProgramFiles','ProgramFilesX86') {
        $folder = Join-Path ([Environment]::GetFolderPath($root)) 'WayBeam'
        if (Test-Path -LiteralPath $folder) { throw "Unexpected existing folder $folder" }
    }
}

function Assert-WayBeamInstalled($Release) {
    $products = @($installer.RelatedProducts($upgradeCode))
    if ($products.Count -ne 1 -or $products[0] -ne $Release.Code -or
        $installer.ProductState($Release.Code) -ne 5 -or
        $installer.ProductInfo($Release.Code, 'VersionString') -ne $Release.Version.ToString()) {
        throw "Expected exactly one registered product $($Release.Code) at $($Release.Version)"
    }
    if (!(Test-Path -LiteralPath $shortcut -PathType Leaf)) { throw "Missing shortcut $shortcut" }
    $installed = @(Get-ChildItem -LiteralPath $target -File -Recurse -Force)
    if ($installed.Count -ne $Release.Files.Count) { throw "Unexpected file count under $target" }
    foreach ($file in $installed) {
        $relative = [IO.Path]::GetRelativePath($target, $file.FullName)
        if ((Get-FileHash -LiteralPath $file.FullName).Hash -ne $Release.Files[$relative]) {
            throw "Installed file differs from ZIP at $relative"
        }
    }
}

function Invoke-WayBeamInstaller([string]$Step, [string]$Operation, [string]$Package) {
    $log = Join-Path $run "$Step.log"
    $arguments = "$Operation `"$Package`" /qn /norestart /L*v `"$log`""
    $process = Start-Process -FilePath "$env:SystemRoot\System32\msiexec.exe" -ArgumentList $arguments `
        -WindowStyle Hidden -PassThru -Wait
    if ($process.ExitCode -ne 0) { throw "$Step returned $($process.ExitCode). Inspect $log" }
}

function Test-InstalledWayBeamStreamer {
    # Keep the guest environment unchanged. Force discovery from this install.
    $info = [Diagnostics.ProcessStartInfo]::new(
        "$target\bin\wbeamd-streamer.exe", '--probe-windows --encoder h264')
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WorkingDirectory = $run
    $info.Environment['PATH'] = "$env:SystemRoot\System32;$env:SystemRoot"
    foreach ($key in @($info.Environment.Keys)) {
        if ($key -like 'GST_*') { [void]$info.Environment.Remove($key) }
    }
    $info.Environment['GST_REGISTRY'] = "$run\registry.bin"
    $info.RedirectStandardOutput = $info.RedirectStandardError = $true
    $probe = [Diagnostics.Process]::Start($info)
    $stdout = $probe.StandardOutput.ReadToEndAsync()
    $stderr = $probe.StandardError.ReadToEndAsync()
    if (!$probe.WaitForExit(90000)) {
        $probe.Kill($true)
        $probe.WaitForExit()
    }
    $report = $stdout.Result + $stderr.Result
    $report | Set-Content -LiteralPath "$run\streamer.log"
    if ($probe.ExitCode -ne 0 -or $report -notmatch 'windows_capabilities') {
        throw "Installed streamer probe failed ($($probe.ExitCode)). Inspect $run\streamer.log"
    }
    Write-Output "Installed $Arch streamer reported Windows capabilities."
}

function Test-InstalledWayBeamPanel {
    $exe = Join-Path $target 'bin\wbeam-desktop-egui.exe'
    $log = Join-Path $env:LOCALAPPDATA 'WayBeam\desktop-egui.log'
    $started = Get-Date
    $panel = $null
    try {
        Start-Process -FilePath $shortcut -WindowStyle Hidden
        $deadline = $started.AddSeconds(25)
        do {
            Start-Sleep -Milliseconds 500
            $panel = Get-Process -Name wbeam-desktop-egui -ErrorAction SilentlyContinue |
                Where-Object { $_.Path -eq $exe -and $_.StartTime -ge $started } |
                Select-Object -First 1
            if ($panel -and (Test-Path -LiteralPath $log) -and
                (Select-String -LiteralPath $log -Pattern "pid=$($panel.Id) .*panel initialized" -Quiet)) {
                Start-Sleep -Seconds 3
                if ($panel.HasExited) { throw 'Installed panel exited during startup.' }
                Write-Output "Installed shortcut initialized the $Arch panel."
                return
            }
        } while ((Get-Date) -lt $deadline)
        throw "Installed panel did not initialize. Inspect $run\panel.log"
    } finally {
        if ($panel -and !$panel.HasExited) {
            if (!$panel.CloseMainWindow() -or !$panel.WaitForExit(5000)) {
                # Only the panel started by this disposable-guest test.
                $panel.Kill()
                $panel.WaitForExit()
            }
        }
        if (Test-Path -LiteralPath $log) {
            Copy-Item -LiteralPath $log -Destination "$run\panel.log"
        }
    }
}

$first = Read-WayBeamRelease $Baseline
$next = Read-WayBeamRelease $Candidate
if ($first.Code -eq $next.Code) { throw 'Two distinct product codes are required to test an upgrade.' }
if ($first.Version -gt $next.Version) { throw 'Candidate version is older than baseline.' }
Write-Output "Baseline $($first.Version) $($first.Code) with $($first.Files.Count) files"
Write-Output "Candidate $($next.Version) $($next.Code) with $($next.Files.Count) files"
if (!$Execute) {
    Write-Output 'Dry run passed. No installation, upgrade or removal was attempted.'
    return
}
if (!$PSCmdlet.ShouldProcess($env:COMPUTERNAME, "Install, upgrade and remove WayBeam $Arch")) { return }
if (!$LogDir) { throw 'Specify -LogDir on the test machine.' }
$identity = [Security.Principal.WindowsPrincipal]::new([Security.Principal.WindowsIdentity]::GetCurrent())
if (!$identity.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this test in an elevated PowerShell on a disposable test image.'
}
Assert-WayBeamAbsent
if ($LaunchPanel -and $env:WBEAM_PROFILE -and $env:WBEAM_PROFILE -ne 'standard') {
    throw 'Test the installed shortcut under the standard profile.'
}
$run = Join-Path ([IO.Path]::GetFullPath($LogDir)) "WayBeam-$Arch-$(New-Guid)"
[void][IO.Directory]::CreateDirectory($run)
Write-Output "Installer logs in $run"
Invoke-WayBeamInstaller 'install' '/i' $first.Msi
Assert-WayBeamInstalled $first
Invoke-WayBeamInstaller 'upgrade' '/i' $next.Msi
Assert-WayBeamInstalled $next
try {
    if ($LaunchPanel) { Test-InstalledWayBeamPanel }
    if ($ProbeStreamer) { Test-InstalledWayBeamStreamer }
} finally {
    Invoke-WayBeamInstaller 'remove' '/x' $next.Code
    Assert-WayBeamAbsent
}
Write-Output "WayBeam $Arch install, upgrade and removal passed."
