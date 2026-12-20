@echo off
rem Double-click: release build + copy exe to dist/ (exe embeds R icon via build.rs/winres).
setlocal
set "GPUI_FXC_PATH=C:\Program Files (x86)\Windows Kits\10\bin\10.0.18362.0\x64\fxc.exe"
set "PATH=C:\Users\26279\AppData\Local\Microsoft\WinGet\Packages\BrechtSanders.WinLibs.POSIX.UCRT_Microsoft.Winget.Source_8wekyb3d8bbwe\mingw64\bin;%PATH%"
cd /d "%~dp0.."
cargo +stable-x86_64-pc-windows-gnu build --release -p reprise-gui
if errorlevel 1 (
    echo.
    echo Release build failed - see messages above.
    pause
    exit /b 1
)
if not exist dist mkdir dist
copy /y target\release\reprise-gui.exe dist\reprise-gui.exe >nul
echo Packaged: dist\reprise-gui.exe
pause
