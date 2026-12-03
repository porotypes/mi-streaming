#requires -Version 7.0
[CmdletBinding()]
param(
    [string]$PackageRoot,
    [ValidateSet('auto', 'amf', 'nvenc')][string]$Encoder = 'auto'
)
$ErrorActionPreference = 'Stop'
$workspace = [IO.Path]::GetFullPath((Split-Path $PSScriptRoot -Parent))
$resourceRoot = if ($PackageRoot) { (Resolve-Path -LiteralPath $PackageRoot).Path } else { $workspace }
$binaryDir = if ($PackageRoot) { $resourceRoot } else { Join-Path $workspace 'artifacts' }
$desktopExe = Join-Path $binaryDir 'mi-stream-desktop.exe'
$hostExe = Join-Path $binaryDir 'mi-stream-host.exe'
foreach ($path in @($desktopExe, $hostExe, (Join-Path $resourceRoot 'tools/ffmpeg/bin/ffmpeg.exe'), (Join-Path $resourceRoot 'artifacts/mi-stream-tv-debug.apk'))) {
    if (-not (Test-Path -LiteralPath $path -PathType Leaf)) { throw "Required build artifact missing: $path" }
}
$pythonExe = (Get-Command python -ErrorAction Stop).Source
$testToken = [Guid]::NewGuid().ToString('N')
$runId = [Guid]::NewGuid().ToString('N')
$stateDir = Join-Path $resourceRoot '.mi-streaming'
$null = New-Item -ItemType Directory -Path $stateDir -Force
$outputDir = Join-Path $workspace 'artifacts'
$null = New-Item -ItemType Directory -Path $outputDir -Force
$panelFile = Join-Path $stateDir 'panel-url'
$oldPanel = if (Test-Path -LiteralPath $panelFile) { [IO.File]::ReadAllBytes($panelFile) } else { $null }
$createdReady = [Collections.Generic.List[string]]::new()
$ownedProcesses = [Collections.Generic.List[Diagnostics.Process]]::new()
$http = [Net.Http.HttpClient]::new()
$http.Timeout = [TimeSpan]::FromSeconds(4)
$report = [ordered]@{
    passed = $false
    encoder_requested = $Encoder
    source = 'process/API checks; synthetic HEVC, no TV actions'
    ui_verified = $false
    no_external_browser_visually_verified = $false
}

function Assert-Check([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw $Message }
}
function Start-TestProcess([string]$Executable, [string[]]$Arguments, [hashtable]$EnvironmentOverrides = @{}) {
    $info = [Diagnostics.ProcessStartInfo]::new($Executable)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
    # Deliberately unrelated CWD: desktop must locate its own installed resources.
    $info.WorkingDirectory = [IO.Path]::GetTempPath()
    foreach ($argument in $Arguments) { $info.ArgumentList.Add($argument) }
    $info.Environment['MI_STREAM_TOKEN'] = $testToken
    foreach ($name in $EnvironmentOverrides.Keys) { $info.Environment[$name] = $EnvironmentOverrides[$name] }
    $process = [Diagnostics.Process]::Start($info)
    $ownedProcesses.Add($process)
    return $process
}
function New-TestPorts {
    $first = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $second = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    try {
        $first.Start(); $second.Start()
        return @{ Control = $first.LocalEndpoint.Port; Ui = $second.LocalEndpoint.Port }
    } finally { $first.Stop(); $second.Stop() }
}
function Stop-OwnedProcess([Diagnostics.Process]$Process) {
    if ($null -ne $Process -and -not $Process.HasExited) {
        $Process.Kill()
        if (-not $Process.WaitForExit(5000)) { throw "Test process failed to exit: $($Process.Id)" }
    }
}
function Start-TestDesktop {
    $ports = New-TestPorts
    $before = @(Get-ChildItem -LiteralPath $stateDir -Filter 'desktop-*.ready' -File | ForEach-Object FullName)
    $desktop = Start-TestProcess $desktopExe @('--bind', '127.0.0.1', '--port', "$($ports.Control)", '--ui-port', "$($ports.Ui)", '--test-pattern', '--encoder', $Encoder)
    $deadline = [DateTime]::UtcNow.AddSeconds(35)
    while ([DateTime]::UtcNow -lt $deadline) {
        Assert-Check (-not $desktop.HasExited) 'Desktop exited before host readiness.'
        foreach ($file in (Get-ChildItem -LiteralPath $stateDir -Filter 'desktop-*.ready' -File)) {
            if ($file.FullName -in $before) { continue }
            $url = [IO.File]::ReadAllText($file.FullName)
            if ($url -match "^http://127\.0\.0\.1:$($ports.Ui)/#token=([0-9a-f]{32})$") {
                $apiToken = $Matches[1]
                $createdReady.Add($file.FullName)
                $hostRecord = Get-CimInstance Win32_Process -Filter "ParentProcessId = $($desktop.Id)" | Where-Object { $_.Name -eq 'mi-stream-host.exe' } | Select-Object -First 1
                Assert-Check ($null -ne $hostRecord) 'Desktop-owned host process not found.'
                Assert-Check ($hostRecord.CommandLine -match '--no-browser') 'Desktop did not suppress the browser launcher.'
                $hostProcess = Get-Process -Id $hostRecord.ProcessId
                $ownedProcesses.Add($hostProcess)
                return @{ Desktop = $desktop; Host = $hostProcess; Ports = $ports; Base = "http://127.0.0.1:$($ports.Ui)"; Token = $apiToken }
            }
        }
        Start-Sleep -Milliseconds 100
    }
    throw 'Desktop readiness timed out; inspect the newest .mi-streaming/desktop-host-*.log.'
}
function Invoke-TestApi($Instance, [string]$Path, [string]$Method = 'GET', [switch]$NoAuth, [string]$Origin) {
    $request = [Net.Http.HttpRequestMessage]::new([Net.Http.HttpMethod]::new($Method), "$($Instance.Base)$Path")
    try {
        if (-not $NoAuth) { $request.Headers.Add('X-Mi-Token', $Instance.Token) }
        if ($Origin) { $request.Headers.Add('Origin', $Origin) }
        if ($Method -eq 'POST') { $request.Content = [Net.Http.StringContent]::new('{}') }
        $response = $http.SendAsync($request).GetAwaiter().GetResult()
        try {
            return @{ Code = [int]$response.StatusCode; Body = $response.Content.ReadAsStringAsync().GetAwaiter().GetResult() }
        } finally { $response.Dispose() }
    } finally { $request.Dispose() }
}
function Assert-PortReleased([int]$Port) {
    $socket = [Net.Sockets.TcpClient]::new()
    try {
        try { $socket.Connect('127.0.0.1', $Port) } catch { return }
        throw "Test port remains reachable after shutdown: $Port"
    } finally { $socket.Dispose() }
}

$tcp = $null
$udp = $null
try {
    # Startup + API auth + complete real protocol smoke, without modifying TV settings.
    $instance = Start-TestDesktop
    $status = Invoke-TestApi $instance '/api/status'
    Assert-Check ($status.Code -eq 200) 'Authenticated status request failed.'
    $statusBody = $status.Body | ConvertFrom-Json
    Assert-Check ($statusBody.capture_display.state -eq 'test_pattern') 'Synthetic test must not report a captured desktop display.'
    Assert-Check ($statusBody.adb_available -and $statusBody.apk_available) 'Packaged ADB or TV APK is unavailable.'
    Assert-Check ((Invoke-TestApi $instance '/api/shutdown' 'POST' -NoAuth).Code -eq 401) 'Unauthenticated shutdown was not rejected.'
    Assert-Check ((Invoke-TestApi $instance '/api/shutdown' 'POST' -Origin 'https://example.com').Code -eq 403) 'Foreign-origin shutdown was not rejected.'
    Assert-Check ((Invoke-TestApi $instance '/api/status').Code -eq 200) 'Rejected shutdown terminated the service.'
    $report.startup_from_unrelated_cwd = $true
    $report.host_no_browser_flag = $true
    $report.unauthorized_shutdown_rejected = $true
    $report.foreign_origin_shutdown_rejected = $true
    $packetReport = Join-Path $outputDir "desktop-packets-$runId.json"
    $smoke = Start-TestProcess $pythonExe @((Join-Path $workspace 'scripts/smoke-stream.py'), '--host', '127.0.0.1', '--port', "$($instance.Ports.Control)", '--seconds', '10', '--no-audio', '--strict', '--report', $packetReport)
    Assert-Check ($smoke.WaitForExit(45000)) 'Synthetic packet smoke timed out.'
    Assert-Check ($smoke.ExitCode -eq 0) 'Synthetic packet smoke failed; see desktop-packets report.'
    $report.packet_test = [IO.Path]::GetFileName($packetReport)
    $report.synthetic_1440p60_packets = $true
    Assert-Check ((Invoke-TestApi $instance '/api/shutdown' 'POST').Code -eq 200) 'Authenticated shutdown failed.'
    Assert-Check ($instance.Host.WaitForExit(8000)) 'Host did not exit after authenticated shutdown.'
    # Direct API shutdown intentionally looks like host failure to the desktop;
    # terminate only our test desktop rather than interacting with its error dialog.
    Stop-OwnedProcess $instance.Desktop
    Assert-PortReleased $instance.Ports.Control
    Assert-PortReleased $instance.Ports.Ui
    $report.authenticated_shutdown = $true

    # Keep a real synthetic session active, then kill only the desktop (not its tree).
    # The Windows job must stop both the host and the active FFmpeg descendant.
    $instance = Start-TestDesktop
    $udp = [Net.Sockets.UdpClient]::new(0)
    $udp.Client.ReceiveTimeout = 1000
    $tcp = [Net.Sockets.TcpClient]::new('127.0.0.1', $instance.Ports.Control)
    $wire = $tcp.GetStream()
    $wire.ReadTimeout = 15000
    $start = @{ type = 'start'; token = $testToken; udp_port = $udp.Client.LocalEndPoint.Port; width = 2560; height = 1440; fps = 60; bitrate_mbps = 30; audio = $false } | ConvertTo-Json -Compress
    $bytes = [Text.Encoding]::UTF8.GetBytes($start + "`n")
    $wire.Write($bytes, 0, $bytes.Length)
    $reader = [IO.StreamReader]::new($wire, [Text.Encoding]::UTF8, $false, 1024, $true)
    $started = $reader.ReadLine() | ConvertFrom-Json
    Assert-Check ($started.type -eq 'started') 'Crash-test stream could not start.'
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    $receivedVideo = $false
    while ([DateTime]::UtcNow -lt $deadline -and -not $receivedVideo) {
        $sender = [Net.IPEndPoint]::new([Net.IPAddress]::Any, 0)
        try { $packet = $udp.Receive([ref]$sender) } catch [Net.Sockets.SocketException] { continue }
        $receivedVideo = $packet.Length -gt 40 -and $packet.Length -le 1200 -and [Text.Encoding]::ASCII.GetString($packet, 0, 4) -eq 'MST1' -and $packet[4] -eq 1 -and $packet[5] -eq 1
    }
    Assert-Check $receivedVideo 'Crash test never received synthetic video packets.'
    $encoders = @(Get-CimInstance Win32_Process -Filter "ParentProcessId = $($instance.Host.Id)" | Where-Object { $_.Name -eq 'ffmpeg.exe' } | ForEach-Object { Get-Process -Id $_.ProcessId })
    Assert-Check ($encoders.Count -gt 0) 'No active FFmpeg descendant to exercise job cleanup.'
    foreach ($process in $encoders) { $ownedProcesses.Add($process) }
    Stop-OwnedProcess $instance.Desktop
    Assert-Check ($instance.Host.WaitForExit(8000)) 'Desktop crash left host running.'
    foreach ($process in $encoders) { Assert-Check ($process.WaitForExit(8000)) 'Desktop crash left an encoder running.' }
    Assert-PortReleased $instance.Ports.Control
    Assert-PortReleased $instance.Ports.Ui
    $report.crash_stops_host_and_active_encoder = $true
    $tcp.Dispose(); $tcp = $null
    $udp.Dispose(); $udp = $null

    # A desktop that dies before job assignment never grants its startup gate.
    $gatePath = Join-Path $stateDir "test-$runId.gate"
    Assert-Check (-not (Test-Path -LiteralPath $gatePath)) 'Gate test path unexpectedly exists.'
    $gated = Start-TestProcess $hostExe @('--no-browser') @{ MI_STREAM_DESKTOP_GATE = $gatePath }
    Assert-Check ($gated.WaitForExit(8000)) 'Ungranted startup gate did not time out.'
    Assert-Check ($gated.ExitCode -ne 0) 'Host accepted an ungranted startup gate.'
    $report.missing_startup_gate_exits = $true
    $report.passed = $true
} catch {
    $report.error = $_.Exception.Message
    throw
} finally {
    if ($tcp) { $tcp.Dispose() }
    if ($udp) { $udp.Dispose() }
    # All handles here were captured from this run; never stop processes by name.
    foreach ($process in $ownedProcesses) {
        try { Stop-OwnedProcess $process } catch { Write-Warning $_.Exception.Message }
    }
    foreach ($path in $createdReady) {
        Remove-Item -LiteralPath $path -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath ([IO.Path]::ChangeExtension($path, 'gate')) -Force -ErrorAction SilentlyContinue
    }
    if ($null -ne $oldPanel) { [IO.File]::WriteAllBytes($panelFile, $oldPanel) }
    else { Remove-Item -LiteralPath $panelFile -Force -ErrorAction SilentlyContinue }
    $http.Dispose()
    $report | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $outputDir 'desktop-smoke.json') -Encoding utf8
}
$report | ConvertTo-Json -Depth 5
