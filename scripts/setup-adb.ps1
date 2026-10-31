[CmdletBinding()]
param(
    [string]$PlatformToolsPath,
    [string]$ArchivePath,
    [ValidatePattern('^[0-9a-fA-F]{64}$')][string]$ArchiveSha256,
    [switch]$Download,
    [switch]$Force
)
$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Split-Path $PSScriptRoot -Parent))
$tools = Join-Path $root 'tools'
$destination = Join-Path $tools 'adb'
$required = @('adb.exe', 'AdbWinApi.dll', 'AdbWinUsbApi.dll')
$optional = @('libwinpthread-1.dll', 'NOTICE.txt', 'source.properties')

function Test-AdbDirectory([string]$Path) {
    if (-not $Path) { return $false }
    foreach ($name in $required) {
        if (-not (Test-Path -LiteralPath (Join-Path $Path $name) -PathType Leaf)) { return $false }
    }
    return $true
}

if (-not $Force -and (Test-AdbDirectory $destination)) {
    & (Join-Path $destination 'adb.exe') version
    if ($LASTEXITCODE -ne 0) { throw 'Bundled ADB could not start. Run setup-adb.ps1 -Force with a valid SDK.' }
    Write-Host "ADB already ready: $destination"
    return
}

$source = $null
if ($PlatformToolsPath) {
    if (-not (Test-AdbDirectory $PlatformToolsPath)) { throw 'PlatformToolsPath must contain adb.exe and its two Windows API DLLs.' }
    $source = [IO.Path]::GetFullPath($PlatformToolsPath)
} elseif (-not $ArchivePath -and -not $Download) {
    $candidates = @()
    if ($env:ANDROID_SDK_ROOT) { $candidates += Join-Path $env:ANDROID_SDK_ROOT 'platform-tools' }
    if ($env:ANDROID_HOME) { $candidates += Join-Path $env:ANDROID_HOME 'platform-tools' }
    if ($env:LOCALAPPDATA) { $candidates += Join-Path $env:LOCALAPPDATA 'Android/Sdk/platform-tools' }
    $pathAdb = Get-Command adb.exe -ErrorAction SilentlyContinue
    if ($pathAdb) { $candidates += Split-Path $pathAdb.Source -Parent }
    $source = $candidates | Where-Object { Test-AdbDirectory $_ } | Select-Object -First 1
}

if (-not $source) {
    if (-not $ArchiveSha256) {
        throw 'No local Android SDK found. Install Android SDK Platform-Tools, pass -PlatformToolsPath, or supply an exact archive with -ArchivePath and -ArchiveSha256. -Download fetches pinned Google Platform-Tools 37.0.0 and requires its verified SHA256.'
    }
    New-Item -ItemType Directory -Path $tools -Force | Out-Null
    if ($Download -and -not $ArchivePath) {
        $ArchivePath = Join-Path $tools 'platform-tools_r37.0.0-win.zip'
        & curl.exe --fail --location --retry 3 --output $ArchivePath 'https://dl.google.com/android/repository/platform-tools_r37.0.0-win.zip'
        if ($LASTEXITCODE -ne 0) { throw 'Google Platform-Tools download failed.' }
    }
    if (-not $ArchivePath -or -not (Test-Path -LiteralPath $ArchivePath -PathType Leaf)) { throw 'A Platform-Tools ZIP archive is required.' }
    $actual = (Get-FileHash -LiteralPath $ArchivePath -Algorithm SHA256).Hash
    if ($actual -ine $ArchiveSha256) { throw 'Platform-Tools archive SHA256 mismatch.' }
    $unpack = Join-Path $tools ('unpack-adb-' + [guid]::NewGuid().ToString('N'))
    Expand-Archive -LiteralPath $ArchivePath -DestinationPath $unpack
    $source = Join-Path $unpack 'platform-tools'
    if (-not (Test-AdbDirectory $source)) { throw 'Invalid Platform-Tools ZIP layout.' }
}

New-Item -ItemType Directory -Path $destination -Force | Out-Null
foreach ($name in ($required + $optional)) {
    $file = Join-Path $source $name
    if (Test-Path -LiteralPath $file -PathType Leaf) {
        $target = Join-Path $destination $name
        if ([IO.Path]::GetFullPath($file) -ine [IO.Path]::GetFullPath($target)) {
            Copy-Item -LiteralPath $file -Destination $target -Force
        }
    }
}
$versionLines = & (Join-Path $destination 'adb.exe') version 2>&1
if ($LASTEXITCODE -ne 0) { throw 'Copied ADB could not start. Ensure required runtime DLLs are present.' }
$version = ($versionLines | Where-Object { $_ -match '^Version ' } | Select-Object -First 1).ToString()
$files = foreach ($name in ($required + $optional)) {
    $file = Join-Path $destination $name
    if (Test-Path -LiteralPath $file -PathType Leaf) {
        [ordered]@{ name = $name; sha256 = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant() }
    }
}
[ordered]@{
    component = 'Android SDK Platform-Tools (ADB subset)'
    version = $version
    source = 'https://developer.android.com/tools/releases/platform-tools'
    archive_sha256 = $ArchiveSha256
    files = @($files)
} | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $destination 'manifest.json') -Encoding UTF8
Write-Host "ADB ready: $destination ($version)"
