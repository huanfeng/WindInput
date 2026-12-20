@echo off
rem Keep this file ASCII-only: cmd parses it in the console code page (GBK on zh-CN),
rem where UTF-8 comment bytes can swallow line breaks and run fragments as commands.
setlocal

if exist "%~dp0wind_input_dev.exe" (
    set "TARGET=%~dp0wind_input_dev.exe"
) else (
    set "TARGET=%~dp0wind_input.exe"
)

if not exist "%TARGET%" (
    echo wind_cli: target not found: %TARGET% 1>&2
    exit /b 127
)

rem No arguments: show top-level help (lists all subcommands).
if "%~1"=="" (
    "%TARGET%" help
    exit /b %errorlevel%
)

rem Known subcommands and help/version flags are passed through as-is.
rem Must match the CLI dispatch in apps\service\src\main.rs (guarded by wind_cli_bat_tests.rs):
rem a missing name falls into the `config` fallback below and fails with an unrelated config error.
for %%s in (config schema dict phrase backup restart theme ui ime sync path system help --help -h --version -V) do (
    if "%~1"=="%%s" goto passthrough
)

rem Anything else: legacy form, prefixed with `config` (e.g. `wind_cli get ui.theme.name`).
"%TARGET%" config %*
exit /b %errorlevel%

:passthrough
"%TARGET%" %*
exit /b %errorlevel%
