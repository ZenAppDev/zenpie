@echo off
setlocal EnableExtensions
set "ROOT=%~dp0"
set "SCRIPT_DIR=%ROOT%scripts"
if not exist "%SCRIPT_DIR%\dev.ps1" set "SCRIPT_DIR=%ROOT%..\scripts"
powershell -NoProfile -ExecutionPolicy Bypass -File "%SCRIPT_DIR%\dev.ps1" %*
exit /b %ERRORLEVEL%
