@echo off
cd /d "%~dp0"
echo Close Ryoku before continuing.
pause
powershell -NoProfile -ExecutionPolicy Bypass -File "scripts\build-ryoku.ps1"
if errorlevel 1 (echo. & echo BUILD FAILED - copy the red text above and send it to Claude.) else (start "" "dist\Ryoku\Ryoku.exe")
pause
