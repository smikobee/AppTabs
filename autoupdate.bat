@echo off
rem Starts AppTabs auto-update: rebuilds and restarts AppTabs whenever its
rem code changes. Leave the window open; close it to stop watching.
cd /d "%~dp0"
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0autoupdate.ps1"
pause
