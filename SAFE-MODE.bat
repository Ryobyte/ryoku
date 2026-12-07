@echo off
cd /d "%~dp0"
if exist "dist\Ryoku-old\Ryoku.exe" (start "" "dist\Ryoku-old\Ryoku.exe") else (echo The old Ryoku is not here. & pause)
