#requires -Version 7
# Local x86 workaround for wgpu-hal 30.0.2. Never edit Cargo's shared sources.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutDir,
    [Parameter(Mandatory)][string]$Manifest
)
$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath($OutDir)
$repo = (Resolve-Path "$PSScriptRoot\..\..").Path
if (($root + '\').StartsWith($repo + '\', [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Select a staging directory outside the checkout.'
}
$crate = 'wgpu-hal-30.0.2'
$digest = 'a57452fe453658e141aafdb09de1028afa498805fab518238ddf372a518813ff'
$lock = Join-Path (Split-Path -Parent $Manifest) 'Cargo.lock'
if (!(Select-String -Quiet -SimpleMatch -Path $lock -Pattern $digest)) {
    throw 'Review the Direct3D x86 workaround when changing wgpu-hal.'
}
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
$cache = Join-Path $cargoHome "registry\cache\*\$crate.crate"
if (!(Test-Path -Path $cache)) {
    & cargo fetch --locked --target i686-pc-windows-msvc --manifest-path $Manifest
    if ($LASTEXITCODE) { throw 'Could not fetch the locked egui dependencies.' }
}
$archive = Get-Item -Path $cache | Where-Object {
    (Get-FileHash -LiteralPath $_.FullName).Hash -eq $digest
} | Select-Object -First 1
if (!$archive) { throw 'Missing verified wgpu-hal archive.' }
[void][IO.Directory]::CreateDirectory($root)
& "$env:SystemRoot\System32\tar.exe" -xf $archive.FullName -C $root
if ($LASTEXITCODE) { throw 'Could not stage wgpu-hal.' }
$path = Join-Path $root $crate
$file = Join-Path $path 'src\dx12\pipeline_desc.rs'
$source = [IO.File]::ReadAllText($file)
if ([regex]::Matches($source, 'self\.align_to\(8\);').Count -ne 1) {
    throw 'Unexpected wgpu-hal pipeline descriptor implementation.'
}
# D3D12 enum/data pairs require pointer alignment, which is four bytes on x86.
$source = $source.Replace('self.align_to(8);', 'self.align_to(align_of::<usize>());')
$source = $source.Replace('8-byte alignment', 'pointer alignment').Replace('an 8 byte boundary', 'a pointer boundary')
[IO.File]::WriteAllText($file, $source)
$config = Join-Path $root 'override.toml'
$encoded = ConvertTo-Json -Compress -InputObject ($path.Replace('\','/'))
[IO.File]::WriteAllText($config, "paths = [$encoded]")
$config
