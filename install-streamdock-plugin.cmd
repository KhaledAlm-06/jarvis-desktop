@echo off
setlocal
node "%~dp0scripts\install-streamdock-plugin.mjs" %*
if errorlevel 1 (
  echo.
  echo Failed to install J.A.R.V.I.S. Stream Dock plugin.
  pause
  exit /b 1
)
echo.
echo Done! Open or restart Stream Dock AJAZZ and drag "Wake J.A.R.V.I.S." onto any key.
pause
