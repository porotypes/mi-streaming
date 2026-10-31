[CmdletBinding()]
param([string]$ArchivePath)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$tools = Join-Path $root 'tools'
New-Item -ItemType Directory -Force $tools | Out-Null
$destination = Join-Path $tools 'ffmpeg'
if (Test-Path (Join-Path $destination 'bin/ffmpeg.exe')) { Write-Host "FFmpeg already available: $destination"; exit 0 }
$seven = Join-Path $env:ProgramFiles '7-Zip/7z.exe'
$use7z = Test-Path $seven
$ext = if ($use7z) { '7z' } else { 'zip' }
$sha = if ($use7z) { '4705843ccaaf54257c16ad90f3e952ece33c17df964ecf7bfdbb0f49c7171077' } else { '60f467265b1e312373dbcd92200c2618a74850f98d3d078e94296bb3fa2047ba' }
if (-not $ArchivePath) {
    $ArchivePath = Join-Path $tools "ffmpeg-9.0.2.$ext"
    $url = "https://www.gyan.dev/ffmpeg/builds/packages/ffmpeg-9.0.2-essentials_build.$ext"
    Write-Host "Downloading pinned FFmpeg 9.0.2 ($ext)..."
    & curl.exe -L --fail --retry 3 -o $ArchivePath $url
    if ($LASTEXITCODE -ne 0) { throw 'FFmpeg download failed' }
}
if ((Get-FileHash -LiteralPath $ArchivePath -Algorithm SHA256).Hash.ToLowerInvariant() -ne $sha) { throw 'Archive SHA256 mismatch. Use the exact pinned release for the selected archive type.' }
$unpack = Join-Path $tools ('unpack-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory $unpack | Out-Null
if ($use7z) { & $seven x $ArchivePath "-o$unpack" -y; if ($LASTEXITCODE -ne 0) { throw '7-Zip extraction failed' } }
else { Expand-Archive -LiteralPath $ArchivePath -DestinationPath $unpack }
$package = Get-ChildItem -LiteralPath $unpack -Directory | Select-Object -First 1
if (-not $package -or -not (Test-Path (Join-Path $package.FullName 'bin/ffmpeg.exe'))) { throw 'Invalid package layout' }
# Both paths have been checked to be within this workspace tools directory.
$resolvedPackage = [IO.Path]::GetFullPath($package.FullName)
if (-not $resolvedPackage.StartsWith([IO.Path]::GetFullPath($tools) + [IO.Path]::DirectorySeparatorChar)) { throw 'Unsafe extraction path' }
Move-Item -LiteralPath $resolvedPackage -Destination $destination
Write-Host "Ready: $destination (original FFmpeg licenses retained)"
