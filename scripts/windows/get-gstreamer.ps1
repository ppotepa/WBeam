#requires -Version 7
# Extract a local MSVC SDK with WiX. No installation, admin privileges or
# persistent environment updates. Output layout matches the upstream SDK.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutDir,
    [ValidateSet('x64','x86')][string]$Arch = 'x64'
)
$ErrorActionPreference = 'Stop'
$OutDir = [IO.Path]::GetFullPath($OutDir)
$repo = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../..'))
if ($OutDir -eq $repo -or $OutDir.StartsWith("$repo\", [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Select an SDK directory outside the source checkout.'
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$version = '1.26.11'
$architecture = if ($Arch -eq 'x64') {'x86_64'} else {'x86'}
$hashes = @{
    'msvc-x86_64' = '31cbc21fa0950b5c1e79c80959b2799805cb05a7a35953a13a9f790776137605'
    'devel-msvc-x86_64' = 'af0a0720692052aaf5fb0cf2847ef34a87016ef0f914328d516f049e6c86f587'
    'msvc-x86' = 'ec0d6730ef9e2fe5d7def0e248e5e29351ec61f9d92c992832667afa35752a6a'
    'devel-msvc-x86' = 'e7d2c7586297bbce6f234343d70e4b77d0edb9516951c36d156b1509bb972af0'
}
foreach ($part in @("msvc-$architecture", "devel-msvc-$architecture")) {
    $file = "gstreamer-1.0-$part-$version.msi"
    $msi = Join-Path $OutDir $file
    if (!(Test-Path -LiteralPath $msi)) {
        curl.exe --fail --retry 3 -sSL -o $msi "https://gstreamer.freedesktop.org/data/pkg/windows/$version/msvc/$file"
        if ($LASTEXITCODE) {throw "Download failed for $file"}
    }
    if ((Get-FileHash -LiteralPath $msi -Algorithm SHA256).Hash -ne $hashes[$part]) {
        throw "Unexpected checksum for $msi"
    }
    $folder = Join-Path $OutDir "unpack-$part"
    wix msi decompile -sui -x $folder -o "$folder.wxs" $msi
    if ($LASTEXITCODE) {throw "WiX could not extract $file"}
    # WiX names exported payloads by their MSI id. Restore installed names,
    # including the directory layout required for relocatable pkg-config files.
    $xml = [xml](Get-Content -Raw -LiteralPath "$folder.wxs")
    $root = $xml.SelectSingleNode("//*[@Id='Architecture' and local-name()='Directory']")
    if (!$root -or $root.GetAttribute('Name') -ne "msvc_$architecture") {throw 'Unexpected MSI layout'}
    $destination = Join-Path $OutDir "gst\msvc_$architecture"
    foreach ($entry in $root.SelectNodes(".//*[local-name()='File']")) {
        $leaf = $entry.GetAttribute('Name')
        $id = $entry.GetAttribute('Id')
        if (!$leaf -or !$id -or $id -match '[\\/:]') {throw 'Unexpected MSI file name'}
        $relative = $leaf
        for ($parent = $entry.ParentNode; $parent -ne $root; $parent = $parent.ParentNode) {
            if ($parent.LocalName -eq 'Directory' -and $parent.HasAttribute('Name')) {
                $relative = Join-Path $parent.GetAttribute('Name') $relative
            }
        }
        $target = [IO.Path]::GetFullPath((Join-Path $destination $relative))
        if (!$target.StartsWith("$destination\", [StringComparison]::OrdinalIgnoreCase)) {throw 'Invalid SDK path'}
        if ($relative -notmatch '\.(dll|lib|pc|exe|h|def|txt|a|ini|bin)$|license|copying') {continue}
        [void][IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($target))
        [IO.File]::Copy((Join-Path $folder "File\$id"), $target, $true)
    }
}
Write-Output "SDK ready at $destination"
