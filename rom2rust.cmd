@echo off
if not exist "%~dp0rust\target\release\rom2rust.exe" goto old
"%~dp0rust\target\release\rom2rust.exe" %*
exit /b %errorlevel%
:old
python -I -X utf8 "%~dp0rom2rust.py" %*
exit /b %errorlevel%
