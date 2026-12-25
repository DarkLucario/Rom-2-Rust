@echo off
python -I -X utf8 "%~dp0rom2rust.py" %*
exit /b %errorlevel%
