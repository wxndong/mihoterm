@echo off
setlocal
cd /d "%~dp0" || exit /b 1
where py >nul 2>&1 || (
    echo Install Python 3.10 or newer with the Windows launcher.
    pause
    exit /b 1
)
py -3 -X utf8 -B "%~dp0mihoterm-share" --setup %*
if errorlevel 1 (
    pause
    exit /b 1
)
