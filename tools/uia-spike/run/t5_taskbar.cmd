@echo off
rem T5: same as T1, but use the TASKBAR search box (click it, type a letter).
rem The probe window sits at screen center for 120s, on top of the Start menu if it works.
del "%TEMP%\uia_probe_T5-taskbar.log" 2>nul
start "" "%~dp0uia_probe_B_signed.exe" --tag T5-taskbar --secs 120 --pos center
timeout /t 3 >nul
type "%TEMP%\uia_probe_T5-taskbar.log" 2>nul
echo.
echo Now click the taskbar search box, then try: hover / click / wheel on the probe window.
echo When done: showlog.cmd T5-taskbar
pause
