[CmdletBinding()]
param(
    [string]$HostPath,
    [string]$DesktopPath,
    [string]$ApkPath,
    [switch]$Zip,
    [switch]$Force,
    [switch]$DirectoryOnly
)
$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Split-Path $PSScriptRoot -Parent))
$artifacts = Join-Path $root 'artifacts'
$destination = [IO.Path]::GetFullPath((Join-Path $artifacts 'MiStreaming'))
if (-not $HostPath) { $HostPath = Join-Path $root 'artifacts/mi-stream-host.exe' }
if (-not $DesktopPath) { $DesktopPath = Join-Path $root 'artifacts/mi-stream-desktop.exe' }
if (-not $ApkPath) { $ApkPath = Join-Path $root 'artifacts/mi-stream-tv-debug.apk' }
if (-not (Test-Path -LiteralPath $HostPath -PathType Leaf)) { throw "Build the final PC executable first: $HostPath" }
if (-not (Test-Path -LiteralPath $DesktopPath -PathType Leaf)) { throw "Build the desktop executable first: $DesktopPath" }
if (-not (Test-Path -LiteralPath $ApkPath -PathType Leaf)) { throw "Build the TV APK first: $ApkPath" }
$ffmpeg = Join-Path $root 'tools/ffmpeg'
foreach ($file in @('bin/ffmpeg.exe', 'bin/ffprobe.exe', 'LICENSE', 'README.txt')) {
    if (-not (Test-Path -LiteralPath (Join-Path $ffmpeg $file) -PathType Leaf)) { throw "FFmpeg package incomplete: $file. Run setup-ffmpeg.ps1." }
}
& (Join-Path $PSScriptRoot 'setup-adb.ps1')
foreach ($name in @('ui-licenses', 'rust-licenses')) {
    if (-not (Test-Path -LiteralPath (Join-Path $root "tools/$name/manifest.json") -PathType Leaf)) {
        throw "Missing $name notices. Run scripts/collect-licenses.ps1 after building."
    }
}
foreach ($name in @('SHADCN-LICENSE', 'SHADCN.md')) {
    if (-not (Test-Path -LiteralPath (Join-Path $root "desktop-ui/$name") -PathType Leaf)) {
        throw "Missing vendored shadcn/ui notice: $name"
    }
}
$uiNotices = Get-Content -LiteralPath (Join-Path $root 'tools/ui-licenses/manifest.json') -Raw | ConvertFrom-Json
$rustNotices = Get-Content -LiteralPath (Join-Path $root 'tools/rust-licenses/manifest.json') -Raw | ConvertFrom-Json
if ($uiNotices.lock_sha256 -ine (Get-FileHash -LiteralPath (Join-Path $root 'desktop-ui/package-lock.json') -Algorithm SHA256).Hash -or
    $rustNotices.lock_sha256 -ine (Get-FileHash -LiteralPath (Join-Path $root 'Cargo.lock') -Algorithm SHA256).Hash) {
    throw 'Dependency notices are stale. Run scripts/collect-licenses.ps1 again.'
}
if (Test-Path -LiteralPath $destination) {
    if (-not $Force) { throw 'artifacts/MiStreaming already exists. Use -Force to replace this generated package.' }
    # Resolve and verify both lexical and filesystem targets before recursive removal.
    $resolved = (Resolve-Path -LiteralPath $destination).Path
    $expected = [IO.Path]::GetFullPath((Join-Path $root 'artifacts/MiStreaming'))
    if ($resolved -ine $expected -or (Get-Item -LiteralPath $destination).Attributes.HasFlag([IO.FileAttributes]::ReparsePoint) -or (Get-Item -LiteralPath $artifacts).Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) {
        throw 'Refusing to replace a package path outside the expected generated directory.'
    }
    Remove-Item -LiteralPath $destination -Recurse -Force
}
$null = New-Item -ItemType Directory -Path $destination
$null = New-Item -ItemType Directory -Path (Join-Path $destination 'tools')
$null = New-Item -ItemType Directory -Path (Join-Path $destination 'artifacts')
$null = New-Item -ItemType Directory -Path (Join-Path $destination 'docs')
Copy-Item -LiteralPath $HostPath -Destination (Join-Path $destination 'mi-stream-host.exe')
Copy-Item -LiteralPath $DesktopPath -Destination (Join-Path $destination 'mi-stream-desktop.exe')
Copy-Item -LiteralPath $ApkPath -Destination (Join-Path $destination 'artifacts/mi-stream-tv-debug.apk')
foreach ($name in @('lan-smoke.json', 'lan-fec-smoke.json', 'audio-smoke.json', 'package-smoke.json', 'desktop-smoke.json')) {
    $source = Join-Path $artifacts $name
    if (Test-Path -LiteralPath $source -PathType Leaf) {
        Copy-Item -LiteralPath $source -Destination (Join-Path $destination "artifacts/$name")
    }
}
Copy-Item -LiteralPath $ffmpeg -Destination (Join-Path $destination 'tools/ffmpeg') -Recurse
Copy-Item -LiteralPath (Join-Path $root 'tools/adb') -Destination (Join-Path $destination 'tools/adb') -Recurse
foreach ($name in @('ui-licenses', 'rust-licenses')) {
    Copy-Item -LiteralPath (Join-Path $root "tools/$name") -Destination (Join-Path $destination "tools/$name") -Recurse
}
$shadcnNotices = Join-Path $destination 'tools/ui-licenses/shadcn-ui'
$null = New-Item -ItemType Directory -Path $shadcnNotices
foreach ($name in @('SHADCN-LICENSE', 'SHADCN.md')) {
    Copy-Item -LiteralPath (Join-Path $root "desktop-ui/$name") -Destination (Join-Path $shadcnNotices $name)
}
foreach ($name in @('LICENSE', 'THIRD_PARTY.md', 'README.md')) {
    $source = Join-Path $root $name
    if (Test-Path -LiteralPath $source -PathType Leaf) { Copy-Item -LiteralPath $source -Destination (Join-Path $destination $name) }
}
foreach ($name in @('validation.md', 'protocol.md', 'audio.md', 'desktop.md')) {
    $source = Join-Path $root "docs/$name"
    if (Test-Path -LiteralPath $source -PathType Leaf) { Copy-Item -LiteralPath $source -Destination (Join-Path $destination "docs/$name") }
}
@'
@echo off
cd /d "%~dp0"
start "" "%~dp0mi-stream-desktop.exe" %*
'@ | Set-Content -LiteralPath (Join-Path $destination 'start.cmd') -Encoding ASCII
@'
Mi Streaming portable Windows package

1. Extract this whole folder and double-click mi-stream-desktop.exe (or start.cmd).
2. On the TV, enable network ADB debugging and note its LAN IP address.
3. In the desktop window, enter that TV IP. Approve this computer's ADB
   authorization on the TV once if requested, then retry on the PC.
4. Click Start streaming on the PC. The app installs/updates the included TV
   receiver, sends its connection settings and opens playback automatically.
   No PC IP address or pairing token needs to be typed on the TV.

FFmpeg and ADB are included. No Rust, Node, JDK or Android SDK is needed to run.
Windows 10/11 x64 and Microsoft Edge WebView2 Runtime are required.
The desktop window starts its own host. Closing it ends streaming and stops that host.
AMD AMF and NVIDIA HEVC NVENC are supported. Run mi-stream-host.exe doctor
in PowerShell to check capture/encoding on your actual GPU and driver.
For RTX 4070 Ti troubleshooting: mi-stream-host.exe --encoder nvenc doctor
The TV APK is signed with an Android debug key for local testing.
No saved token, TV address, logs or capture files are included in this package.
Runtime configuration is generated locally on first use.
If the TV stops connecting after an upgrade or move, see the read-only
listener and Windows Firewall checks in docs/desktop.md.
See README.md, THIRD_PARTY.md, docs/desktop.md and docs/validation.md for details.
'@ | Set-Content -LiteralPath (Join-Path $destination 'START-HERE.txt') -Encoding UTF8

# Explicit allowlist above intentionally excludes .mi-streaming, token files,
# saved TV configuration, logs, captures and any SDK/workspace state.
$hashes = Get-ChildItem -LiteralPath $destination -File -Recurse | ForEach-Object {
    [ordered]@{
        path = $_.FullName.Substring($destination.Length + 1).Replace('\', '/')
        size = $_.Length
        sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    }
}
[ordered]@{ package = 'MiStreaming'; files = @($hashes) } |
    ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $destination 'manifest.json') -Encoding UTF8
Write-Host "Portable package ready: $destination"
if ($Zip) {
    $zipPath = Join-Path $artifacts 'MiStreaming-windows-x64.zip'
    Compress-Archive -LiteralPath $destination -DestinationPath $zipPath -CompressionLevel Optimal -Force
    Write-Host "ZIP ready: $zipPath"
}
if (-not $DirectoryOnly) {
    & (Join-Path $PSScriptRoot 'package-single.ps1') -PackageRoot $destination
}
