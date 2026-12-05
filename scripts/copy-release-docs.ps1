[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$SourceRoot,
    [Parameter(Mandatory)][string]$DestinationRoot
)
$ErrorActionPreference = 'Stop'
$source = Join-Path $SourceRoot 'docs'
$destination = Join-Path $DestinationRoot 'docs'
$null = New-Item -ItemType Directory -Path $destination
# A supplied PackageRoot may be staged by an older build. Copy only release
# guides, not raw validation notes, arbitrary docs, or any nested directory.
foreach ($name in @('protocol.md', 'audio.md', 'desktop.md')) {
    $path = Join-Path $source $name
    if (Test-Path -LiteralPath $path -PathType Leaf) {
        Copy-Item -LiteralPath $path -Destination (Join-Path $destination $name)
    }
}
