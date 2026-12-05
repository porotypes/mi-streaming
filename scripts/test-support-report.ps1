$ErrorActionPreference = 'Stop'
function Assert($Condition, [string]$Message) { if (!$Condition) { throw $Message } }
function Get-CimInstance($ClassName, $Property, $ErrorAction) {
    if ($ClassName -eq 'Win32_OperatingSystem') { return @{ Version = '10.0.26100'; CSName = 'private-pc' } }
    [pscustomobject]@{ Name = 'NVIDIA GeForce Test'; DriverVersion = '32.0.15.8100'; PNPDeviceID = 'private-device-id' }
}
function Get-NetTCPConnection($State, $ErrorAction) {
    [pscustomobject]@{ LocalPort = 47990; LocalAddress = '192.168.7.7'; OwningProcess = 99999 }
}

$folder = Join-Path ([IO.Path]::GetTempPath()) ('mi-report-test-' + [Guid]::NewGuid())
$root = New-Item -ItemType Directory -Path $folder
try {
    $state = New-Item -ItemType Directory -Path (Join-Path $folder 'profile')
    $null = New-Item -ItemType File -Path (Join-Path $folder 'mi-stream-host.exe')
    $out = Join-Path $folder 'report.json'
    $profile = Join-Path $state.FullName 'desktop.json'
    Set-Content -LiteralPath $profile -Value '{"width":2560,"height":1440,"fps":60,"bitrate_mbps":30,"audio":false,"statsVisible":true,"pc_ip":"192.168.7.7","tv_ip":"192.168.7.8","some_future_secret":"private-secret"}'
    Set-Content -LiteralPath (Join-Path $state.FullName 'token') -Value 'private-token'
    Set-Content -LiteralPath (Join-Path $state.FullName 'desktop-host-00.log') -Value 'private-log'
    $script = Join-Path $PSScriptRoot 'support-report.ps1'
    & $script -PackageRoot $root.FullName -StateDir $state.FullName -Output $out
    $raw = Get-Content -LiteralPath $out -Raw
    $r = $raw | ConvertFrom-Json
    Assert ($r.windows_version -eq '10.0.26100' -and $r.graphics[0].driver_version -eq '32.0.15.8100') 'hardware projection'
    Assert ($r.saved_profile.resolution -eq '2560x1440' -and $r.saved_profile.audio -eq $false) 'profile projection'
    Assert ($r.default_tcp_ports[0].state -eq 'not-listening' -and $r.default_tcp_ports[1].state -eq 'listening') 'port projection'
    Assert ($r.components_at_checked_root.host -and !$r.components_at_checked_root.desktop) 'package inventory'
    Assert ($raw -notmatch 'private-|192\.168|99999|pc_ip|tv_ip|mi-report-test') 'private material must not appear'
    $overwriteRejected = $false
    try { & $script -PackageRoot $root.FullName -StateDir $state.FullName -Output $out }
    catch { $overwriteRejected = $true }
    Assert ($overwriteRejected -and $raw -ceq (Get-Content -LiteralPath $out -Raw)) 'existing report must be preserved'
    Set-Content -LiteralPath $profile -Value '{"invalid":"private-parse-message'
    $bad = (& $script -PackageRoot $root.FullName -StateDir $state.FullName) | ConvertFrom-Json
    Assert ($bad.saved_profile.status -eq 'unreadable') 'malformed config is classified without leaking it'
    Set-Content -LiteralPath $profile -Value '{"width":"2560","height":1440,"fps":"60","bitrate_mbps":"private-injected","audio":"false"}'
    $invalid = (& $script -PackageRoot $root.FullName -StateDir $state.FullName) | ConvertFrom-Json
    Assert ($null -eq $invalid.saved_profile.resolution -and $null -eq $invalid.saved_profile.bitrate_mbps -and $null -eq $invalid.saved_profile.audio) 'unexpected types excluded'
    Remove-Item -LiteralPath $profile
    $missing = (& $script -PackageRoot $root.FullName -StateDir $state.FullName) | ConvertFrom-Json
    Assert ($missing.saved_profile.status -eq 'not-found') 'missing profile classified'
    'Support report checks passed.'
} finally {
    Remove-Item -LiteralPath $folder -Recurse -Force
}
