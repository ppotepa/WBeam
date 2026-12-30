#requires -Version 7
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutDir,
    [ValidateSet('x64','x86')][string]$Arch = 'x64',
    [string]$WdkRoot,
    [string]$SdkVersion = '10.0.26100.0'
)
$ErrorActionPreference = 'Stop'
$OutDir = [IO.Path]::GetFullPath($OutDir)
$source = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../../..'))
if ($OutDir -eq $source -or $OutDir.StartsWith("$source\", [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Choose an output directory outside the source checkout.'
}
$kit = (Get-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots').KitsRoot10
$finder = Join-Path ([Environment]::GetFolderPath('ProgramFilesX86')) 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs = & $finder -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (!$vs) { throw 'MSVC build tools required' }
$vcVersion = (Get-Content "$vs\VC\Auxiliary\Build\Microsoft.VCToolsVersion.default.txt" -First 1).Trim()
$vc = "$vs\VC\Tools\MSVC\$vcVersion"
$compiler = "$vc\bin\Hostx64\$Arch\cl.exe"
$env:INCLUDE = "$vc\include;$kit\Include\$SdkVersion\um;$kit\Include\$SdkVersion\shared;$kit\Include\$SdkVersion\ucrt;$kit\Include\$SdkVersion\winrt"
$env:LIB = "$vc\lib\$Arch;$kit\Lib\$SdkVersion\ucrt\$Arch;$kit\Lib\$SdkVersion\um\$Arch"
$symbols = "$OutDir\symbols"
New-Item -ItemType Directory -Force -Path "$OutDir\obj",$symbols | Out-Null
$flags = @('/nologo','/std:c++17','/W4','/O2','/MT','/EHsc','/utf-8','/DUNICODE','/D_UNICODE','/guard:cf','/Z7')
# Keep full diagnostic symbols outside the install directory. Embed only the PDB's basename.
$linkFlags = @('/guard:cf','/DEBUG:FULL','/OPT:REF','/OPT:ICF','/INCREMENTAL:NO','/PDBALTPATH:%_PDB%')
& $compiler @flags "$PSScriptRoot\helper.cpp" "/Fo$OutDir\obj\helper.obj" "/Fe$OutDir\waybeam-display.exe" /link @linkFlags "/PDB:$symbols\waybeam-display.pdb" user32.lib cfgmgr32.lib
if ($LASTEXITCODE) {throw 'Failed to build display helper'}
& "$OutDir\waybeam-display.exe" --self-test
if ($LASTEXITCODE) {throw 'Display helper self-test failed'}
if (!$WdkRoot) {return}
if ($Arch -ne 'x64') {throw 'The adapter package is for x64 Windows. Build only the helper for x86.'}
$pkg = "$OutDir\driver"
New-Item -ItemType Directory -Force -Path $pkg | Out-Null
$env:INCLUDE += ";$WdkRoot\Include\$SdkVersion\um;$WdkRoot\Include\$SdkVersion\shared;$WdkRoot\Include\wdf\umdf\2.25;$WdkRoot\Include\$SdkVersion\um\iddcx\1.4"
$env:LIB += ";$WdkRoot\Lib\wdf\umdf\x64\2.25;$WdkRoot\Lib\$SdkVersion\um\x64\iddcx\1.4"
& $compiler @flags /LD /DUMDF_DRIVER=2 /DUMDF_VERSION_MAJOR=2 /DUMDF_VERSION_MINOR=25 /D_WIN32_WINNT=0x0A00 /DWIN32_LEAN_AND_MEAN "$PSScriptRoot\driver.cpp" "/Fo$OutDir\obj\driver.obj" "/Fe$pkg\WayBeamDisplay.dll" /link @linkFlags "/PDB:$symbols\WayBeamDisplay.pdb" "/IMPLIB:$OutDir\obj\WayBeamDisplay.lib" /include:FxDriverEntryUm WdfDriverStubUm.lib iddcxstub.lib dxgi.lib d3d11.lib
if ($LASTEXITCODE) {throw 'Failed to build IddCx adapter'}
Copy-Item -LiteralPath "$PSScriptRoot\WayBeamDisplay.inf" -Destination $pkg
foreach ($mode in '/u','/w','/h') {
    $diagnostics = & "$WdkRoot\Tools\$SdkVersion\x64\infverif.exe" $mode "$pkg\WayBeamDisplay.inf" 2>&1
    $diagnostics | Write-Output
    # Older kits report a missing inbox service reference as a warning with exit code zero.
    if ($LASTEXITCODE -or ($diagnostics -match '\(2084\)')) {throw "INF verification failed ($mode)"}
}
& "$WdkRoot\bin\$SdkVersion\x86\Inf2Cat.exe" "/driver:$pkg" /os:10_VB_X64,10_CO_X64,10_NI_X64
if ($LASTEXITCODE) {throw 'Catalog generation failed'}
Write-Output "Unsigned development package in $pkg"
Write-Output "Full symbols in $symbols"
