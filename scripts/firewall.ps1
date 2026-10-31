[CmdletBinding()]
param([int]$Port=47990, [switch]$Remove)
$ErrorActionPreference='Stop'
$root=Split-Path $PSScriptRoot -Parent
$name='Mi Streaming LAN Control'
if ($Remove) { Get-NetFirewallRule -DisplayName $name -ErrorAction SilentlyContinue | Remove-NetFirewallRule; exit }
$exe=(Resolve-Path (Join-Path $root 'artifacts/mi-stream-host.exe')).Path
Get-NetFirewallRule -DisplayName $name -ErrorAction SilentlyContinue | Remove-NetFirewallRule
New-NetFirewallRule -DisplayName $name -Direction Inbound -Action Allow -Program $exe -Protocol TCP -LocalPort $Port -RemoteAddress LocalSubnet -Profile Private | Out-Null
Write-Host "Allowed TCP $Port for this host executable, private network + local subnet only."
