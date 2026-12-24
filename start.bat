@echo off
cd /d "%~dp0"
setlocal enabledelayedexpansion

:getid
if exist "id" goto build
echo.
echo === First Time Setup ===
set /p uid="Enter your Discord User ID: "
if "!uid!"=="" (
    echo User ID cannot be empty.
    goto getid
)
echo !uid!> id
echo.
echo Setup complete!

:build
if exist "spotify-lyrics-rpc.exe" goto startapp
if not exist "%USERPROFILE%\.cargo\bin\cargo.exe" goto checkcargo
set "PATH=%USERPROFILE%\.cargo\bin;%PATH%"

:checkcargo
where cargo >nul 2>nul
if %ERRORLEVEL% neq 0 (
    echo Rust/Cargo not found. Install it from https://rustup.rs
    pause
    exit /b 1
)
echo Building...
call cargo build --release
if errorlevel 1 (
    echo Build failed.
    pause
    exit /b 1
)
copy /y "target\release\spotify-lyrics-rpc.exe" "spotify-lyrics-rpc.exe" >nul

:startapp
echo.
echo Starting...
start "" "spotify-lyrics-rpc.exe"
echo You can close this window now. Exit the app by right-clicking the icon in the system tray.
timeout /t 3 /nobreak >nul
