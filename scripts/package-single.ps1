[CmdletBinding()]
param([string]$PackageRoot)
$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Split-Path $PSScriptRoot -Parent))
if (-not $PackageRoot) {
    & (Join-Path $PSScriptRoot 'package.ps1') -Force -DirectoryOnly
    $PackageRoot = Join-Path $root 'artifacts/MiStreaming'
}
$PackageRoot = (Resolve-Path -LiteralPath $PackageRoot).Path
foreach ($name in @('mi-stream-desktop.exe', 'mi-stream-host.exe', 'manifest.json', 'artifacts/mi-stream-tv-debug.apk')) {
    if (-not (Test-Path -LiteralPath (Join-Path $PackageRoot $name) -PathType Leaf)) { throw "Incomplete package: $name" }
}
& (Join-Path $PSScriptRoot 'setup-webview2.ps1')
$build = Join-Path $root ('artifacts/single-file-build-' + [Guid]::NewGuid().ToString('N'))
$payload = Join-Path $build 'payload'
$null = New-Item -ItemType Directory -Path $payload
foreach ($name in @('mi-stream-desktop.exe', 'mi-stream-host.exe', 'LICENSE', 'THIRD_PARTY.md', 'README.md')) {
    Copy-Item -LiteralPath (Join-Path $PackageRoot $name) -Destination (Join-Path $payload $name)
}
Copy-Item -LiteralPath (Join-Path $PackageRoot 'docs') -Destination (Join-Path $payload 'docs') -Recurse
$null = New-Item -ItemType Directory -Path (Join-Path $payload 'tools')
foreach ($name in @('ffmpeg', 'adb', 'rust-licenses', 'ui-licenses')) {
    Copy-Item -LiteralPath (Join-Path $PackageRoot "tools/$name") -Destination (Join-Path $payload "tools/$name") -Recurse
}
$null = New-Item -ItemType Directory -Path (Join-Path $payload 'artifacts')
Copy-Item -LiteralPath (Join-Path $PackageRoot 'artifacts/mi-stream-tv-debug.apk') -Destination (Join-Path $payload 'artifacts/mi-stream-tv-debug.apk')
Copy-Item -LiteralPath (Join-Path $root 'tools/webview2') -Destination (Join-Path $payload 'tools/webview2') -Recurse
@'
Mi Streaming — single-file Windows x64 edition

Distribute only MiStreaming.exe. Double-click it; no manual extraction,
WebView2/VC++ installation, Rust, Node, JDK or Android SDK is required.
Windows 10/11 x64 and a compatible AMD/NVIDIA graphics driver are required.
Components are unpacked automatically under %LOCALAPPDATA%\MiStreaming\packages.
Settings, pairing token and WebView data are stored in %LOCALAPPDATA%\MiStreaming\state.
Replacing the EXE preserves those settings. No saved user settings are bundled.
First TV connection still requires the TV to authorize that computer's ADB key.
If the TV stops connecting after an upgrade or move, see the read-only
listener and Windows Firewall checks in docs/desktop.md.
See THIRD_PARTY.md and tools/webview2/MICROSOFT-WEBVIEW2-LICENSE.html for notices.
Microsoft SmartScreen defaults remain enabled; see the accompanying privacy notice.
'@ | Set-Content -LiteralPath (Join-Path $payload 'START-HERE.txt') -Encoding UTF8
$files = @(Get-ChildItem -LiteralPath $payload -Recurse -File | Sort-Object FullName | ForEach-Object {
    if ($_.Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) { throw 'Payload must not contain reparse points.' }
    [ordered]@{ path = $_.FullName.Substring($payload.Length + 1).Replace('\', '/'); size = $_.Length; sha256 = (Get-FileHash -LiteralPath $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant() }
})
[ordered]@{ package = 'MiStreaming'; format = 1; files = $files } | ConvertTo-Json -Depth 5 |
    Set-Content -LiteralPath (Join-Path $payload 'manifest.json') -Encoding UTF8
$zip = Join-Path $build 'payload.zip'
Add-Type -AssemblyName System.IO.Compression.FileSystem
# Fixed ZIP dates also accommodate licenses with timestamps before ZIP's 1980 epoch.
$archive = [IO.Compression.ZipFile]::Open($zip, [IO.Compression.ZipArchiveMode]::Create)
try {
    foreach ($file in (Get-ChildItem -LiteralPath $payload -Recurse -File | Sort-Object FullName)) {
        $relative = $file.FullName.Substring($payload.Length + 1).Replace('\', '/')
        $entry = $archive.CreateEntry($relative, [IO.Compression.CompressionLevel]::Optimal)
        $entry.LastWriteTime = [DateTimeOffset]::new(2026, 10, 31, 0, 0, 0, [TimeSpan]::Zero)
        $input = [IO.File]::OpenRead($file.FullName)
        $output = $entry.Open()
        try { $input.CopyTo($output) } finally { $output.Dispose(); $input.Dispose() }
    }
} finally { $archive.Dispose() }
$csc = Join-Path $env:WINDIR 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
if (-not (Test-Path -LiteralPath $csc)) { throw 'Windows .NET Framework C# compiler is unavailable.' }
$built = Join-Path $build 'MiStreaming.exe'
& $csc /nologo /target:winexe /platform:x64 /optimize+ "/out:$built" "/resource:$zip,MiStreaming.Payload.zip" "/win32manifest:$(Join-Path $PSScriptRoot 'SingleFileLauncher.manifest')" /reference:System.dll /reference:System.Core.dll /reference:System.Drawing.dll /reference:System.Windows.Forms.dll /reference:System.IO.Compression.dll /reference:System.IO.Compression.FileSystem.dll /reference:System.Web.Extensions.dll (Join-Path $PSScriptRoot 'SingleFileLauncher.cs')
if ($LASTEXITCODE -ne 0) { throw 'Single-file launcher compilation failed.' }
$destination = Join-Path $root 'artifacts/MiStreaming.exe'
Copy-Item -LiteralPath $built -Destination $destination -Force
[ordered]@{ file = 'MiStreaming.exe'; size = (Get-Item -LiteralPath $destination).Length; sha256 = (Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash.ToLowerInvariant(); payload_sha256 = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant(); files = $files.Count; webview2 = '156.0.4314.58'; state = '%LOCALAPPDATA%/MiStreaming/state' } |
    ConvertTo-Json | Set-Content -LiteralPath (Join-Path $root 'artifacts/single-file-manifest.json') -Encoding UTF8
Write-Host "Single-file app ready: $destination"
