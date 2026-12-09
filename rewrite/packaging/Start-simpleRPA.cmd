@echo off
setlocal DisableDelayedExpansion
if not defined SIMPLERPA_ENGINE set "SIMPLERPA_ENGINE=%~dp0simplerpa.exe"
if not defined SIMPLERPA_CONFIG set "SIMPLERPA_CONFIG=%~dp0config\local.json"
for %%I in ("%SIMPLERPA_ENGINE%") do set "SIMPLERPA_ENGINE=%%~fI"
for %%I in ("%SIMPLERPA_CONFIG%") do set "SIMPLERPA_CONFIG=%%~fI"
if not exist "%~dp0simplerpa_console.exe" goto incomplete
if not exist "%~dp0flutter_windows.dll" goto incomplete
if not exist "%~dp0data\app.so" goto incomplete
if not exist "%SIMPLERPA_ENGINE%" goto incomplete
if not exist "%SIMPLERPA_CONFIG%" goto incomplete
if /i "%~1"=="--check-launch" goto check
if not "%~1"=="" goto usage
start "" /d "%~dp0." "%~dp0simplerpa_console.exe"
exit /b %errorlevel%
:check
if not "%~2"=="" goto usage
echo simpleRPA portable launch files OK (not started).
exit /b 0
:incomplete
>&2 echo simpleRPA: Extract the entire ZIP and preserve its files and directories.
exit /b 1
:usage
>&2 echo Usage: %~nx0 [--check-launch]
exit /b 2
