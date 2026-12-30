<div align="center">

# Zeld OS

**An original, clean-room `x86_64` microkernel operating system written in Rust.**

![Rust](https://img.shields.io/badge/Rust-000000?style=for-the-badge&logo=rust&logoColor=white)
![x86_64](https://img.shields.io/badge/Arch-x86__64-00599C?style=for-the-badge)
![UEFI](https://img.shields.io/badge/Boot-UEFI%20GOP-41CD52?style=for-the-badge)
![License](https://img.shields.io/badge/License-MIT%20%2F%20Apache--2.0-blue?style=for-the-badge)

</div>

## What is Zeld OS?

Zeld OS is a from-scratch operating system built in **Rust** with UEFI boot support, a capability-based microkernel, hardware drivers, filesystems, and a **Windows 11-inspired graphical desktop environment**.

It is designed for **OS development research, low-level systems learning, and experimenting with modern microkernel architecture** inside Bochs, QEMU, or VirtualBox.

## Key Features

- **UEFI Boot & Microkernel Core:** 64-bit UEFI bootloader with GOP framebuffer, GDT/IDT, W^X paging, heap allocator, ACPI/APIC, SMP multi-core boot, and scheduler.
- **Ring 3 & Capability IPC:** Isolated user-mode processes communicating via capability-based IPC.
- **Desktop Environment:** 60 Hz compositor, taskbar, Start menu (with ACPI restart/shutdown), draggable windows, file explorer, notepad, and HiDPI cursor.
- **Hardware & Networking:** PCI enumeration, ATA PIO disk driver, AHCI/NVMe/xHCI hardware probes, NE2000 Ethernet, ARP, IPv4, and ICMP ping.
- **Filesystems:** FAT32 read/write/delete support and custom mount-table VFS with `ZeldFS` integrity checking.
- **Binary Compatibility:** Clean-room ELF64 loader (`x86_64`) and minimal PE32/PE32+ Windows ABI prototype.

## Quick Start (Windows)

Run the launcher script to build and test Zeld OS:

```bat
start.bat
```

Or run manually with Cargo:

```bash
cargo xtask check
cargo xtask bochs-test
```

## Documentation

- [DESIGN.md](DESIGN.md) — Architecture & design notes
- [PRODUCT.md](PRODUCT.md) — Product overview
- [zeld_plan.md](zeld_plan.md) — Development roadmap & stage gates

## License

Dual-licensed under [MIT](LICENSE-MIT) and [Apache-2.0](LICENSE-APACHE).
