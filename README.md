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
- QEMU (`qemu-system-x86_64`) and OVMF UEFI firmware (`OVMF_CODE.fd` / `edk2-x86_64-code.fd`)
- Optional: `cargo-deny` for dependency license/advisory auditing

## Commands

```sh
cargo xtask build       # Build UEFI bootloader & populate target/esp/EFI/BOOT/BOOTX64.EFI
cargo xtask run         # Boot Zeld OS in QEMU with OVMF
cargo xtask qemu-test   # Headless QEMU -smp 4 boot test waiting for ZELD_KERNEL_OK cpus=4 on COM1
cargo xtask check       # Run rustfmt, clippy (-D warnings), unit tests, and cargo-deny (if installed)
```

## License

Dual-licensed under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) at your option.
