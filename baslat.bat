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

echo [1/2] Zeld OS derleniyor (release - yuksek performans)...
cargo xtask build --release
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
    cargo xtask vbox-run --release
    if errorlevel 1 (
        echo.
        echo [HATA] VirtualBox baslatilamadi. Yukaridaki ciktiyi kontrol edin.
        echo.
        pause
        exit /b 1
    )
    exit /b 0
)

set "BOCHS_EXE="
where bochs.exe >nul 2>&1
if not errorlevel 1 (
    set "BOCHS_EXE=bochs.exe"
) else if exist "%LOCALAPPDATA%\zeld-bochs\bochs.exe" (
    set "BOCHS_EXE=%LOCALAPPDATA%\zeld-bochs\bochs.exe"
) else if exist "C:\Program Files\Bochs-3.1\bochs.exe" (
    set "BOCHS_EXE=C:\Program Files\Bochs-3.1\bochs.exe"
) else if exist "C:\Program Files\Bochs-3.0\bochs.exe" (
    set "BOCHS_EXE=C:\Program Files\Bochs-3.0\bochs.exe"
)

if defined BOCHS_EXE (
    echo [2/2] Bochs bulundu; Zeld OS Bochs uzerinde baslatiliyor...
    cargo xtask bochs-run --release
    if errorlevel 1 (
        echo.
        echo [HATA] Bochs baslatilamadi. Yukaridaki ciktiyi kontrol edin.
        echo.
        pause
        exit /b 1
    )
    exit /b 0
)

echo [2/2] VirtualBox ve Bochs bulunamadi; QEMU ile baslatma deneniyor (cargo xtask run)...
cargo xtask run --release
if errorlevel 1 (
    echo.
    echo [HATA] Zeld OS baslatilamadi.
    echo - Bochs 3.x (UAC gerektirmez): %LOCALAPPDATA%\zeld-bochs\bochs.exe
    echo - VirtualBox kurmak icin: winget install Oracle.VirtualBox
    echo - Windows'ta QEMU TCG 0xc0000409 (CFG) veriyorsa Bochs veya VirtualBox kullanmaniz onerilir.
    echo.
    pause
    exit /b 1
)

exit /b 0
