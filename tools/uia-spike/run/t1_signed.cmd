@echo off
rem T1: signed + uiAccess=true + Program Files. Open the Start menu (Win key) within 5s.
rem The probe window sits at screen center for 120s, on top of the Start menu if it works.
del "%TEMP%\uia_probe_T1-signed.log" 2>nul
start "" "%~dp0uia_probe_B_signed.exe" --tag T1-signed --secs 120 --pos center
timeout /t 3 >nul
type "%TEMP%\uia_probe_T1-signed.log" 2>nul
echo.
echo Now press Win key, then try: hover / click / wheel on the probe window.
echo When done: showlog.cmd T1-signed
pause
