@echo off
rem usage: showlog.cmd T1-signed   (tag name; no arg lists all logs)
if "%1"=="" (dir /b "%TEMP%\uia_probe_*.log") else type "%TEMP%\uia_probe_%1.log"
pause
