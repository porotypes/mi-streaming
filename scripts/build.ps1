[CmdletBinding()]
param([switch]$SkipAndroid, [switch]$SkipTests, [switch]$SkipFrontend)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    if (-not $SkipFrontend) {
        Push-Location desktop-ui
        try {
            & npm.cmd ci --no-audit --no-fund
            if ($LASTEXITCODE -ne 0) { throw 'PC UI dependencies failed' }
            & npm.cmd run build
            if ($LASTEXITCODE -ne 0) { throw 'PC UI build failed' }
        } finally { Pop-Location }
    }
    if (-not (Test-Path desktop-ui/dist/index.html)) { throw 'Build the PC React UI first' }
    & (Join-Path $PSScriptRoot 'setup-adb.ps1')
    if (-not $SkipTests) {
        & cargo test --workspace --locked
        if ($LASTEXITCODE -ne 0) { throw 'Rust tests failed' }
    }
    & cargo build --workspace --release --locked
    if ($LASTEXITCODE -ne 0) { throw 'Rust build failed' }
    & (Join-Path $PSScriptRoot 'collect-licenses.ps1')
    New-Item -ItemType Directory -Force artifacts | Out-Null
    Copy-Item -LiteralPath target/release/mi-stream-host.exe -Destination artifacts/mi-stream-host.exe
    Copy-Item -LiteralPath target/release/mi-stream-desktop.exe -Destination artifacts/mi-stream-desktop.exe
    if (-not $SkipAndroid) {
        if (-not $env:JAVA_HOME) {
            $jbr = Join-Path $env:ProgramFiles 'Android/Android Studio/jbr'
            if (Test-Path (Join-Path $jbr 'bin/java.exe')) { $env:JAVA_HOME=$jbr }
        }
        if (-not $env:ANDROID_HOME) { $env:ANDROID_HOME=Join-Path $env:LOCALAPPDATA 'Android/Sdk' }
        Push-Location android
        try {
            $tvChecks = @(
                ':app:protocolTest'
                ':app:audioPlayerTest'
                ':app:controlReplyTest'
                ':app:decoderCountersTest'
                ':app:decoderRecoveryTest'
                ':app:wifiLabTest'
                ':app:assembleDebug'
                ':app:lintDebug'
            )
            & ./gradlew.bat --no-daemon @tvChecks
            if ($LASTEXITCODE -ne 0) { throw 'Android build/checks failed' }
        } finally { Pop-Location }
        Copy-Item -LiteralPath android/app/build/outputs/apk/debug/app-debug.apk -Destination artifacts/mi-stream-tv-debug.apk
    }
    Write-Host "Build complete: $root/artifacts"
} finally { Pop-Location }
