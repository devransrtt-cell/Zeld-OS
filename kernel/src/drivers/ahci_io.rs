//! AHCI native DMA I/O (read/write sector) for the Stage 4 disk gate.
//!
//! Clean-room implementation of the AHCI 1.3 register interface: per-port
//! command list, received-FIS area and command tables live in DMA frames that
//! the host bus adapter reads directly. Commands are issued by writing the port
//! command-issue (`PxCI`) bit and polled to completion (no interrupts).

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
extern crate alloc;

use crate::{
    drivers::pci,
    kprintln,
    mm::{frame, paging},
    sync::IrqSpinLock,
};
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{Ordering, fence};

const PCI_BAR5: u8 = 0x24;
const PCI_BAR6: u8 = 0x28;
const PCI_COMMAND: u8 = 0x04;

const GHC: u64 = 0x04;
const GHC_AE: u32 = 1 << 31;

const PX_CLB: u64 = 0x00;
const PX_CLBU: u64 = 0x04;
const PX_FB: u64 = 0x08;
const PX_FBU: u64 = 0x0C;
const PX_IS: u64 = 0x10;
const PX_IE: u64 = 0x14;
const PX_CMD: u64 = 0x18;
const PX_TFD: u64 = 0x20;
const PX_SIG: u64 = 0x24;
const PX_SSTS: u64 = 0x28;
const PX_SERR: u64 = 0x30;
const PX_CI: u64 = 0x38;

const PX_CMD_ST: u32 = 1 << 0;
const PX_CMD_FRE: u32 = 1 << 4;
const PX_CMD_FR: u32 = 1 << 14;
const PX_CMD_CR: u32 = 1 << 15;

const SSTS_DET_MASK: u32 = 0xF;
const SSTS_DET_PRESENT: u32 = 0x3;
const SSTS_IPM_MASK: u32 = 0xF00;
const SSTS_IPM_ACTIVE: u32 = 0x100;

const SIG_ATA: u32 = 0x0000_0101;

const TFD_ERR: u32 = 1 << 0;
const TFD_DF: u32 = 1 << 5;
const TFD_BSY: u32 = 1 << 7;

const CMD_READ_DMA_EXT: u8 = 0x25;
const CMD_WRITE_DMA_EXT: u8 = 0x35;
const CMD_FLUSH_CACHE_EXT: u8 = 0xEA;

const FIS_TYPE_REG_H2D: u8 = 0x27;
const FIS_REG_H2D_C: u8 = 1 << 7;

const SECTOR_SIZE: usize = 512;
const PAGE: u64 = 4096;
const SLOT: u32 = 0;
const TABLE_STRIDE: u64 = 0x100;

/// Port command-list header (32 bytes), documented in AHCI 1.3 §4.2.1.
#[repr(C, align(128))]
struct CommandHeader {
    /// DW0: CFL(4:0) A(5) W(6) P(7) R(8) B(9) C(10) rsvd(11) PMP(15:12) | PRDTL(31:16)
    flags: u16,
    prdtl: u16,
    /// DW1: physical region descriptor byte count transferred (host-written).
    prdbc: u32,
    /// DW2/DW3: command table base address (128-byte aligned).
    ctba: u32,
    ctbau: u32,
    _rsvd: [u32; 4],
}

/// One physical region descriptor (16 bytes).
#[repr(C, align(16))]
struct PrdtEntry {
    dba: u32,
    dbau: u32,
    _rsvd: u32,
    dbc: u32,
}

/// Command table: CFIS (64 B) + ACMD/reserved (64 B) + PRDT table at offset 0x80.
#[repr(C, align(128))]
struct CommandTable {
    cfis: [u8; 64],
    _reserved: [u8; 64],
    prdt: [PrdtEntry; 8],
}

/// A fully initialised AHCI port plus the DMA frames backing it.
#[derive(Clone, Copy)]
pub struct AhciPort {
    base: u64,
    clb_phys: u64,
    fb_phys: u64,
    ct_phys: u64,
    dma_phys: u64,
}

impl AhciPort {
    fn read32(&self, off: u64) -> u32 {
        unsafe { read_volatile((self.base + off) as *const u32) }
    }

    fn write32(&self, off: u64, val: u32) {
        unsafe {
            write_volatile((self.base + off) as *mut u32, val);
        }
    }

    /// Probes the first AHCI controller with an attached SATA disk and brings
    /// the port up for polled DMA.
    fn probe() -> Option<AhciPort> {
        let mut result: Option<AhciPort> = None;
        pci::for_each(|dev| {
            if result.is_some() {
                return;
            }
            if dev.class != pci::CLASS_MASS_STORAGE || dev.subclass != 6 || dev.prog_if != 1 {
                return;
            }
            let low = unsafe { pci::config_read32(dev.bus, dev.device, dev.function, PCI_BAR5) };
            let high = unsafe { pci::config_read32(dev.bus, dev.device, dev.function, PCI_BAR6) };
            if low & 1 != 0 || low & 0xFFFF_FFF0 == 0 {
                return;
            }
            let phys = (u64::from(high) << 32) | u64::from(low & 0xFFFF_FFF0);
            let Some(base) = paging::map_mmio_page(phys) else {
                return;
            };

            // Enable memory decoding + bus mastering and AHCI mode.
            let command =
                unsafe { pci::config_read32(dev.bus, dev.device, dev.function, PCI_COMMAND) };
            unsafe {
                pci::config_write32(
                    dev.bus,
                    dev.device,
                    dev.function,
                    PCI_COMMAND,
                    command | 0x06,
                );
                let ghc = read_volatile((base + GHC) as *const u32);
                write_volatile((base + GHC) as *mut u32, ghc | GHC_AE);
            }

            let pi = unsafe { read_volatile((base + 0x0C) as *const u32) };
            for index in 0..32u32 {
                if pi & (1 << index) == 0 {
                    continue;
                }
                let port_base = base + 0x100 + u64::from(index) * 0x80;
                let ssts = unsafe { read_volatile((port_base + PX_SSTS) as *const u32) };
                let sig = unsafe { read_volatile((port_base + PX_SIG) as *const u32) };
                if ssts & SSTS_DET_MASK != SSTS_DET_PRESENT
                    || ssts & SSTS_IPM_MASK != SSTS_IPM_ACTIVE
                    || sig != SIG_ATA
                {
                    continue;
                }

                let (Some(clb_phys), Some(fb_phys), Some(ct_phys), Some(dma_phys)) = (
                    paging::alloc_dma_pages(1),
                    paging::alloc_dma_pages(1),
                    paging::alloc_dma_pages(1),
                    paging::alloc_dma_pages(1),
                ) else {
                    continue;
                };
                let port = AhciPort {
                    base: port_base,
                    clb_phys,
                    fb_phys,
                    ct_phys,
                    dma_phys,
                };
                port.init_registers();
                if port.start() {
                    result = Some(port);
                } else {
                    port.stop();
                }
                return;
            }
        });
        result
    }

    /// Zeroes the command list / FIS / command-table frames and programs the
    /// port registers while the port is halted.
    fn init_registers(&self) {
        let hhdm = frame::hhdm_offset();
        // The command list is 1 KiB, the received-FIS area 256 B; zero whole pages.
        unsafe {
            ((self.clb_phys + hhdm) as *mut u8).write_bytes(0, PAGE as usize);
            ((self.fb_phys + hhdm) as *mut u8).write_bytes(0, PAGE as usize);
            ((self.ct_phys + hhdm) as *mut u8).write_bytes(0, PAGE as usize);
        }

        // The port must be fully stopped before CLB/FB are reprogrammed.
        self.stop();

        self.write32(PX_CLB, self.clb_phys as u32);
        self.write32(PX_CLBU, (self.clb_phys >> 32) as u32);
        self.write32(PX_FB, self.fb_phys as u32);
        self.write32(PX_FBU, (self.fb_phys >> 32) as u32);
        self.write32(PX_IS, u32::MAX);
        self.write32(PX_SERR, u32::MAX);
        // Polled operation: keep the port interrupt line quiet.
        self.write32(PX_IE, 0);
    }

    /// Starts the port (FRE then ST) and waits for the device to become ready.
    fn start(&self) -> bool {
        let cmd = self.read32(PX_CMD);
        self.write32(PX_CMD, cmd | PX_CMD_FRE);
        for _ in 0..200_000 {
            if self.read32(PX_CMD) & PX_CMD_FR == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        self.write32(PX_CMD, cmd | PX_CMD_FRE | PX_CMD_ST);
        for _ in 0..200_000 {
            let cmd_now = self.read32(PX_CMD);
            if cmd_now & PX_CMD_CR == 0 && cmd_now & PX_CMD_FR == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        // Device ready == BSY cleared.
        for _ in 0..200_000 {
            if self.read32(PX_TFD) & TFD_BSY == 0 {
                return true;
            }
            core::hint::spin_loop();
        }
        false
    }

    /// Halts the engine (ST then FRE) and waits for the HBA to acknowledge.
    fn stop(&self) {
        let cmd = self.read32(PX_CMD);
        self.write32(PX_CMD, cmd & !PX_CMD_ST);
        for _ in 0..200_000 {
            if self.read32(PX_CMD) & PX_CMD_CR == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        let cmd = self.read32(PX_CMD);
        self.write32(PX_CMD, cmd & !PX_CMD_FRE);
        for _ in 0..200_000 {
            if self.read32(PX_CMD) & PX_CMD_FR == 0 {
                break;
            }
            core::hint::spin_loop();
        }
    }

    /// Issues a single command (optionally with one PRDT entry) and polls the
    /// command-issue bit until the HBA retires it.
    ///
    /// `dma` is `(physical_address, byte_count)` for data commands.
    fn issue(&self, fis: &[u8; 64], is_write: bool, dma: Option<(u64, u32)>) -> Result<(), ()> {
        // Wait for BSY to clear before touching the command slot.
        for _ in 0..200_000 {
            if self.read32(PX_TFD) & TFD_BSY == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        self.write32(PX_IS, u32::MAX);
        self.write32(PX_SERR, u32::MAX);

        let hhdm = frame::hhdm_offset();
        let ct_phys = self.ct_phys + TABLE_STRIDE * u64::from(SLOT);
        let ct = (ct_phys + hhdm) as *mut CommandTable;
        let hdr = (self.clb_phys + hhdm + u64::from(SLOT) * 32) as *mut CommandHeader;

        let prdt_len = if let Some((phys, bytes)) = dma {
            let entry = PrdtEntry {
                dba: phys as u32,
                dbau: (phys >> 32) as u32,
                _rsvd: 0,
                // DBC = byte count - 1; bit 31 = interrupt on completion.
                dbc: 0x8000_0000 | (bytes.clamp(1, 0x0040_0000) - 1),
            };
            // SAFETY: `ct` points at the zeroed command-table frame owned by this port.
            unsafe { (*ct).prdt[0] = entry };
            1u16
        } else {
            0u16
        };

        // SAFETY: `ct`/`hdr` point into DMA frames owned by this port and the
        // port has been halted, so no concurrent HBA access can observe a torn
        // write.
        unsafe {
            core::ptr::copy_nonoverlapping(fis.as_ptr(), (*ct).cfis.as_mut_ptr(), 64);
            let flags: u16 = 5u16 | if is_write { 1 << 6 } else { 0 };
            (*hdr).flags = flags;
            (*hdr).prdtl = prdt_len;
            (*hdr).prdbc = 0;
            (*hdr).ctba = ct_phys as u32;
            (*hdr).ctbau = (ct_phys >> 32) as u32;
        }
        // Ensure the header/table are visible before ringing the doorbell.
        fence(Ordering::SeqCst);

        self.write32(PX_CI, 1 << SLOT);

        for _ in 0..2_000_000 {
            if self.read32(PX_CI) & (1 << SLOT) == 0 {
                let tfd = self.read32(PX_TFD);
                let is = self.read32(PX_IS);
                self.write32(PX_IS, u32::MAX);
                // Task-file error or interface fatal error => failed command.
                if tfd & (TFD_ERR | TFD_DF) != 0 || is & 0x4000_0000 != 0 {
                    return Err(());
                }
                return Ok(());
            }
            core::hint::spin_loop();
        }

        let is = self.read32(PX_IS);
        let tfd = self.read32(PX_TFD);
        kprintln!(
            "[zeld-kernel] AHCI issue timeout: IS={:#x} TFD={:#x} CI={:#x}",
            is,
            tfd,
            self.read32(PX_CI)
        );
        Err(())
    }

    fn read_sector_into(&self, lba: u64, out: &mut [u8; SECTOR_SIZE]) -> Result<(), ()> {
        let phys = self.dma_phys;
        let mut fis = [0u8; 64];
        build_rw_fis(&mut fis, CMD_READ_DMA_EXT, lba, 1);
        self.issue(&fis, false, Some((phys, SECTOR_SIZE as u32)))?;
        let virt = phys + frame::hhdm_offset();
        unsafe {
            core::ptr::copy_nonoverlapping(virt as *const u8, out.as_mut_ptr(), SECTOR_SIZE);
        }
        Ok(())
    }

    fn write_sector_from(&self, lba: u64, data: &[u8; SECTOR_SIZE]) -> Result<(), ()> {
        let phys = self.dma_phys;
        let virt = phys + frame::hhdm_offset();
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), virt as *mut u8, SECTOR_SIZE);
        }
        let mut fis = [0u8; 64];
        build_rw_fis(&mut fis, CMD_WRITE_DMA_EXT, lba, 1);
        self.issue(&fis, true, Some((phys, SECTOR_SIZE as u32)))
    }

    fn flush(&self) -> Result<(), ()> {
        let mut fis = [0u8; 64];
        build_rw_fis(&mut fis, CMD_FLUSH_CACHE_EXT, 0, 0);
        // Non-data command: no DMA direction, no PRDT.
        self.issue(&fis, false, None)
    }
}

/// Builds a Register Host-to-Device FIS for an LBA48 DMA command.
fn build_rw_fis(out: &mut [u8; 64], command: u8, lba: u64, count: u16) {
    out.fill(0);
    out[0] = FIS_TYPE_REG_H2D;
    out[1] = FIS_REG_H2D_C | 0x80;
    out[2] = command;
    out[4] = lba as u8;
    out[5] = (lba >> 8) as u8;
    out[6] = (lba >> 16) as u8;
    // Device register: LBA mode (bit 6). LBA[27:24] follows in byte 8 for LBA48.
    out[7] = 0x40;
    out[8] = (lba >> 24) as u8;
    out[9] = (lba >> 32) as u8;
    out[10] = (lba >> 40) as u8;
    out[12] = count as u8;
    out[13] = (count >> 8) as u8;
}

static PORT: IrqSpinLock<Option<AhciPort>> = IrqSpinLock::new(None);

fn ensure_port() -> Option<AhciPort> {
    let mut guard = PORT.lock();
    if let Some(port) = *guard {
        return Some(port);
    }
    let port = AhciPort::probe()?;
    *guard = Some(port);
    Some(port)
}

fn invalidate_port() {
    let mut guard = PORT.lock();
    if let Some(port) = *guard {
        port.stop();
    }
    *guard = None;
}

/// Reads one 512-byte sector through AHCI DMA.
#[allow(clippy::result_unit_err)]
pub fn read_sector(lba: u32, out: &mut [u8]) -> Result<(), ()> {
    if out.len() != SECTOR_SIZE {
        return Err(());
    }
    let port = ensure_port().ok_or(())?;
    let mut buf = [0u8; SECTOR_SIZE];
    match port.read_sector_into(u64::from(lba), &mut buf) {
        Ok(()) => {
            out.copy_from_slice(&buf);
            Ok(())
        }
        Err(()) => {
            invalidate_port();
            Err(())
        }
    }
}

/// Writes one 512-byte sector through AHCI DMA and flushes the cache.
#[allow(clippy::result_unit_err)]
pub fn write_sector(lba: u32, data: &[u8]) -> Result<(), ()> {
    if data.len() != SECTOR_SIZE {
        return Err(());
    }
    let port = ensure_port().ok_or(())?;
    let mut buf = [0u8; SECTOR_SIZE];
    buf.copy_from_slice(data);
    match port.write_sector_from(u64::from(lba), &buf) {
        Ok(()) => {
            port.flush().ok();
            Ok(())
        }
        Err(()) => {
            invalidate_port();
            Err(())
        }
    }
}

fn read_gpt_last_lba() -> Result<(u32, u32), super::ata::AtaError> {
    let mut gpt = [0u8; SECTOR_SIZE];
    read_sector(1, &mut gpt).map_err(|()| super::ata::AtaError::DeviceFault)?;
    if &gpt[0..8] != b"EFI PART" {
        return Err(super::ata::AtaError::DeviceFault);
    }
    let alternate = u64::from_le_bytes(gpt[32..40].try_into().unwrap_or([0; 8]));
    let last_usable = u64::from_le_bytes(gpt[48..56].try_into().unwrap_or([0; 8]));
    let total_sectors = alternate
        .checked_add(1)
        .filter(|v| *v <= u64::from(u32::MAX))
        .ok_or(super::ata::AtaError::DeviceFault)?;
    let tested = if last_usable != 0 {
        last_usable
    } else {
        alternate.saturating_sub(1)
    };
    Ok((tested.min(u64::from(u32::MAX)) as u32, total_sectors as u32))
}

/// Reads, overwrites, verifies, then restores the last usable disk sector via
/// AHCI DMA, proving the full driver->HBA->device->driver path.
pub fn run_disk_gate_ahci() -> Result<super::ata::DiskGateReport, super::ata::AtaError> {
    use super::ata::{AtaError, DiskGateReport};

    if ensure_port().is_none() {
        return Err(AtaError::NoDrive);
    }

    let (tested_lba, total_sectors) = read_gpt_last_lba()?;

    let mut original = [0u8; SECTOR_SIZE];
    read_sector(tested_lba, &mut original).map_err(|()| AtaError::DeviceFault)?;

    let mut pattern = [0u8; SECTOR_SIZE];
    for (i, byte) in pattern.iter_mut().enumerate() {
        *byte = (i as u8).wrapping_mul(31).wrapping_add(0xA5);
    }
    write_sector(tested_lba, &pattern).map_err(|()| AtaError::DeviceFault)?;

    let mut readback = [0u8; SECTOR_SIZE];
    read_sector(tested_lba, &mut readback).map_err(|()| AtaError::DeviceFault)?;
    let write_verified = readback == pattern;

    write_sector(tested_lba, &original).map_err(|()| AtaError::DeviceFault)?;
    read_sector(tested_lba, &mut readback).map_err(|()| AtaError::DeviceFault)?;
    let restore_verified = readback == original;

    if !write_verified || !restore_verified {
        return Err(AtaError::DeviceFault);
    }

    Ok(DiskGateReport {
        model: alloc::string::String::from("ahci-sata"),
        lba28_sectors: total_sectors,
        tested_lba,
        write_verified,
        restore_verified,
    })
}
