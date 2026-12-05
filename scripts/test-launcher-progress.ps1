$ErrorActionPreference = 'Stop'
$csc = Join-Path $env:WINDIR 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
if (-not (Test-Path -LiteralPath $csc)) { throw 'Windows .NET Framework C# compiler is unavailable.' }
$scratch = Join-Path ([IO.Path]::GetTempPath()) ('mi-launcher-tests-' + [guid]::NewGuid().ToString('N'))
[void][IO.Directory]::CreateDirectory($scratch)
try {
    $exe = Join-Path $scratch 'launcher-progress-tests.exe'
    & $csc /nologo /target:exe /platform:x64 /main:LauncherProgressTests "/out:$exe" /reference:System.dll /reference:System.Core.dll /reference:System.Drawing.dll /reference:System.Windows.Forms.dll /reference:System.IO.Compression.dll /reference:System.IO.Compression.FileSystem.dll /reference:System.Web.Extensions.dll (Join-Path $PSScriptRoot 'SingleFileLauncher.cs') (Join-Path $PSScriptRoot 'tests/LauncherProgressTests.cs')
    if ($LASTEXITCODE -ne 0) { throw 'Launcher progress test compilation failed.' }
    & $exe
    if ($LASTEXITCODE -ne 0) { throw 'Launcher progress checks failed.' }
}
finally {
    Remove-Item -LiteralPath $scratch -Recurse -Force
}
