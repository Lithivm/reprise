@echo off
rem Double-click: fast incremental build (dev) -> update dist\Reprise.exe -> launch from repo root.
rem gui.bat -Release  : optimized release build (slower, see scripts\release.ps1 for formal packaging).
rem gui.bat -Timings  : pass --timings to cargo.
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\gui.ps1" %*
if errorlevel 1 (
    echo.
    echo Build or launch failed - see messages above.
    pause
)
