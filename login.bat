@echo off
set /p EMAIL=Apple ID: 
"%~dp0target\debug\reprise.exe" login --email "%EMAIL%"
echo.
echo === login finished ===
pause