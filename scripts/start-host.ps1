[CmdletBinding()]
param(
    [int]$Adapter = 0,
    [int]$Monitor = 0,
    [int]$Port = 47990,
    [ValidateSet('auto', 'amf', 'nvenc')][string]$Encoder = 'auto',
    [switch]$Headless,
    [ValidateSet('match', 'keep')][string]$DisplayRefresh = 'match',
    [switch]$KeepAwakeDuringStream
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    $exeName = if ($Headless) { 'mi-stream-host.exe' } else { 'mi-stream-desktop.exe' }
    $exe = Join-Path $root "artifacts/$exeName"
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Run scripts/build.ps1 first' }
    $arguments = @('--adapter', $Adapter, '--monitor', $Monitor, '--port', $Port, '--encoder', $Encoder, '--display-refresh', $DisplayRefresh.ToLowerInvariant())
    if ($KeepAwakeDuringStream) { $arguments += '--keep-awake-during-stream' }
    if ($Headless) {
        & $exe @arguments serve
        if ($LASTEXITCODE -ne 0) { throw 'Host exited with error' }
    } else {
        Start-Process -FilePath $exe -ArgumentList $arguments -WorkingDirectory $root
    }
} finally { Pop-Location }
