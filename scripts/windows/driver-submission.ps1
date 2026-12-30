#requires -Version 7
# Prepare an unsigned CAB, or check a signed driver returned from Partner Center.
[CmdletBinding(DefaultParameterSetName='Prepare')]
param(
    [Parameter(Mandatory,ParameterSetName='Prepare')][string]$DisplayBuild,
    [Parameter(Mandatory,ParameterSetName='Prepare')][string]$OutDir,
    [Parameter(Mandatory,ParameterSetName='Verify')][string]$SignedDriver,
    [Parameter(ParameterSetName='Verify')][string]$SignTool
)
$ErrorActionPreference = 'Stop'
if ($PSCmdlet.ParameterSetName -eq 'Verify') {
    if (!$SignTool) {
        $kit = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots').KitsRoot10
        $SignTool = "$kit\bin\10.0.26100.0\x64\signtool.exe"
    }
    $catalog = (Resolve-Path -LiteralPath "$SignedDriver\WayBeamDisplay.cat").Path
    & $SignTool verify /kp /v $catalog
    if ($LASTEXITCODE) { throw 'Driver catalog signature rejected.' }
    foreach ($ext in 'inf','dll') {
        & $SignTool verify /kp /c $catalog "$SignedDriver\WayBeamDisplay.$ext"
        if ($LASTEXITCODE) { throw "Catalog verification failed for WayBeamDisplay.$ext" }
    }
    Write-Output 'Signed catalog and both driver files verified.'
    return
}

function Assert-WayBeamSymbols([string]$Directory) {
    $pe = [Reflection.PortableExecutable.PEReader]::new(
        [IO.File]::OpenRead("$Directory\WayBeamDisplay.dll"))
    try {
        $entries = @($pe.ReadDebugDirectory() | Where-Object Type -eq CodeView)
        if ($entries.Count -ne 1) { throw 'Expected one CodeView record in the display driver.' }
        $record = $pe.ReadCodeViewDebugDirectoryData($entries[0])
        if ($record.Path -ne 'WayBeamDisplay.pdb') { throw 'Unexpected PDB name or embedded build path.' }
    } finally { $pe.Dispose() }

    $tool = Get-Command llvm-pdbutil.exe -CommandType Application -ErrorAction SilentlyContinue
    if (!$tool) {
        Write-Warning 'llvm-pdbutil.exe unavailable. Driver PDB identity has not been verified.'
        return
    }
    $summary = & $tool.Source dump -summary "$Directory\WayBeamDisplay.pdb"
    if ($LASTEXITCODE) { throw 'Could not read the driver PDB.' }
    if (!($summary -match "^\s*GUID:\s*\{$($record.Guid)\}\s*$") -or
        !($summary -match "^\s*Age:\s*$($record.Age)\s*$") -or
        !($summary -match '^\s*Has Debug Info:\s*true\s*$') -or
        !($summary -match '^\s*Is stripped:\s*false\s*$')) {
        throw 'Driver symbols are stale, stripped or missing debug information. Rebuild the DLL and PDB together.'
    }
    Write-Output "Verified full driver symbols for $($record.Guid), age $($record.Age)"
}

$repo = (Resolve-Path "$PSScriptRoot/../..").Path
$out = [IO.Path]::GetFullPath($OutDir)
if (($out + '\').StartsWith($repo + '\', [StringComparison]::OrdinalIgnoreCase) -or $out.StartsWith('\\')) {
    throw 'Select a local build directory outside the checkout.'
}
$files = foreach ($ext in 'inf','dll','cat','pdb') {
    $sub = if ($ext -eq 'pdb') { 'symbols' } else { 'driver' }
    $file = Get-Item -LiteralPath "$DisplayBuild\$sub\WayBeamDisplay.$ext"
    if (!$file.Length) { throw "Missing or empty file $file" }
    $file
}
# Work with relative names only. This also keeps machine paths out of the CAB.
$work = Join-Path $out "submission-$(New-Guid)"
[void][IO.Directory]::CreateDirectory($work)
foreach ($file in $files) { Copy-Item -LiteralPath $file.FullName -Destination "$work\WayBeamDisplay$($file.Extension.ToLowerInvariant())" }
Assert-WayBeamSymbols $work
Push-Location -LiteralPath $work
try {
    @(
        '.OPTION EXPLICIT'
        '.Set CabinetNameTemplate=WayBeamDisplay.cab'
        '.Set Cabinet=on'
        '.Set Compress=on'
        '.Set CompressionType=MSZIP'
        '.Set MaxDiskSize=0'
        '.Set DiskDirectoryTemplate=.'
        '.Set DestinationDir=WayBeamDisplay'
        'WayBeamDisplay.inf'
        'WayBeamDisplay.dll'
        'WayBeamDisplay.cat'
        'WayBeamDisplay.pdb'
    ) | Set-Content -LiteralPath 'WayBeamDisplay.ddf' -Encoding ascii
    & makecab.exe /F WayBeamDisplay.ddf > makecab.log
    if ($LASTEXITCODE) { throw 'CAB creation failed.' }
    [void][IO.Directory]::CreateDirectory("$work\check")
    & expand.exe -F:* WayBeamDisplay.cab check
    if ($LASTEXITCODE) { throw 'CAB extraction failed.' }
    foreach ($file in $files) {
        $extracted = Get-FileHash -LiteralPath "$work\check\WayBeamDisplay\$($file.Name)"
        if ($extracted.Hash -ne (Get-FileHash -LiteralPath $file.FullName).Hash) {
            throw "CAB content mismatch for $($file.Name)"
        }
    }
    $cab = "$out\WayBeamDisplay-unsigned.cab"
    Copy-Item -LiteralPath "$work\WayBeamDisplay.cab" -Destination $cab -Force
    Get-FileHash -LiteralPath $cab
} finally {
    Pop-Location
}
