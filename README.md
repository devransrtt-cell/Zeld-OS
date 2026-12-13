# Zeld OS

Zeld OS is an original, clean-room `x86_64` microkernel operating system written in Rust with UEFI boot support.

## Status

Stages 0-3 of [`zeld_plan.md`](zeld_plan.md) plus the Stage 4 disk/network slice are implemented and exercised by automated gates:

| Stage | State | Gate |
|---|---|---|
| 0 Infrastructure | done | `cargo xtask check` (fmt, clippy `-D warnings`, tests, `cargo deny`) |
| 1 UEFI boot + GOP framebuffer | done | headless boot test reaches `ZELD_KERNEL_OK` |
| 2 Kernel core (GDT/IDT, W^X paging, heap, ACPI/APIC, SMP, scheduler) | done | SMP boot on 4 vCPUs via `qemu-test` / `vbox-test` |
| 3 IPC + Ring 3 | done | 100 Ring 3 processes exchange 100 capability IPC messages (`ZELD_STAGE3_OK`), then the desktop renders (`ZELD_DESKTOP_OK`) |
| Chromium browser | not ready | only ARP/IPv4/ICMP ping network support exists; TCP/DNS/TLS/HTTP, JS/HTML engine and browser sandbox are not implemented |
| 4 Drivers v1 | in progress | PCI enumeration (`ZELD_STAGE4_PCI_OK`), ATA PIO disk write/restore proof (`ZELD_STAGE4_DISK_OK`), NE2000 + ARP/ICMP ping to the slirp gateway (`ZELD_STAGE4_PING_OK`); virtio-blk/net/gpu, AHCI, NVMe, xHCI-HID pending |
| 5 Filesystem | done | FAT32 ESP read path + write/delete proof (`ZELD_STAGE5_FAT32_OK`); mount-table VFS with ZeldFS fsck and 4/4 corrupted-image rejection (`ZELD_STAGE5_VFS_OK`) |
| 6 Linux ABI | in progress | real ELF64 x86_64 parser and Ring 3 `INIT.ELF` PT_LOAD loader with `SYS_LOG`/`SYS_EXIT`; dynamic loader, libc and busybox/python/gcc pending | `ZELD_STAGE6_ELF_OK` + `ZELD_STAGE6_EXEC_OK` |
| 7 GUI | done | Windows 11-inspired desktop shell with neutral taskbar, Start menu, titlebars, desktop icons and 100 Hz→60 Hz compositor cadence | `ZELD_STAGE7_COMPOSITOR_OK fps_target=60` + desktop smoke |
| 8 Otonom installer | in progress | ATA inventory + GPT validation + deterministic ESP/Zeld layout (`ZELD_STAGE8_INSTALLER_OK`); checkpoint write/verify/restore (`ZELD_STAGE8_WRITE_OK`); GPT/FAT32/ZeldFS destructive install pending | 36 MiB Bochs disk transaction gate |
| 9 Win ABI | done | clean-room PE32/PE32+ parser, x86_64 section mapper, minimal console/window/GDI ABI surface (`ZELD_STAGE9_*`) | real BOOTX64.EFI parse, 12-page map, Win ABI smoke gate |
| 10 Gerçek donanım | in progress | PCI matrix + AHCI HBA/port probe + NVMe admin-queue bring-up + xHCI capability/reset probe (`ZELD_STAGE10_HW_OK`, `AHCI_SCAN`, `NVME_SCAN`, `XHCI_SCAN`); AHCI/NVMe data-path validation pending | Bochs xHCI: 1 controller, 4 ports, reset_ok=1; AHCI/NVMe devices absent; QEMU blocked by host CFG |

`cargo xtask bochs-test` requires the whole chain: `ZELD_STAGE3_OK`, `ZELD_STAGE4_PCI_OK`, `ZELD_STAGE4_DISK_OK`, `ZELD_STAGE4_PING_OK`, `ZELD_STAGE5_FAT32_OK`, `ZELD_STAGE5_VFS_OK`, `ZELD_STAGE6_ELF_OK`, `ZELD_STAGE6_USER_OK`, `ZELD_STAGE6_EXEC_OK`, `DOSYA_GEZGINI_OK`, `ZELD_STAGE7_COMPOSITOR_OK`, `ZELD_STAGE8_INSTALLER_OK`, `ZELD_STAGE8_WRITE_OK`, `ZELD_STAGE9_PE_OK`, `ZELD_STAGE9_LOADER_OK`, `ZELD_STAGE9_WINABI_OK`, `ZELD_STAGE10_HW_OK`, `ZELD_STAGE10_AHCI_SCAN`, `ZELD_STAGE10_NVME_SCAN`, `ZELD_STAGE10_XHCI_SCAN`, `ZELD_APPS_OK`, `ZELD_DESKTOP_OK`, then `ZELD_KERNEL_OK`.

### Recent work

- **Start menu power actions** — working **Yeniden Baslat** (ACPI reset register, `0xCF9`/8042/triple-fault fallbacks) and **Kapat** (`ACPI S5` through PM1a/PM1b control blocks, VM fallback ports when FADT has no reset register). Each row has hover styling, a vector power glyph, and a unit test.
- **ACPI FADT** (`kernel/src/acpi/fadt.rs`) — validates `FACP`, parses PM1 event/control blocks, PM timer, reset register, and sleep-control registers.
- **PCI enumeration** (`kernel/src/drivers/pci.rs`) — legacy configuration mechanism #1, class counters (storage/network/display), virtio vendor detection.
- **ATA PIO disk gate** (`kernel/src/drivers/ata.rs`) — LBA28 `IDENTIFY`, sector read/write, cache flush; the gate overwrites the last sector with a deterministic pattern, verifies it, then restores the original bytes and verifies the restore.
- **NE2000 Ethernet** (`kernel/src/drivers/ne2k.rs`) — DP8390 remote-DMA transmit/receive ring, internal loopback self-test, polled operation.
- **Network stack** (`kernel/src/net/mod.rs`) — RFC 1071 checksums, Ethernet II, ARP request/reply, IPv4 + ICMP echo request/reply. The boot gate performs a real ping to `10.0.2.2` through Bochs slirp and reports `ZELD_STAGE4_PING_OK target=10.0.2.2 bytes=20 tx=3 rx=3`.
- **Desktop polish** — gradient/frosted taskbar, floating dock pill, tray pill, window title highlight, desktop watermark, new anti-aliased circle outline helper.
- **Not Defteri** — active text editor with keyboard editing, left-click text selection, right-click cut/copy/paste context menu, filename state, 4096-character buffer and FAT32 root save/open terminal commands (`save <name>`, `open <name>`).
- **Not Defteri toolbar** — Not Defteri içinde Aç ve Kaydet buttons, FAT32 `.txt` read/write toolbar actions and titlebar dirty state.
- **Desktop interactions** — no apps open on first boot; left-click app/dock icons, double-click desktop `.txt`/app, right-click desktop/taskbar context menus, taskbar right-click opens system monitor and Start hiding options.
- **Başlat araması** — search text + live app filtering for Terminal, Dosyalar, Not Defteri, Monitor and Hakkında.
- **Dosya Gezgini** (`kernel/src/ui/desktop.rs`) — a fourth pinned desktop app with an amber folder glyph, sidebar sections (Ana Dizin / ESP / Sistem), live ESP tree loaded from the real FAT32 volume at boot (`FAT32::walk_tree`, up to 3 levels: `EFI/`, `EFI/BOOT/BOOTX64.EFI`, `EFI/ZELD/KERNEL.ELF`), row selection, indentation by depth, and a footer entry count. The boot gate reports `DOSYA_GEZGINI_OK esp_root_entries=5`.
- **GPT + FAT32** (`kernel/src/fs/fat32.rs`) — parses the primary GPT, locates the EFI System Partition, mounts the FAT32 BPB, follows cluster chains, parses 8.3 directory entries, and resolves `\EFI\ZELD\KERNEL.ELF` / `\EFI\BOOT\BOOTX64.EFI` from the real ATA disk. The Stage 5 gate validates the ELF/PE headers, reads and digests the whole kernel image, then proves write support by creating a file, reading it back byte-for-byte, deleting it, and confirming it is gone.
- **ZeldFS** (`kernel/src/fs/zeld.rs`) — original read/write filesystem: checksummed superblock, 64-inode table, allocation bitmap, contiguous block runs, 32-byte directory entries, and a full `fsck` pass (geometry, checksums, bitmap/free-count agreement, block ownership, cross-links, directory entry/parent consistency, orphan inodes). The gate runs fsck clean and rejects four corruption injections: bad magic, cleared allocation bit, corrupted inode pointer, and a cross-linked data run.
- **VFS** (`kernel/src/fs/vfs.rs`) — longest-prefix mount table with a `FsBackend` trait, ZeldFS at `/` and the FAT32 ESP at `/esp`. The gate reads `hello.txt` and the kernel ELF through the VFS, compares the ESP bytes against a direct FAT32 read, lists both roots, and reports `ZELD_STAGE5_VFS_OK mounts=2 ... fsck_errors=0 corrupt_detected=4/4`.
- **ELF64 parser** (`kernel/src/user/elf.rs`) — validates ELF magic/class/endianness/type/machine, program-header bounds, `PT_LOAD` file/memory sizes, non-zero addresses, and that the entry point lands inside an executable segment. The Stage 6 gate parses the real kernel ELF from the ESP and reports `ZELD_STAGE6_ELF_OK segments=4 entry=0x... exec=... writable=...`; mapping and the Linux syscall ABI come next.
- **Stage 7 compositor** (`kernel/src/ui/compositor.rs`) — named surface registry, stable IDs, z-order data model, visible/damaged state, 100 Hz APIC→60 Hz compositor cadence, frame/presentation counters and `ZELD_STAGE7_COMPOSITOR_OK fps_target=60` gate.
- **Stage 8 installer planning/write transaction** (`kernel/src/installer.rs`) — real ATA `IDENTIFY` inventory, GPT header validation, 32 MiB ESP + remainder Zeld partition geometry, overflow/overlap rejection, and bounded 512-byte write/read-back/restore proof. Bochs reports ESP 2048..67583 and Zeld 67584..73727 with `ZELD_STAGE8_INSTALLER_OK` plus `ZELD_STAGE8_WRITE_OK`.
- **Stage 10 AHCI/NVMe/xHCI** (`kernel/src/drivers/ahci.rs`, `nvme.rs`, `xhci.rs`) — PCI command bus-master enable, 64-bit MMIO BAR mapping, AHCI enable + SATA/ATAPI signature detection, NVMe ASQ/ACQ allocation + controller-ready wait, and xHCI capability/reset. Bochs validates xHCI `controllers=1 ports=4 version=0x100 reset_ok=1`; AHCI/NVMe return zero because Bochs lacks those devices.
- **Stage 10 hardware matrix** (`kernel/src/drivers/hardware.rs`) — diagnostic PCI classification for ATA/AHCI/NVMe storage, NE2K/e1000/virtio/other networking, UHCI/OHCI/EHCI/xHCI USB and display devices. Unsupported devices are reported rather than claimed. Bochs: `ZELD_STAGE10_HW_OK pci=6 storage=ata network=unknown usb=uhci display=1 virtio=0`.
- **Stage 9 PE loader + Win ABI** (`kernel/src/user/pe.rs`, `kernel/src/user/winabi.rs`) — clean-room MZ/DOS/COFF/optional-header parsing for x86_64 PE32/PE32+, bounds-checked section table, executable entry-point validation, and real `BOOTX64.EFI` gate (`ZELD_STAGE9_PE_OK sections=4 entry_rva=0x6510 pe32_plus=true`).

## Workspace Layout

- `xtask/` — Build automation, QEMU runner, headless serial boot test, and CI checks
- `boot/` — `zeld-boot` UEFI (`x86_64-unknown-uefi`) bootloader with GOP logo rendering and COM1 serial output
- `kernel/` — `zeld-kernel` bare-metal (`x86_64-unknown-none`) microkernel core
- `libs/` — Shared `no_std` libraries (`zeld-abi`, `zeld-ipc`, `zeld-alloc`)
- `drivers/`, `services/`, `compat/`, `desktop/`, `installer/`, `ci/` — Reserved stage directories

## Prerequisites

- Rust nightly toolchain (`rust-toolchain.toml` configures `x86_64-unknown-uefi` and `x86_64-unknown-none`)
- Bochs 3.x (`bochs` with OVMF/`fw_cfg`, e.g. `%LOCALAPPDATA%\zeld-bochs\bochs.exe`), VirtualBox (`VBoxManage`), **or** QEMU (`qemu-system-x86_64`) + OVMF UEFI firmware (`OVMF_CODE.fd` / `edk2-x86_64-code.fd`)
- Optional: `cargo-deny` for dependency license/advisory auditing

> **Windows Note (QEMU TCG / CFG):** On Windows hosts with system-wide Control Flow Guard (CFG) enabled and WHPX disabled, QEMU TCG may terminate with `0xc0000409`. Use Bochs 3.x (`cargo xtask bochs-run` / `cargo xtask bochs-test`), VirtualBox (`cargo xtask vbox-run` / `cargo xtask vbox-test`), or `baslat.bat` (which prefers VirtualBox, then Bochs, then QEMU).

## Quick Start (Windows)

Double-click or run `baslat.bat` from the repository root:

```cmd
baslat.bat
```

It checks for `cargo`, builds `zeld-boot` and `zeld-kernel`, and launches Zeld OS in VirtualBox or Bochs (if installed), falling back to QEMU. On errors, the window stays open with a Turkish diagnostic message.

## Commands

```sh
cargo xtask build       # Build UEFI bootloader & kernel, stage target/esp/EFI/{BOOT/BOOTX64.EFI,ZELD/KERNEL.ELF}
cargo xtask bochs-run   # Build GPT+FAT32 ESP image and boot Zeld OS in Bochs GUI (UEFI/OVMF)
cargo xtask bochs-test  # Headless Bochs UEFI boot test waiting for ZELD_KERNEL_OK cpus=N on COM1
cargo xtask vbox-run    # Build GPT+FAT32 ESP image/VDI and boot Zeld OS in VirtualBox GUI
cargo xtask vbox-test   # Headless VirtualBox UEFI -smp 4 boot test waiting for ZELD_KERNEL_OK cpus=4 on COM1
cargo xtask run         # Boot Zeld OS in QEMU with OVMF
cargo xtask qemu-test   # Headless QEMU -smp 4 boot test waiting for ZELD_KERNEL_OK cpus=4 on COM1
cargo xtask check       # Run rustfmt, clippy (-D warnings), unit tests, and cargo-deny (if installed)
```

## License

Dual-licensed under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) at your option.
