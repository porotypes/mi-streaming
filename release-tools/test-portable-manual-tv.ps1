param(
    [Parameter(Mandatory)] [string]$BundledZip,
    [Parameter(Mandatory)] [string]$BaselineZip,
    [Parameter(Mandatory)] [string]$CandidateZip
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$test = Join-Path ([IO.Path]::GetTempPath()) ([Guid]::NewGuid().ToString('N'))
$unrelated = Join-Path $test 'other directory'
$isolatedLocal = Join-Path $test 'local-appdata'
$emptySdk = Join-Path $test 'empty sdk'
$deps = Join-Path $test 'verified tools'
New-Item -ItemType Directory -Path $unrelated,$isolatedLocal,$emptySdk | Out-Null
$originalEnvironment = @{}
foreach ($name in @('LOCALAPPDATA','ANDROID_HOME','ANDROID_SDK_ROOT','MI_STREAM_STATE_DIR')) {
    $originalEnvironment[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
}
$env:LOCALAPPDATA = $isolatedLocal
$env:ANDROID_HOME = $emptySdk
$env:ANDROID_SDK_ROOT = $emptySdk

function Start-Shim([string]$root, [int]$port, [string]$label) {
    $file = Join-Path $root 'start.cmd'
    # /S strips the outer pair, leaving the quoted batch path for CMD.
    # Check quoting and startup from a directory other than the install root.
    $arguments = '/d /s /c ""{0}" --bind 127.0.0.1 --port {1}"' -f $file,$port
    $log = Join-Path $test "$label-cmd.txt"
    $err = Join-Path $test "$label-cmd.err"
    $cmd = Start-Process -FilePath $env:ComSpec -ArgumentList $arguments -WorkingDirectory $unrelated `
        -RedirectStandardOutput $log -RedirectStandardError $err -PassThru
    try {
        if (!$cmd.WaitForExit(15000)) { throw "$label launcher did not exit" }
        if ($cmd.ExitCode -ne 0) {
            foreach ($path in @($log,$err)) {
                if (Test-Path -LiteralPath $path) { Get-Content -LiteralPath $path | Write-Host }
            }
        }
        return $cmd.ExitCode
    } finally {
        if (!$cmd.HasExited) { $cmd.Kill() }
    }
}

function Get-Desktop([string]$root) {
    $exe = Join-Path $root 'mi-stream-desktop.exe'
    return @(Get-CimInstance Win32_Process -Filter "Name='mi-stream-desktop.exe'" |
        Where-Object { $_.ExecutablePath -ieq $exe })
}

function Expect-Blocked([string]$root, [int]$port, [string]$label) {
    if ((Start-Shim $root $port $label) -ne 2) { throw "${label}: expected launcher exit code 2" }
    if (@(Get-Desktop $root).Count) { throw "Unexpected desktop process for $label" }
    if (!(Select-String -LiteralPath (Join-Path $test "$label-cmd.txt") -SimpleMatch 'START-HERE.txt' -Quiet)) {
        throw "No setup guide in launcher output for $label"
    }
    "PASS ${label}: launcher directs to setup without starting the desktop"
}

function Test-Launch([string]$root, [int]$port, [string]$label, [bool]$adbExpected) {
    $env:MI_STREAM_STATE_DIR = Join-Path $test "state-$label"
    $process = $null
    $hostExe = Join-Path $root 'mi-stream-host.exe'
    $hostId = $null
    try {
        if ((Start-Shim $root $port $label) -ne 0) { throw "$label launcher returned an error" }
        $until = [DateTime]::UtcNow.AddSeconds(45)
        $ready = $false
        do {
            Start-Sleep -Milliseconds 450
            $desktop = @(Get-Desktop $root)
            if ($desktop.Count -gt 1) { throw "Multiple matching desktop processes for $label" }
            if ($desktop.Count -eq 1) {
                $process = Get-Process -Id $desktop[0].ProcessId -ErrorAction SilentlyContinue
                if ($null -ne $process) {
                    $children = @(Get-CimInstance Win32_Process -Filter "ParentProcessId=$($process.Id)")
                    $hostChild = @($children | Where-Object { $_.ExecutablePath -ieq $hostExe })
                    $webview = @($children | Where-Object { $_.Name -ieq 'msedgewebview2.exe' })
                    if ($hostChild.Count -eq 1) { $hostId = $hostChild[0].ProcessId }
                    $ready = ($null -ne $hostId) -and $webview.Count -gt 0 -and $process.MainWindowHandle -ne 0
                }
            }
        } until ($ready -or [DateTime]::UtcNow -ge $until)
        if (!$ready) { throw "$label did not start the desktop window, companion host and WebView2" }

        $panel = (Get-Content -LiteralPath (Join-Path $env:MI_STREAM_STATE_DIR 'panel-url') -Raw).Trim()
        $localPanel = [regex]::Match($panel, '\A(http://127\.0\.0\.1:\d{1,5})/#token=([0-9a-f]{32})\z')
        if (!$localPanel.Success) { throw "Unexpected local panel address for $label" }
        $origin = $localPanel.Groups[1].Value
        # Never print the disposable panel token in the public job log.
        $headers = @{'X-Mi-Token' = $localPanel.Groups[2].Value}
        $status = Invoke-RestMethod -Uri "$origin/api/status" -Headers $headers -TimeoutSec 6
        if ([bool]$status.adb_available -ne $adbExpected -or !$status.apk_available -or
            $status.streaming -or $status.settings.port -ne $port) {
            throw "$label unexpected ADB, APK, stream or forwarded port status"
        }

        if (!$adbExpected) {
            $status.settings.tv_ip = '192.0.2.10'
            $status.settings.pc_ip = '192.0.2.11'
            $settings = $status.settings | ConvertTo-Json -Compress
            Invoke-RestMethod -Uri "$origin/api/settings" -Method Post -Body $settings `
                -ContentType 'application/json' -Headers $headers -TimeoutSec 6 | Out-Null
            $attempt = Invoke-WebRequest -Uri "$origin/api/connect" -Method Post -Body '{}' `
                -ContentType 'application/json' -Headers $headers -TimeoutSec 6 -SkipHttpErrorCheck
            if ($attempt.StatusCode -ne 400 -or ($attempt.Content | ConvertFrom-Json).error -notmatch '缺少 ADB') {
                throw 'Missing ADB did not surface only at automatic setup'
            }
            if ((Invoke-RestMethod -Uri "$origin/api/status" -Headers $headers -TimeoutSec 6).streaming) {
                throw 'An unsuccessful ADB action should not start a stream'
            }
        }

        $process.Refresh()
        if (!$process.CloseMainWindow() -or !$process.WaitForExit(12000)) {
            throw "$label did not close normally"
        }
        if (Get-Process -Id $hostId -ErrorAction SilentlyContinue) {
            throw "Companion host still running after desktop close in $label"
        }
        "PASS ${label}: real launcher, native window, local companion and WebView2; ADB available=$adbExpected"
    } finally {
        # Keep cleanup scoped to this disposable package, not runner-wide.
        foreach ($owned in @(Get-Desktop $root)) {
            Stop-Process -Id $owned.ProcessId -Force -ErrorAction SilentlyContinue
        }
        if ($null -ne $hostId) {
            $ownedHost = Get-CimInstance Win32_Process -Filter "ProcessId=$hostId"
            if ($null -ne $ownedHost -and $ownedHost.ExecutablePath -ieq $hostExe) {
                Stop-Process -Id $hostId -Force -ErrorAction SilentlyContinue
            }
        }
    }
}

try {
    Expand-Archive -LiteralPath $BundledZip -DestinationPath $deps
    $tools = Join-Path $deps 'MiStreaming/tools'
    $baseline = Join-Path $test '原版 启动'
    $candidate = Join-Path $test '新版 启动'
    Expand-Archive -LiteralPath $BaselineZip -DestinationPath $baseline
    Expand-Archive -LiteralPath $CandidateZip -DestinationPath $candidate
    $old = Join-Path $baseline 'MiStreaming'
    $new = Join-Path $candidate 'MiStreaming'
    if (Test-Path -LiteralPath (Join-Path $new 'tools/adb')) { throw 'Candidate unexpectedly bundles ADB' }
    foreach ($asset in @('mi-stream-host.exe','mi-stream-desktop.exe','artifacts/mi-stream-tv-debug.apk')) {
        if ((Get-FileHash -LiteralPath (Join-Path $old $asset)).Hash -cne (Get-FileHash -LiteralPath (Join-Path $new $asset)).Hash) {
            throw "Candidate changed a pinned executable or APK: $asset"
        }
    }

    $env:MI_STREAM_STATE_DIR = Join-Path $test 'state-blocked'
    Expect-Blocked $new 31210 'new-no-ffmpeg'
    Copy-Item -LiteralPath (Join-Path $tools 'ffmpeg') -Destination (Join-Path $old 'tools') -Recurse
    Expect-Blocked $old 31211 'published-ffmpeg-without-adb'
    Copy-Item -LiteralPath (Join-Path $tools 'ffmpeg') -Destination (Join-Path $new 'tools') -Recurse
    $probe = Join-Path $new 'tools/ffmpeg/bin/ffprobe.exe'
    $hiddenProbe = "${probe}.test-hidden"
    Move-Item -LiteralPath $probe -Destination $hiddenProbe
    try { Expect-Blocked $new 31215 'new-ffmpeg-without-ffprobe' }
    finally { Move-Item -LiteralPath $hiddenProbe -Destination $probe }
    Test-Launch $new 31212 'manual-without-adb' $false

    $sdk = Join-Path $test 'Android SDK'
    New-Item -ItemType Directory -Path $sdk | Out-Null
    Copy-Item -LiteralPath (Join-Path $tools 'adb') -Destination (Join-Path $sdk 'platform-tools') -Recurse
    $env:ANDROID_HOME = $sdk
    Test-Launch $new 31213 'adb-from-sdk' $true

    $env:ANDROID_HOME = $emptySdk
    Copy-Item -LiteralPath (Join-Path $tools 'adb') -Destination (Join-Path $new 'tools') -Recurse
    Test-Launch $new 31214 'adb-from-package-folder' $true
} finally {
    foreach ($name in $originalEnvironment.Keys) {
        [Environment]::SetEnvironmentVariable($name, $originalEnvironment[$name], 'Process')
    }
}
