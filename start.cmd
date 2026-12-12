@echo off
cd /d "%~dp0"
if not exist "portable\unitune.exe" (
  echo unitune has not been built yet. Double-click build-and-check.cmd first.
  pause
  exit /b 1
)
start "" "portable\unitune.exe" %*
