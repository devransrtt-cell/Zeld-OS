@echo off
chcp 65001 >nul 2>&1
setlocal

echo ========================================
echo   Zeld OS - Derleme ve Baslatma Araci
echo ========================================
echo.

where cargo >nul 2>&1
if errorlevel 1 (
    echo [HATA] Rust/Cargo bulunamadi!
    echo Lutfen https://rustup.rs adresinden Rust toolchain kurun ve terminali yeniden baslatin.
    echo.
    pause
    exit /b 1
)

echo [1/2] Zeld OS derleniyor (cargo xtask build)...
cargo xtask build
if errorlevel 1 (
    echo.
    echo [HATA] Derleme basarisiz oldu. Yukaridaki hata mesajlarini inceleyin.
    echo.
    pause
    exit /b 1
)

set "VBOX_EXE="
where VBoxManage.exe >nul 2>&1
if not errorlevel 1 (
    set "VBOX_EXE=VBoxManage.exe"
) else if exist "C:\Program Files\Oracle\VirtualBox\VBoxManage.exe" (
    set "VBOX_EXE=C:\Program Files\Oracle\VirtualBox\VBoxManage.exe"
) else if exist "C:\Program Files (x86)\Oracle\VirtualBox\VBoxManage.exe" (
    set "VBOX_EXE=C:\Program Files (x86)\Oracle\VirtualBox\VBoxManage.exe"
)

if defined VBOX_EXE (
    echo [2/2] VirtualBox bulundu; Zeld OS VirtualBox uzerinde baslatiliyor...
    cargo xtask vbox-run
    if errorlevel 1 (
        echo.
        echo [HATA] VirtualBox baslatilamadi. Yukaridaki ciktiyi kontrol edin.
        echo.
        pause
        exit /b 1
    )
    exit /b 0
)

echo [2/2] VirtualBox bulunamadi; QEMU ile baslatma deneniyor (cargo xtask run)...
cargo xtask run
if errorlevel 1 (
    echo.
    echo [HATA] Zeld OS baslatilamadi.
    echo - VirtualBox kurmak icin: winget install Oracle.VirtualBox
    echo - Windows'ta QEMU TCG 0xc0000409 (CFG) veriyorsa VirtualBox kullanmaniz onerilir.
    echo.
    pause
    exit /b 1
)

exit /b 0
