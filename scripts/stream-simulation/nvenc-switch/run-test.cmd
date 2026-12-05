@echo off
setlocal DisableDelayedExpansion
set "KIT_DIR=%~dp0"
set "PROBE=%KIT_DIR%nvenc-switch.exe"
if not exist "%PROBE%" goto missing
"%PROBE%" --check-driver
if errorlevel 1 goto failed
powershell.exe -NoProfile -NonInteractive -Command "$ErrorActionPreference='Stop'; $t=[IO.Path]::GetFullPath($env:TEMP); if ([IO.DriveInfo]::new([IO.Path]::GetPathRoot($t)).AvailableFreeSpace -lt 2GB) { throw 'Need 2 GB free on the temporary drive' }"
if errorlevel 1 goto failed
set "KIT_ID=%RANDOM%-%RANDOM%-%RANDOM%-%RANDOM%"
set "KIT_TMP=%TEMP%\mi-nvenc-%KIT_ID%"
mkdir "%KIT_TMP%"
if errorlevel 1 goto failed
set "KIT_RAW=%KIT_TMP%\fixture.nv12"
set "KIT_RUN=%KIT_TMP%\result"
set "KIT_SHA=10b50fb469646289b6d5fb02ad2cd85e7e9eb7cc0acd2c005b90b3389aa5c9ed"
echo Generating a synthetic sample. No screen capture or upload.
"%PROBE%" --make-fixture "%KIT_RAW%"
if errorlevel 1 goto cleanup_failed
powershell.exe -NoProfile -NonInteractive -Command "$ErrorActionPreference='Stop'; if ((Get-FileHash -LiteralPath $env:KIT_RAW -Algorithm SHA256).Hash -ne $env:KIT_SHA) { throw 'Synthetic fixture hash mismatch' }"
if errorlevel 1 goto cleanup_failed
echo Running three NVIDIA HEVC passes...
"%PROBE%" "%KIT_RAW%" "%KIT_RUN%" > "%KIT_TMP%\probe.log" 2>&1
if errorlevel 1 goto show_log_failed
move /Y "%KIT_TMP%\probe.log" "%KIT_RUN%\probe.log" > nul
if errorlevel 1 goto cleanup_failed
copy /Y "%KIT_DIR%build.txt" "%KIT_RUN%\build.txt" > nul
if errorlevel 1 goto cleanup_failed
> "%KIT_RUN%\fixture-sha256.txt" echo %KIT_SHA%
set "SMI=%SystemRoot%\System32\nvidia-smi.exe"
if not exist "%SMI%" set "SMI=%ProgramFiles%\NVIDIA Corporation\NVSMI\nvidia-smi.exe"
if exist "%SMI%" "%SMI%" --query-gpu=name,driver_version --format=csv,noheader > "%KIT_RUN%\gpu-driver.txt"
set "KIT_ZIP=%KIT_DIR%nvenc-result-%KIT_ID%.zip"
powershell.exe -NoProfile -NonInteractive -Command "$ErrorActionPreference='Stop'; if (Test-Path -LiteralPath $env:KIT_ZIP) { throw 'Result ZIP path already exists' }; Compress-Archive -Path (Join-Path $env:KIT_RUN '*') -DestinationPath $env:KIT_ZIP -ErrorAction Stop"
if errorlevel 1 goto cleanup_failed
rmdir /s /q "%KIT_TMP%"
echo Result saved: "%KIT_ZIP%"
echo This program did not send anything. Share the ZIP only if you choose to.
if /i not "%~1"=="--no-pause" pause
exit /b 0

:show_log_failed
type "%KIT_TMP%\probe.log"
:cleanup_failed
rmdir /s /q "%KIT_TMP%"
goto failed
:missing
echo nvenc-switch.exe is missing. Extract the entire kit before running.
:failed
echo Test failed. No completed result ZIP was produced.
if /i not "%~1"=="--no-pause" pause
exit /b 1
