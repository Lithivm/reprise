@echo off
rem Double-click: incremental release build -> update dist\reprise-gui.exe -> launch from repo root.
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\gui.ps1"
if errorlevel 1 (
    echo.
    echo Build or launch failed - see messages above.
    pause
)
