@echo off
cd /d "%~dp0"
set "EXE=%~dp0otomad_renamer_rs.exe"
set "RELEASE=%~dp0target\release\otomad_renamer_rs.exe"
if not exist "%EXE%" (
    if exist "%RELEASE%" copy /Y "%RELEASE%" "%EXE%" >nul
)
if not exist "%EXE%" (
    echo otomad_renamer_rs.exe がありません。このフォルダで cargo build --release を実行してください。
    pause
    exit /b 1
)
start "" "%EXE%"
