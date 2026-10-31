@echo off
rem T3b: a medium-integrity signed process (same level as the service, uiAccess=false) spawns
rem the uiAccess probe with the service's own spawn flags. Then open the Start menu.
del "%TEMP%\uia_probe_T3b-spawner.log" "%TEMP%\uia_probe_T3b-spawned.log" 2>nul
start "" "%~dp0uia_probe_D_ua_false_signed.exe" --tag T3b-spawner --spawn "%~dp0uia_probe_B_signed.exe" --child-tag T3b-spawned --hold 130
timeout /t 4 >nul
type "%TEMP%\uia_probe_T3b-spawner.log" 2>nul
type "%TEMP%\uia_probe_T3b-spawned.log" 2>nul
echo.
echo Now press Win key; hover / click / wheel on the probe window.
echo When done: showlog.cmd T3b-spawned
pause
