@echo off
cd /d "%~dp0"
if not exist "dist\main\index.js" (
  call npm run build
)
start "" "%~dp0node_modules\electron\dist\electron.exe" .
