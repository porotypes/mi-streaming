[CmdletBinding()]
param([string]$PackageRoot, [switch]$KeepScratch)
$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Split-Path $PSScriptRoot -Parent))
function Assert-PlainDirectory([string]$Path) {
    $item = Get-Item -LiteralPath $Path -Force
    if (-not $item.PSIsContainer -or $item.Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) {
        throw "Not a plain directory: $Path"
    }
}

function Remove-SingleFileScratch([string]$Parent, [string]$Path, [string]$Owner) {
    if ([IO.Path]::GetDirectoryName($Path) -cne $Parent -or
        [IO.Path]::GetFileName($Path) -cnotmatch '^single-file-build-[0-9a-f]{32}$') {
        throw "Not a single-file build directory under $Parent"
    }
    Assert-PlainDirectory $Parent
    Assert-PlainDirectory $Path
    $marker = Join-Path $Path '.scratch-owner'
    $markerInfo = Get-Item -LiteralPath $marker -Force
    if ($markerInfo.PSIsContainer -or $markerInfo.Attributes.HasFlag([IO.FileAttributes]::ReparsePoint) -or
        [IO.File]::ReadAllText($marker) -cne $Owner) {
        throw 'Scratch ownership could not be verified.'
    }

    # Enumerate one level at a time; a junction, symlink or other reparse
    # point stops cleanup before any part of the tree is removed.
    $pending = [Collections.Generic.Stack[string]]::new()
    $pending.Push($Path)
    while ($pending.Count -gt 0) {
        $directory = $pending.Pop()
        Assert-PlainDirectory $directory
        foreach ($entry in ([IO.DirectoryInfo]::new($directory)).EnumerateFileSystemInfos()) {
            if ($entry.Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) {
                throw "Scratch contains a reparse point: $($entry.FullName)"
            }
            if ($entry.Attributes.HasFlag([IO.FileAttributes]::Directory)) {
                $pending.Push($entry.FullName)
            }
        }
    }
    # Unlike recursive provider traversal, .NET's recursive delete does not
    # follow child reparse points. Recheck the root before invoking it.
    Assert-PlainDirectory $Parent
    Assert-PlainDirectory $Path
    [IO.Directory]::Delete($Path, $true)
}

if (-not $PackageRoot) {
    & (Join-Path $PSScriptRoot 'package.ps1') -Force -DirectoryOnly
    $PackageRoot = Join-Path $root 'artifacts/MiStreaming'
}
$PackageRoot = (Resolve-Path -LiteralPath $PackageRoot).Path
foreach ($name in @('mi-stream-desktop.exe', 'mi-stream-host.exe', 'manifest.json', 'artifacts/mi-stream-tv-debug.apk')) {
    if (-not (Test-Path -LiteralPath (Join-Path $PackageRoot $name) -PathType Leaf)) { throw "Incomplete package: $name" }
}
if (-not (Test-Path -LiteralPath (Join-Path $PackageRoot 'docs') -PathType Container)) {
    throw 'Incomplete package: docs'
}
& (Join-Path $PSScriptRoot 'setup-webview2.ps1')
$artifacts = Join-Path $root 'artifacts'
if (-not (Test-Path -LiteralPath $artifacts)) {
    $null = New-Item -ItemType Directory -Path $artifacts
}
Assert-PlainDirectory $artifacts
$build = Join-Path $artifacts ('single-file-build-' + [Guid]::NewGuid().ToString('N'))
$owner = [Guid]::NewGuid().ToString('N')
$created = $false
try {
    # No -Force: a pre-existing directory does not belong to this invocation.
    $null = New-Item -ItemType Directory -Path $build
    $created = $true
    [IO.File]::WriteAllText((Join-Path $build '.scratch-owner'), $owner)
    $payload = Join-Path $build 'payload'
    $null = New-Item -ItemType Directory -Path $payload
    foreach ($name in @('mi-stream-desktop.exe', 'mi-stream-host.exe', 'LICENSE', 'THIRD_PARTY.md', 'README.md')) {
        Copy-Item -LiteralPath (Join-Path $PackageRoot $name) -Destination (Join-Path $payload $name)
    }
    & (Join-Path $PSScriptRoot 'copy-release-docs.ps1') -SourceRoot $PackageRoot -DestinationRoot $payload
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
            try {
                $output = $entry.Open()
                try { $input.CopyTo($output) } finally { $output.Dispose() }
            } finally { $input.Dispose() }
        }
    } finally { $archive.Dispose() }
    $csc = Join-Path $env:WINDIR 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
    if (-not (Test-Path -LiteralPath $csc)) { throw 'Windows .NET Framework C# compiler is unavailable.' }
    $built = Join-Path $build 'MiStreaming.exe'
    & $csc /nologo /target:winexe /platform:x64 /optimize+ "/out:$built" "/resource:$zip,MiStreaming.Payload.zip" "/win32manifest:$(Join-Path $PSScriptRoot 'SingleFileLauncher.manifest')" /reference:System.dll /reference:System.Core.dll /reference:System.Drawing.dll /reference:System.Windows.Forms.dll /reference:System.IO.Compression.dll /reference:System.IO.Compression.FileSystem.dll /reference:System.Web.Extensions.dll (Join-Path $PSScriptRoot 'SingleFileLauncher.cs')
    if ($LASTEXITCODE -ne 0) { throw 'Single-file launcher compilation failed.' }
    $destination = Join-Path $artifacts 'MiStreaming.exe'
    Copy-Item -LiteralPath $built -Destination $destination -Force
    [ordered]@{ file = 'MiStreaming.exe'; size = (Get-Item -LiteralPath $destination).Length; sha256 = (Get-FileHash -LiteralPath $destination -Algorithm SHA256).Hash.ToLowerInvariant(); payload_sha256 = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLowerInvariant(); files = $files.Count; webview2 = '156.0.4314.58'; state = '%LOCALAPPDATA%/MiStreaming/state' } |
        ConvertTo-Json | Set-Content -LiteralPath (Join-Path $artifacts 'single-file-manifest.json') -Encoding UTF8
    Write-Host "Single-file app ready: $destination"
} finally {
    if ($created) {
        if ($KeepScratch) {
            Write-Host "Retained single-file build scratch: $build"
        } else {
            try {
                Remove-SingleFileScratch $artifacts $build $owner
            } catch {
                Write-Warning "Could not remove single-file build scratch at ${build}: $($_.Exception.Message)" -WarningAction Continue
            }
        }
    }
}
