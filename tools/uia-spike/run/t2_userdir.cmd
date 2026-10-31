@echo off
rem T2: signed + uiAccess=true but NOT in a trusted dir (%USERPROFILE%\uia_spike_C).
del "%TEMP%\uia_probe_T2-userdir.log" 2>nul
start /wait "" "%USERPROFILE%\uia_spike_C\uia_probe_C_userdir.exe" --tag T2-userdir --secs 15 --pos center
echo exit code: %errorlevel%
type "%TEMP%\uia_probe_T2-userdir.log" 2>nul
pause
