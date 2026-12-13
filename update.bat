@echo off
setlocal
title AppTabs update
cd /d "%~dp0"

rem Find cargo (PATH first, then the default rustup location).
set "CARGO=cargo"
where cargo >nul 2>&1 || set "CARGO=%USERPROFILE%\.cargo\bin\cargo.exe"

echo Stopping AppTabs (your docked apps go back on screen)...
rem Ask it to quit nicely first so it puts every docked app back.
taskkill /im apptabs.exe >nul 2>&1
rem (AppTabs used to be called AppDock: stop that one too.)
taskkill /im appdock.exe >nul 2>&1
timeout /t 2 /nobreak >nul
taskkill /im apptabs.exe /f >nul 2>&1
taskkill /im appdock.exe /f >nul 2>&1
rem Give Windows a moment to release the .exe.
timeout /t 1 /nobreak >nul

echo Building (release)...
"%CARGO%" build --release
if errorlevel 1 (
    echo.
    echo Build failed - see the errors above. AppTabs was not restarted.
    pause
    exit /b 1
)

echo Starting AppTabs...
start "" "%~dp0target\release\apptabs.exe"
echo Done.
timeout /t 2 /nobreak >nul
