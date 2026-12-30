@echo off
chcp 65001 >nul 2>&1
setlocal

cd /d "%~dp0"

echo ========================================
echo   Zeld OS - Build and Run Utility
echo ========================================
echo.

where cargo >nul 2>&1
if errorlevel 1 (
    echo [ERROR] Rust/Cargo not found!
    echo Please install the Rust toolchain from https://rustup.rs and restart your terminal.
    echo.
    pause
    exit /b 1
)

cargo clean -p xtask >nul 2>&1
cargo xtask bochs-test

if errorlevel 1 (
    echo.
    echo [ERROR] Build or test failed.
    pause
    exit /b 1
)

endlocal
