@echo off
rem Shows this site in the browser, on Windows. Double-click it.
rem The first start downloads what is needed. After that it works offline.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0start.ps1" %*
set "code=%errorlevel%"
if not "%code%"=="0" if not defined CI pause
exit /b %code%
