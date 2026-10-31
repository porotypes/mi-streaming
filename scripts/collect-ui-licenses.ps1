[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Split-Path $PSScriptRoot -Parent))
$ui = Join-Path $root 'desktop-ui'
$modules = [IO.Path]::GetFullPath((Join-Path $ui 'node_modules'))
$tools = Join-Path $root 'tools'
$destination = [IO.Path]::GetFullPath((Join-Path $tools 'ui-licenses'))
if (-not (Test-Path -LiteralPath (Join-Path $ui 'package-lock.json'))) { throw 'Missing desktop-ui/package-lock.json.' }
# PowerShell's PSCustomObject JSON parser cannot represent npm's empty root key.
# Rename that key before parsing; the root package is not a third-party module.
$lockText = Get-Content -LiteralPath (Join-Path $ui 'package-lock.json') -Raw
$lock = ($lockText -replace '(?m)^(\s*)""\s*:', '$1"__root_package__":') | ConvertFrom-Json
if (-not $lock.packages) { throw 'A package-lock v2/v3 packages map is required.' }

if (Test-Path -LiteralPath $destination) {
    if ((Resolve-Path -LiteralPath $destination).Path -ine (Join-Path $root 'tools/ui-licenses') -or
        (Get-Item -LiteralPath $destination).Attributes.HasFlag([IO.FileAttributes]::ReparsePoint) -or
        (Get-Item -LiteralPath $tools).Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) {
        throw 'Unsafe generated UI license directory.'
    }
    Remove-Item -LiteralPath $destination -Recurse -Force
}
New-Item -ItemType Directory -Path $destination -Force | Out-Null
$records = @()
$missing = @()
foreach ($entry in ($lock.packages.PSObject.Properties | Sort-Object Name)) {
    if (-not $entry.Name -or $entry.Name -eq '__root_package__' -or $entry.Value.dev -eq $true) { continue }
    $source = [IO.Path]::GetFullPath((Join-Path $ui $entry.Name))
    if (-not $source.StartsWith($modules + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) { throw "Unsafe package-lock path: $($entry.Name)" }
    $manifest = Join-Path $source 'package.json'
    if (-not (Test-Path -LiteralPath $manifest -PathType Leaf)) { continue } # Optional packages not installed for this platform.
    $package = Get-Content -LiteralPath $manifest -Raw | ConvertFrom-Json
    if ($entry.Value.version -and $package.version -ne $entry.Value.version) { throw "Installed version differs from lock: $($package.name)" }
    $name = "$($package.name)@$($package.version)" -replace '[/\\:]', '__'
    $target = Join-Path $destination $name
    New-Item -ItemType Directory -Path $target -Force | Out-Null
    $licenses = @(Get-ChildItem -LiteralPath $source -File | Where-Object { $_.Name -match '(?i)(^|[-_.])(licen[cs]e|copying|notice)([-_.]|$)' })
    $copied = @()
    foreach ($file in $licenses) {
        Copy-Item -LiteralPath $file.FullName -Destination (Join-Path $target $file.Name) -Force
        $copied += "$name/$($file.Name)"
    }
    $noticeSource = 'installed npm package'
    if ($licenses.Count -eq 0) {
        $override = Join-Path $PSScriptRoot "third-party-licenses/$name.LICENSE"
        $provenance = Join-Path $PSScriptRoot "third-party-licenses/$name.source.json"
        if ((Test-Path -LiteralPath $override -PathType Leaf) -and (Test-Path -LiteralPath $provenance -PathType Leaf)) {
            Copy-Item -LiteralPath $override -Destination (Join-Path $target 'LICENSE.upstream')
            Copy-Item -LiteralPath $provenance -Destination (Join-Path $target 'notice-source.json')
            $copied += "$name/LICENSE.upstream", "$name/notice-source.json"
            $noticeSource = 'version-specific upstream notice override; see notice-source.json'
        } else { $missing += "$($package.name)@$($package.version)" }
    }
    $license = if ($package.license -is [string]) { $package.license } else { $package.license | ConvertTo-Json -Compress }
    $records += [ordered]@{ name = $package.name; version = $package.version; license = $license; lock_path = $entry.Name; notice_source = $noticeSource; notices = @($copied) }
}
[ordered]@{
    source = 'desktop-ui/package-lock.json and installed production package files'
    lock_sha256 = (Get-FileHash -LiteralPath (Join-Path $ui 'package-lock.json') -Algorithm SHA256).Hash.ToLowerInvariant()
    packages = @($records)
    packages_without_notice_file = @($missing)
} | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $destination 'manifest.json') -Encoding UTF8
if ($missing.Count -gt 0) { throw "Runtime packages have no top-level notice/license file: $($missing -join ', '). Review before redistribution." }
Write-Host "UI notices collected: $($records.Count) production runtime packages -> $destination"
