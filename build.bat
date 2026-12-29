@echo off
rem Double-click: fast incremental build (dev) -> update dist\Reprise.exe -> launch from repo root.
rem build.bat -Release  : optimized release build (slower, see scripts\release.ps1 for formal packaging).
rem build.bat -Timings  : pass --timings to cargo.
rem build.bat -NoLaunch : build and package only, do not start the GUI.
setlocal
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\build.ps1" %*
if errorlevel 1 (
    echo.
    echo Build or launch failed - see messages above.
    pause
)
