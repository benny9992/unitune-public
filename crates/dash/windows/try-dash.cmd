@echo off
rem Try the unitune dash on this PC. Drag a CAN dump from the car onto
rem this file, or double-click it and pick one. It plays the dump on the
rem dash in an 800x480 window, over and over, with a pretend GPS drive.
rem Change screens with the < and > buttons at the bottom, the arrow keys,
rem or a mouse swipe from the window's edge.
rem car.dbc, the DBC unitune uses for the car, must sit beside this file.
cd /d "%~dp0"
if not exist car.dbc goto nodbc
set "DUMP=%~1"
if not "%DUMP%"=="" goto play
echo Pick the CAN dump to play.
for /f "usebackq delims=" %%F in (`powershell -NoProfile -STA -Command "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; $d.Title = 'Pick a CAN dump to play on the dash'; $d.Filter = 'CAN dumps|*.log;*.gz;*.txt|All files|*.*'; [void]$d.ShowDialog(); $d.FileName"`) do set "DUMP=%%F"
if "%DUMP%"=="" goto nodump
:play
unitune-dash.exe --window --replay "%DUMP%" --loop --dbc car.dbc --gps pretend --data dash-data
if errorlevel 1 pause
exit /b
:nodump
echo No dump picked. Drag a CAN dump onto try-dash.cmd, or double-click it and pick one.
pause
exit /b 1
:nodbc
echo Put car.dbc, the DBC unitune uses for the car, beside try-dash.cmd first.
pause
exit /b 1
