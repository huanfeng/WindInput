@echo off
rem T0: unsigned + uiAccess=true. Expect: fails to start (a dialog / error), no window.
del "%TEMP%\uia_probe_T0-unsigned.log" 2>nul
start /wait "" "%~dp0uia_probe_A_unsigned.exe" --tag T0-unsigned --secs 30
echo exit code: %errorlevel%
echo --- log (empty = never started) ---
type "%TEMP%\uia_probe_T0-unsigned.log" 2>nul
pause
