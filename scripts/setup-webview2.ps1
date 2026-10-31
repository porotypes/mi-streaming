[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Split-Path $PSScriptRoot -Parent))
$version = '156.0.4314.58'
$sha256 = '857dcfd6f7035508a29645fa2978c3a6a841f220df77cc366d318894e19f4792'
$name = "Microsoft.WebView2.FixedVersionRuntime.$version.x64"
$url = "https://msedge.sf.dl.delivery.mp.microsoft.com/filestreamingservice/files/b7919cc9-680d-4253-bf32-732988e68aa6/$name.cab"
$downloads = Join-Path $root 'tools/webview2-download'
$runtime = Join-Path $root 'tools/webview2'
$cab = Join-Path $downloads "$name.cab"
$null = New-Item -ItemType Directory -Force -Path $downloads
if (-not (Test-Path -LiteralPath $cab -PathType Leaf)) {
    & curl.exe --fail --location --retry 2 --output ($cab + '.part') $url
    if ($LASTEXITCODE -ne 0) { throw 'Download of the Microsoft WebView2 cabinet failed.' }
    if ((Get-FileHash -LiteralPath ($cab + '.part') -Algorithm SHA256).Hash -ine $sha256) { throw 'WebView2 download SHA256 mismatch.' }
    Move-Item -LiteralPath ($cab + '.part') -Destination $cab
}
if ((Get-FileHash -LiteralPath $cab -Algorithm SHA256).Hash -ine $sha256) { throw 'WebView2 cabinet SHA256 mismatch.' }

# Always expand the hash-verified CAB again. A matching signed main EXE alone
# cannot prove that a previously unpacked runtime's DLL/resource files are intact.
& {
    $stage = Join-Path $downloads ('extract-' + [Guid]::NewGuid().ToString('N'))
    $null = New-Item -ItemType Directory -Path $stage
    & expand.exe $cab '-F:*' $stage | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'WebView2 cabinet extraction failed.' }
    $extracted = Join-Path $stage $name
    if (-not (Test-Path -LiteralPath (Join-Path $extracted 'msedgewebview2.exe'))) { throw 'WebView2 cabinet layout is unexpected.' }
    # The source is a newly created, verified workspace child; no user directory is moved.
    if (-not ([IO.Path]::GetFullPath($extracted)).StartsWith($downloads + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) { throw 'Unsafe WebView2 staging path.' }
    if (Test-Path -LiteralPath $runtime) {
        $expected = [IO.Path]::GetFullPath((Join-Path $root 'tools/webview2'))
        if ((Resolve-Path -LiteralPath $runtime).Path -ine $expected -or
            (Get-Item -LiteralPath $runtime).Attributes.HasFlag([IO.FileAttributes]::ReparsePoint) -or
            (Get-Item -LiteralPath (Join-Path $root 'tools')).Attributes.HasFlag([IO.FileAttributes]::ReparsePoint) -or
            @(Get-ChildItem -LiteralPath $runtime -Recurse -Force | Where-Object { $_.Attributes.HasFlag([IO.FileAttributes]::ReparsePoint) }).Count -gt 0) {
            throw 'Refusing to replace a WebView2 directory outside the verified workspace location.'
        }
        Remove-Item -LiteralPath $runtime -Recurse -Force
    }
    Move-Item -LiteralPath $extracted -Destination $runtime
    Remove-Item -LiteralPath $stage # now empty; never recursively remove another cache
}
$exe = Join-Path $runtime 'msedgewebview2.exe'
if ((Get-Item -LiteralPath $runtime).Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) { throw 'WebView2 directory must not be a reparse point.' }
$signature = Get-AuthenticodeSignature -LiteralPath $exe
if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation') { throw 'WebView2 executable Microsoft signature verification failed.' }
if ((Get-Item -LiteralPath $exe).VersionInfo.ProductVersion -notlike "$version*") { throw 'WebView2 runtime version mismatch.' }

$eulaSource = Join-Path $downloads 'fixed-version-eula.json'
if (-not (Test-Path -LiteralPath $eulaSource)) {
    Invoke-RestMethod -Uri 'https://developer.microsoft.com/microsoft-edge/api/eula/webview2?locale=en-us&fixed=true' |
        ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $eulaSource -Encoding UTF8
}
$eula = Get-Content -LiteralPath $eulaSource -Raw | ConvertFrom-Json
if (-not $eula.fixedHtml -or $eula.fixedHtml -notmatch 'MICROSOFT SOFTWARE LICENSE TERMS') { throw 'Missing Fixed Version WebView2 license.' }
('<!doctype html><html lang="en"><meta charset="utf-8"><title>Microsoft WebView2 License</title>' + $eula.fixedHtml + '</html>') |
    Set-Content -LiteralPath (Join-Path $runtime 'MICROSOFT-WEBVIEW2-LICENSE.html') -Encoding UTF8
@'
Microsoft Edge WebView2 Fixed Version Runtime is distributed with Mi Streaming
under the accompanying Microsoft license. Microsoft retains its rights in this
component. The component's terms and protections also apply to end users.
Microsoft Defender SmartScreen remains at its default setting. It may collect
and send information about the user and use of the software to Microsoft.
Microsoft Privacy Statement: https://privacy.microsoft.com/privacystatement
Fixed Runtime updates are delivered with new Mi Streaming builds.
'@ | Set-Content -LiteralPath (Join-Path $runtime 'DISTRIBUTION-NOTICE.txt') -Encoding UTF8
[ordered]@{
    version = $version; architecture = 'x64'; source = $url; cabinet_sha256 = $sha256
    signer = $signature.SignerCertificate.Subject
    license_source = 'https://developer.microsoft.com/microsoft-edge/api/eula/webview2?locale=en-us&fixed=true'
} | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $runtime 'distribution-source.json') -Encoding UTF8
Write-Host "Verified Microsoft WebView2 Fixed Runtime $version x64: $runtime"
