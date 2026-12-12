# Zeld OS

Zeld OS is an original, clean-room `x86_64` microkernel operating system written in Rust with UEFI boot support.

## Workspace Layout

- `xtask/` — Build automation, QEMU runner, headless serial boot test, and CI checks
- `boot/` — `zeld-boot` UEFI (`x86_64-unknown-uefi`) bootloader with GOP logo rendering and COM1 serial output
- `kernel/` — `zeld-kernel` bare-metal (`x86_64-unknown-none`) microkernel core
- `libs/` — Shared `no_std` libraries (`zeld-abi`, `zeld-ipc`, `zeld-alloc`)
- `drivers/`, `services/`, `compat/`, `desktop/`, `installer/`, `ci/` — Reserved stage directories

## Prerequisites

- Rust nightly toolchain (`rust-toolchain.toml` configures `x86_64-unknown-uefi` and `x86_64-unknown-none`)
- VirtualBox (`VBoxManage`) **or** QEMU (`qemu-system-x86_64`) + OVMF UEFI firmware (`OVMF_CODE.fd` / `edk2-x86_64-code.fd`)
- Optional: `cargo-deny` for dependency license/advisory auditing

> **Windows Note (QEMU TCG / CFG):** On Windows hosts with system-wide Control Flow Guard (CFG) enabled and WHPX disabled, QEMU TCG may terminate with `0xc0000409`. Use VirtualBox (`cargo xtask vbox-run` / `cargo xtask vbox-test`) or `baslat.bat` (which automatically prefers VirtualBox when installed).

## Quick Start (Windows)

Double-click or run `baslat.bat` from the repository root:

```cmd
baslat.bat
```

It checks for `cargo`, builds `zeld-boot` and `zeld-kernel`, and launches Zeld OS in VirtualBox (if installed) or falls back to QEMU. On errors, the window stays open with a Turkish diagnostic message.

## Commands

```sh
cargo xtask build       # Build UEFI bootloader & kernel, stage target/esp/EFI/{BOOT/BOOTX64.EFI,ZELD/KERNEL.ELF}
cargo xtask vbox-run    # Build GPT+FAT32 ESP image/VDI and boot Zeld OS in VirtualBox GUI
cargo xtask vbox-test   # Headless VirtualBox UEFI -smp 4 boot test waiting for ZELD_KERNEL_OK cpus=4 on COM1
cargo xtask run         # Boot Zeld OS in QEMU with OVMF
cargo xtask qemu-test   # Headless QEMU -smp 4 boot test waiting for ZELD_KERNEL_OK cpus=4 on COM1
cargo xtask check       # Run rustfmt, clippy (-D warnings), unit tests, and cargo-deny (if installed)
```

## License

Dual-licensed under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) at your option.
