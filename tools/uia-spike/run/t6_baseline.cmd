@echo off
rem T6: signed + uiAccess=false baseline. Expect band=1, hidden behind the Start menu.
del "%TEMP%\uia_probe_T6-ua-false.log" 2>nul
start "" "%~dp0uia_probe_D_ua_false_signed.exe" --tag T6-ua-false --secs 60 --pos center
timeout /t 3 >nul
type "%TEMP%\uia_probe_T6-ua-false.log" 2>nul
echo.
echo Now press Win key. The probe should be hidden behind the Start menu.
pause
