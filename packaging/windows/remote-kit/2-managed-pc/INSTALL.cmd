@echo off
rem Zerus remote installer: double-click, accept the one administrator prompt,
rem then send back the zerus-remote-<computer>.zip it leaves on the Desktop.
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -Command "Get-ChildItem -LiteralPath '%~dp0' -Recurse -File | Unblock-File"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0installer.ps1" %*
pause
