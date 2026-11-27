@echo off
rem Double-click while "launch.cmd trace dump" is running: the game writes the
rem ray-tracing data it holds on the card to _victory-logs\dump (about 2 GB,
rem a few seconds later; once per run). Game-derived data: keep it out of the repo.
set "D=%~dp0_victory-logs\dump"
if not exist "%D%" ( echo No dump folder: start the game with "launch.cmd trace dump" first. & pause & exit /b 1 )
type nul > "%D%\go"
echo Dump requested. Keep playing for a few seconds; the files appear in:
echo %D%
timeout /t 5 >nul
