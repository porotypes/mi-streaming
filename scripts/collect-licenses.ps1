[CmdletBinding()]
param([string[]]$CargoOptions = @())
$ErrorActionPreference = 'Stop'
$root = [IO.Path]::GetFullPath((Split-Path $PSScriptRoot -Parent))
$tools = Join-Path $root 'tools'
$destination = [IO.Path]::GetFullPath((Join-Path $tools 'rust-licenses'))
& (Join-Path $PSScriptRoot 'collect-ui-licenses.ps1')
Push-Location $root
try {
    $metadataText = & cargo @CargoOptions metadata --format-version 1 --locked --offline --filter-platform x86_64-pc-windows-msvc | Out-String
    if ($LASTEXITCODE -ne 0) { throw 'Offline cargo metadata failed; build dependencies first.' }
} finally { Pop-Location }
$metadata = $metadataText | ConvertFrom-Json
if (Test-Path -LiteralPath $destination) {
    if ((Resolve-Path -LiteralPath $destination).Path -ine (Join-Path $root 'tools/rust-licenses') -or
        (Get-Item -LiteralPath $destination).Attributes.HasFlag([IO.FileAttributes]::ReparsePoint) -or
        (Get-Item -LiteralPath $tools).Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) {
        throw 'Unsafe generated Rust license directory.'
    }
    Remove-Item -LiteralPath $destination -Recurse -Force
}
New-Item -ItemType Directory -Path $destination -Force | Out-Null
$records = @()
$missing = @()
foreach ($package in ($metadata.packages | Where-Object { $_.source -like 'registry+*' } | Sort-Object name, version)) {
    $source = Split-Path $package.manifest_path -Parent
    $name = "$($package.name)@$($package.version)"
    $target = Join-Path $destination $name
    New-Item -ItemType Directory -Path $target -Force | Out-Null
    $licenses = @(Get-ChildItem -LiteralPath $source -File | Where-Object { $_.Name -match '(?i)(^|[-_.])(licen[cs]e|copying|notice)([-_.]|$)' })
    if ($package.license_file) {
        $extra = [IO.Path]::GetFullPath((Join-Path $source $package.license_file))
        if (-not $extra.StartsWith([IO.Path]::GetFullPath($source) + [IO.Path]::DirectorySeparatorChar, [StringComparison]::OrdinalIgnoreCase)) { throw "Invalid license_file: $name" }
        if (Test-Path -LiteralPath $extra -PathType Leaf) { $licenses += Get-Item -LiteralPath $extra }
    }
    $copied = @()
    foreach ($file in ($licenses | Sort-Object FullName -Unique)) {
        Copy-Item -LiteralPath $file.FullName -Destination (Join-Path $target $file.Name) -Force
        $copied += "$name/$($file.Name)"
    }
    $noticeSource = 'published registry package'
    if ($copied.Count -eq 0) {
        $override = Join-Path $PSScriptRoot "third-party-licenses/$name.LICENSE"
        $provenance = Join-Path $PSScriptRoot "third-party-licenses/$name.source.json"
        $vcsFile = Join-Path $source '.cargo_vcs_info.json'
        if ((Test-Path -LiteralPath $override -PathType Leaf) -and
            (Test-Path -LiteralPath $provenance -PathType Leaf) -and
            (Test-Path -LiteralPath $vcsFile -PathType Leaf)) {
            $evidence = Get-Content -LiteralPath $provenance -Raw | ConvertFrom-Json
            $vcs = Get-Content -LiteralPath $vcsFile -Raw | ConvertFrom-Json
            if ($evidence.package -cne $package.name -or $evidence.version -cne $package.version -or
                $evidence.license -cne $package.license -or $evidence.repository -cne $package.repository -or
                $evidence.published_git_head -cne $vcs.git.sha1 -or $evidence.path_in_vcs -cne $vcs.path_in_vcs -or
                $evidence.notice_sha256 -ine (Get-FileHash -LiteralPath $override -Algorithm SHA256).Hash) {
                throw "Upstream notice provenance does not match published crate: $name"
            }
            Copy-Item -LiteralPath $override -Destination (Join-Path $target 'LICENSE.upstream')
            Copy-Item -LiteralPath $provenance -Destination (Join-Path $target 'notice-source.json')
            $copied += "$name/LICENSE.upstream", "$name/notice-source.json"
            $noticeSource = 'exact published VCS commit; verified upstream override, see notice-source.json'
        } else { $missing += $name }
    }
    $records += [ordered]@{ name = $package.name; version = $package.version; license = $package.license; repository = $package.repository; notice_source = $noticeSource; notices = @($copied) }
}
[ordered]@{
    source = 'cargo metadata --locked --offline --filter-platform x86_64-pc-windows-msvc; registry packages (includes build/proc-macro notices)'
    lock_sha256 = (Get-FileHash -LiteralPath (Join-Path $root 'Cargo.lock') -Algorithm SHA256).Hash.ToLowerInvariant()
    packages = @($records)
    packages_without_notice_file = @($missing)
} | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $destination 'manifest.json') -Encoding UTF8
if ($missing.Count -gt 0) { throw "Rust packages have no notice/license file: $($missing -join ', '). Review before redistribution." }
Write-Host "Rust notices collected: $($records.Count) registry packages -> $destination"
