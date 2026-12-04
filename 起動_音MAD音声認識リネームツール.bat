@echo off
cd /d "%~dp0"
if not exist "target\release\otomad_renamer_rs.exe" (
    echo release ビルドがありません。このフォルダで cargo build --release を実行してください。
    pause
    exit /b 1
)
start "" "%~dp0target\release\otomad_renamer_rs.exe"
