[CmdletBinding()]
param(
    [ValidateRange(0, 15)][int]$Monitor = 0,
    [ValidateRange(5, 3600)][double]$Seconds = 180,
    [ValidateRange(1, 240)][int]$Fps = 120,
    [string]$LogPath,
    [string]$StopFile,
    [switch]$CompileOnly
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
if (-not $LogPath) {
    $LogPath = Join-Path $root ('artifacts/latency-pattern-' + [DateTime]::UtcNow.ToString('yyyyMMdd-HHmmss-fff') + '.csv')
}
$LogPath = [IO.Path]::GetFullPath($LogPath)
if (-not $StopFile) { $StopFile = $LogPath + '.stop' }
$StopFile = [IO.Path]::GetFullPath($StopFile)

# Use Windows PowerShell 5.1 (-STA) for the system WinForms references. This
# script compiles only our own diagnostic window, and captures/injects nothing.
Add-Type -ReferencedAssemblies System.Windows.Forms,System.Drawing -TypeDefinition ([IO.File]::ReadAllText((Join-Path $PSScriptRoot 'LatencyPattern.cs')))
if ($CompileOnly) {
    Write-Output ('Compiled. QPC frequency: ' + [Diagnostics.Stopwatch]::Frequency)
    Write-Output ('CRC fixture for 0x0123456789AB: ' + [MiStreaming.Diagnostics.LatencyPattern]::TimestampCrc(0x0123456789AB).ToString('X4'))
    return
}
if ([Threading.Thread]::CurrentThread.ApartmentState -ne [Threading.ApartmentState]::STA) {
    throw 'Run with powershell.exe -NoProfile -STA -File scripts/latency-pattern.ps1 ...'
}
Write-Output 'Temporary fullscreen source stimulus. ESC or the stop file closes it. No screen recording or input injection.'
[MiStreaming.Diagnostics.LatencyPattern]::Run($Monitor, $Seconds, $Fps, $LogPath, $StopFile)
