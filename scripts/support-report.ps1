[CmdletBinding()]
param(
    [string]$PackageRoot,
    [string]$StateDir,
    [string]$Output
)
$ErrorActionPreference = 'Stop'

function Local-Path([string]$Value) {
    $full = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Value)
    if ($full.StartsWith('\\')) { throw 'Use a local path, not a network share.' }
    return $full
}

function Known-Number($Value, [int[]]$Choices) {
    if (($Value -is [int] -or $Value -is [long]) -and $Choices -contains $Value) { return $Value }
    return $null
}

function Saved-Profile([string]$Folder) {
    if (!$Folder) { return @{ status = 'not-found' } }
    try {
        $file = Get-Item -LiteralPath (Join-Path $Folder 'desktop.json') -Force -ErrorAction SilentlyContinue
        if (!$file) { return @{ status = 'not-found' } }
        if ($file.PSIsContainer -or $file.Attributes.HasFlag([IO.FileAttributes]::ReparsePoint) -or $file.Length -gt 65536) {
            return @{ status = 'unreadable' }
        }
        $cfg = Get-Content -LiteralPath $file.FullName -Raw -Encoding UTF8 | ConvertFrom-Json
        if (!$cfg -or $cfg -isnot [pscustomobject]) { return @{ status = 'unreadable' } }
        $width = Known-Number $cfg.width @(1920, 2560)
        $height = Known-Number $cfg.height @(1080, 1440)
        $resolution = if (($width -eq 1920 -and $height -eq 1080) -or ($width -eq 2560 -and $height -eq 1440)) {
            "${width}x${height}"
        }
        return [ordered]@{
            status = 'read'
            resolution = $resolution
            fps = Known-Number $cfg.fps @(60)
            bitrate_mbps = Known-Number $cfg.bitrate_mbps @(20, 30, 40, 50)
            audio = if ($cfg.audio -is [bool]) { $cfg.audio }
            overlay = if ($cfg.statsVisible -is [bool]) { $cfg.statsVisible }
        }
    } catch {
        # Do not copy exception text or raw settings into a shareable report.
        return @{ status = 'unreadable' }
    }
}

$explicitRoot = $PSBoundParameters.ContainsKey('PackageRoot')
if (!$explicitRoot) { $PackageRoot = Split-Path -Parent $PSScriptRoot }
$root = Local-Path $PackageRoot
$stateSource = 'portable'
if ($PSBoundParameters.ContainsKey('StateDir')) {
    $stateSource = 'explicit'
} elseif (Test-Path Env:MI_STREAM_STATE_DIR) {
    $override = $env:MI_STREAM_STATE_DIR
    $isAbsolute = if ([Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT) {
        $override -match '^[a-zA-Z]:[\\/]'
    } else { $override.StartsWith('/') }
    $StateDir = if ($isAbsolute) { $override }
    $stateSource = if ($isAbsolute) { 'override' } else { 'override-unavailable' }
} elseif (!$explicitRoot -and $env:LOCALAPPDATA -and !$env:LOCALAPPDATA.StartsWith('\\') -and
          (Test-Path -LiteralPath (Join-Path $env:LOCALAPPDATA 'MiStreaming/state') -PathType Container)) {
    $StateDir = Join-Path $env:LOCALAPPDATA 'MiStreaming/state'
    $stateSource = 'single-file'
} else {
    $StateDir = Join-Path $root '.mi-streaming'
}
$settings = Saved-Profile $(if ($StateDir) { Local-Path $StateDir })

function Has-Component([string[]]$RelativePaths) {
    foreach ($path in $RelativePaths) {
        if (Test-Path -LiteralPath (Join-Path $root $path) -PathType Leaf) { return $true }
    }
    return $false
}

$windows = $null
$gpus = @()
$ports = @()
try {
    $os = Get-CimInstance -ClassName Win32_OperatingSystem -Property Version -ErrorAction Stop
    if ($os.Version -match '^\d{1,3}\.\d{1,3}\.\d{1,8}$') { $windows = $os.Version }
} catch {}
try {
    $gpus = @(Get-CimInstance -ClassName Win32_VideoController -Property Name, DriverVersion -ErrorAction Stop |
        ForEach-Object {
            [ordered]@{
                name = if ($_.Name -is [string] -and $_.Name -match '^[A-Za-z0-9 ()+&._/-]{1,100}$') { $_.Name }
                driver_version = if ($_.DriverVersion -match '^\d{1,8}(\.\d{1,8}){1,5}$') { $_.DriverVersion }
            }
        })
} catch {}
try {
    # Query only local TCP state; don't connect to anything or copy addresses/process IDs.
    $listening = @(Get-NetTCPConnection -State Listen -ErrorAction Stop | ForEach-Object LocalPort)
} catch { $listening = $null }
foreach ($port in @(47989, 47990)) {
    $state = if ($null -eq $listening) { 'unavailable' }
             elseif ($listening -contains $port) { 'listening' } else { 'not-listening' }
    $ports += [ordered]@{ port = $port; state = $state }
}
$report = [ordered]@{
    schema = 1
    windows_version = $windows
    graphics = $gpus
    state_location_kind = $stateSource
    saved_profile = $settings
    default_tcp_ports = $ports
    components_at_checked_root = if ($explicitRoot -or (Test-Path -LiteralPath (Join-Path $root 'Cargo.toml') -PathType Leaf)) {
        [ordered]@{
            desktop = Has-Component @('mi-stream-desktop.exe', 'artifacts/mi-stream-desktop.exe')
            host = Has-Component @('mi-stream-host.exe', 'artifacts/mi-stream-host.exe')
            television_apk = Has-Component @('artifacts/mi-stream-tv-debug.apk')
            ffmpeg = Has-Component @('tools/ffmpeg/bin/ffmpeg.exe')
            adb = Has-Component @('tools/adb/adb.exe')
        }
    }
}
$json = $report | ConvertTo-Json -Depth 6
if (!$PSBoundParameters.ContainsKey('Output')) { $json; return }

$destination = Local-Path $Output
$stream = [IO.File]::Open($destination, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
try {
    $writer = New-Object IO.StreamWriter($stream, ([Text.UTF8Encoding]::new($false)))
    try { $writer.WriteLine($json) } finally { $writer.Dispose() }
} finally { $stream.Dispose() }
