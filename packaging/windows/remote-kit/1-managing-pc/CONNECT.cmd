@echo off
if "%~1"=="" (
  echo Drag the zerus-remote-*.zip report onto this file.
  pause
  exit /b 1
)
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0connect.ps1" -Report %*
pause
