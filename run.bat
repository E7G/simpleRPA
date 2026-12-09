@echo off
setlocal DisableDelayedExpansion
cd /d "%~dp0" || exit /b 1
if "%~1"=="" if exist "rewrite\portable\Start-simpleRPA.cmd" goto portable
where pixi.exe >nul 2>&1
if errorlevel 1 goto python
if "%~1"=="" goto default
if /i "%~1"=="--legacy" if "%~2"=="" goto legacy
pixi run start -- %*
exit /b %errorlevel%
:default
pixi run start
exit /b %errorlevel%
:legacy
pixi run start-legacy
exit /b %errorlevel%
:python
python "%~dp0main.py" %*
exit /b %errorlevel%
:portable
"%~dp0rewrite\portable\Start-simpleRPA.cmd"
