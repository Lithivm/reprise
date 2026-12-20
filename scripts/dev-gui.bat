@echo off
rem Double-click: incremental debug build + launch GUI window (seconds after changes).
rem Build prerequisites (GPUI_FXC_PATH + WinLibs mingw64) are set below; see TODO.md stage 8.
setlocal
set "GPUI_FXC_PATH=C:\Program Files (x86)\Windows Kits\10\bin\10.0.18362.0\x64\fxc.exe"
set "PATH=C:\Users\26279\AppData\Local\Microsoft\WinGet\Packages\BrechtSanders.WinLibs.POSIX.UCRT_Microsoft.Winget.Source_8wekyb3d8bbwe\mingw64\bin;%PATH%"
cd /d "%~dp0.."
cargo +stable-x86_64-pc-windows-gnu run -p reprise-gui
if errorlevel 1 (
    echo.
    echo Build or run failed - see messages above.
    pause
)
