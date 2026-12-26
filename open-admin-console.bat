@echo off
setlocal
set "TARGET_DIR=%~dp0"
if "%TARGET_DIR:~-1%"=="\" set "TARGET_DIR=%TARGET_DIR:~0,-1%"

where wt.exe >nul 2>&1
if %ERRORLEVEL%==0 (
    powershell -NoProfile -ExecutionPolicy Bypass -Command "$d = $env:TARGET_DIR; Start-Process -FilePath 'wt.exe' -Verb RunAs -ArgumentList ('-d \"' + $d + '\"')"
) else (
    powershell -NoProfile -ExecutionPolicy Bypass -Command "$d = $env:TARGET_DIR; Start-Process -FilePath 'powershell.exe' -Verb RunAs -ArgumentList ('-NoExit -Command \"Set-Location -LiteralPath ''' + $d + '''\"')"
)
endlocal
