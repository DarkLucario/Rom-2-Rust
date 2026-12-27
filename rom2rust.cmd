@echo off
if exist "%~dp0rust\target\release\rom2rust.exe" goto go
echo rom2rust is not built yet. Run: cargo build --release --manifest-path "%~dp0rust\Cargo.toml"
exit /b 1
:go
"%~dp0rust\target\release\rom2rust.exe" %*
exit /b %errorlevel%
