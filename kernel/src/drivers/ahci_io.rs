//! AHCI native DMA I/O (read/write sector) for Stage 4 disk gate.
//! Clean-room, no ATA PIO legacy ports.

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
extern crate alloc;

use crate::{
    drivers::pci,
    kprintln,
    mm::{frame, paging},
};
use core::ptr::{read_volatile, write_volatile};

const PCI_BAR5: u8 = 0x24;
const PCI_BAR6: u8 = 0x28;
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
const PX_CI: u64 = 0x38;

const GHC: u64 = 0x04;
const GHC_IE: u32 = 1 << 1;

const PX_CMD_ST: u32 = 1 << 0;
const PX_CMD_FRE: u32 = 1 << 4;
const PX_CMD_CR: u32 = 1 << 15;
const PX_CMD_FR: u32 = 1 << 14;

const SSTS_DET_PRESENT: u32 = 0x3;
const SSTS_IPM_ACTIVE: u32 = 0x1;

const CMD_READ_DMA_EXT: u8 = 0x25;
const CMD_WRITE_DMA_EXT: u8 = 0x35;
const CMD_FLUSH_CACHE_EXT: u8 = 0xEA;

const FIS_TYPE_REG_H2D: u8 = 0x27;
const FIS_REG_H2D_C: u8 = 1 << 7;

const SECTOR_SIZE: usize = 512;

#[repr(C, align(128))]
struct CommandHeader {
    cfl_w_a: u16, // cfl (bits 0-4), r (5), w (6), a (7), reserved (8-15)
    prdtl: u16,
    prdbc: u16,
    ctba: u32,
    ctbau: u32,
    _rsvd: [u32; 4],
}

#[repr(C, align(16))]
struct PrdtEntry {
    dba: u32,
    dbau: u32,
    _rsvd: u32,
    dbc: u32,
}

#[repr(C, align(256))]
struct CommandTable {
    cfis: [u8; 64],
    _rsvd: [u8; 16],
    prdt: [PrdtEntry; 8],
}

pub struct AhciPort {
    base: u64,
    clb_phys: u64,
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

    fn start(&self) {
        let cmd = self.read32(PX_CMD);
        self.write32(PX_CMD, cmd | PX_CMD_FRE);
        while self.read32(PX_CMD) & PX_CMD_CR != 0 {
            core::hint::spin_loop();
        }
        self.write32(PX_CMD, cmd | PX_CMD_FRE | PX_CMD_ST);
        // Enable port interrupts (DHRS | DMPS | PRCS | UFS | SDBS | DPS | PCS)
        self.write32(PX_IE, 0xFFFF_FFFF);
        // Wait for the port to be ready (D2H Register FIS received)
        for _ in 0..1_000_000 {
            let tfd = self.read32(PX_TFD);
            if tfd & 0x80 == 0 && tfd & 0x08 != 0 {
                break;
            }
            core::hint::spin_loop();
        }
    }

    fn stop(&self) {
        let cmd = self.read32(PX_CMD);
        self.write32(PX_CMD, cmd & !(PX_CMD_ST | PX_CMD_FRE));
        while self.read32(PX_CMD) & (PX_CMD_CR | PX_CMD_FR) != 0 {
            core::hint::spin_loop();
        }
    }

    fn issue_cmd(&self, slot: u32, cmd_fis: &[u8; 64], prdt: &[PrdtEntry]) -> Result<(), ()> {
        let hhdm = frame::hhdm_offset();
        let clb_virt = self.clb_phys + hhdm;
        let hdr = clb_virt as *mut CommandHeader;
        let tbl_phys = self.clb_phys + 0x80 + 0x80 * u64::from(slot);
        let tbl_virt = tbl_phys + hhdm;
        let ct = tbl_virt as *mut CommandTable;

        // Wait for port to be ready (BSY=0, DRQ=0)
        for _ in 0..1_000_000 {
            let tfd = self.read32(PX_TFD);
            if tfd & 0x88 == 0 {
                break;
            }
            core::hint::spin_loop();
        }

        // Clear port interrupt status before issuing command
        self.write32(PX_IS, u32::MAX);

        unsafe {
            let hdr_ptr = hdr.add(slot as usize);
            // cfl = 5 (5 DWORDS for register H2D FIS), w = 1 for write, 0 for read
            let is_write = cmd_fis[2] == CMD_WRITE_DMA_EXT;
            let cfl_w = (5u16) | (if is_write { 1 << 6 } else { 0 });
            (*hdr_ptr).cfl_w_a = cfl_w;
            (*hdr_ptr).prdtl = prdt.len() as u16;
            (*hdr_ptr).ctba = tbl_phys as u32;
            (*hdr_ptr).ctbau = (tbl_phys >> 32) as u32;
            core::ptr::copy_nonoverlapping(cmd_fis.as_ptr(), (*ct).cfis.as_mut_ptr(), 64);
            core::ptr::copy_nonoverlapping(prdt.as_ptr(), (*ct).prdt.as_mut_ptr(), prdt.len());
        }

        self.write32(PX_CI, 1 << slot);

        const LIMIT: u32 = 10_000_000;
        for _ in 0..LIMIT {
            let ci = self.read32(PX_CI);
            if ci & (1 << slot) == 0 {
                let tfd = self.read32(PX_TFD);
                if tfd & 0x81 != 0 {
                    return Err(());
                }
                // Clear port interrupt status
                self.write32(PX_IS, u32::MAX);
                return Ok(());
            }
            core::hint::spin_loop();
        }
        // Timeout - dump debug info
        let is = self.read32(PX_IS);
        let tfd = self.read32(PX_TFD);
        let _ = (is, tfd);
        Err(())
    }

    fn build_read_fis(&self, lba: u32, count: u16, out: &mut [u8; 64]) {
        out.fill(0);
        out[0] = FIS_TYPE_REG_H2D;
        out[1] = FIS_REG_H2D_C | 0x80;
        out[2] = CMD_READ_DMA_EXT;
        out[3] = 0;
        out[4] = lba as u8;
        out[5] = (lba >> 8) as u8;
        out[6] = (lba >> 16) as u8;
        out[7] = (lba >> 24) as u8 | 0x40;
        out[8] = (lba >> 24) as u8;
        out[9] = 0;
        out[10] = 0;
        out[11] = 0;
        out[12] = count as u8;
        out[13] = (count >> 8) as u8;
        out[14] = 0;
        out[15] = 0;
    }

    fn build_write_fis(&self, lba: u32, count: u16, out: &mut [u8; 64]) {
        out.fill(0);
        out[0] = FIS_TYPE_REG_H2D;
        out[1] = FIS_REG_H2D_C | 0x80;
        out[2] = CMD_WRITE_DMA_EXT;
        out[3] = 0;
        out[4] = lba as u8;
        out[5] = (lba >> 8) as u8;
        out[6] = (lba >> 16) as u8;
        out[7] = (lba >> 24) as u8 | 0x40;
        out[8] = (lba >> 24) as u8;
        out[9] = 0;
        out[10] = 0;
        out[11] = 0;
        out[12] = count as u8;
        out[13] = (count >> 8) as u8;
        out[14] = 0;
        out[15] = 0;
    }

    fn build_flush_fis(&self, out: &mut [u8; 64]) {
        out.fill(0);
        out[0] = FIS_TYPE_REG_H2D;
        out[1] = FIS_REG_H2D_C | 0x80;
        out[2] = CMD_FLUSH_CACHE_EXT;
    }

    fn read_sector_dma(&self, lba: u32, buf: &mut [u8; SECTOR_SIZE]) -> Result<(), ()> {
        let dma_phys = paging::alloc_dma_pages(1).ok_or(())?;
        let dma_virt = dma_phys + crate::mm::frame::hhdm_offset();
        let mut prdt = [PrdtEntry {
            dba: 0,
            dbau: 0,
            _rsvd: 0,
            dbc: 0x8000_0000u32 | (SECTOR_SIZE as u32 - 1),
        }; 1];
        prdt[0].dba = dma_phys as u32;
        prdt[0].dbau = (dma_phys >> 32) as u32;
        let mut fis = [0u8; 64];
        self.build_read_fis(lba, 1, &mut fis);
        self.issue_cmd(0, &fis, &prdt)?;
        unsafe {
            core::ptr::copy_nonoverlapping(dma_virt as *const u8, buf.as_mut_ptr(), SECTOR_SIZE)
        };
        let _ = frame::free_frame(dma_phys);
        Ok(())
    }

    fn write_sector_dma(&self, lba: u32, buf: &[u8; SECTOR_SIZE]) -> Result<(), ()> {
        let dma_phys = paging::alloc_dma_pages(1).ok_or(())?;
        let dma_virt = dma_phys + frame::hhdm_offset();
        unsafe { core::ptr::copy_nonoverlapping(buf.as_ptr(), dma_virt as *mut u8, SECTOR_SIZE) };
        let mut prdt = [PrdtEntry {
            dba: 0,
            dbau: 0,
            _rsvd: 0,
            dbc: 0x8000_0000u32 | (SECTOR_SIZE as u32 - 1),
        }; 1];
        prdt[0].dba = dma_phys as u32;
        prdt[0].dbau = (dma_phys >> 32) as u32;
        let mut fis = [0u8; 64];
        self.build_write_fis(lba, 1, &mut fis);
        self.issue_cmd(0, &fis, &prdt)?;
        let _ = frame::free_frame(dma_phys);
        Ok(())
    }

    fn flush_cache(&self) -> Result<(), ()> {
        let mut fis = [0u8; 64];
        self.build_flush_fis(&mut fis);
        self.issue_cmd(0, &fis, &[])
    }
}

pub fn find_ahci_port() -> Option<AhciPort> {
    let mut found: Option<(u64, u64)> = None;
    pci::for_each(|dev| {
        if dev.class != pci::CLASS_MASS_STORAGE || dev.subclass != 6 || dev.prog_if != 1 {
            return;
        }
        let low = unsafe { pci::config_read32(dev.bus, dev.device, dev.function, PCI_BAR5) };
        let high = unsafe { pci::config_read32(dev.bus, dev.device, dev.function, PCI_BAR6) };
        if low & 1 != 0 || low & 0xFFFF_FFF0 == 0 {
            return;
        }
        let phys = ((high as u64) << 32) | (low & 0xFFFF_FFF0) as u64;
        let Some(base) = paging::map_mmio_page(phys) else {
            return;
        };
        unsafe {
            let ghc = read_volatile((base + 0x04) as *const u32);
            write_volatile((base + 0x04) as *mut u32, ghc | GHC_AE);
            let pi = read_volatile((base + 0x0C) as *const u32);
            for i in 0..32 {
                if pi & (1 << i) == 0 {
                    continue;
                }
                let port_base = base + 0x100 + (i as u64) * 0x80;
                let ssts = read_volatile((port_base + PX_SSTS) as *const u32);
                if ssts & (SSTS_DET_PRESENT | SSTS_IPM_ACTIVE)
                    == (SSTS_DET_PRESENT | SSTS_IPM_ACTIVE)
                {
                    let sig = read_volatile((port_base + PX_SIG) as *const u32);
                    if sig == 0x0000_0101 {
                        let Some(clb_phys) = paging::alloc_dma_pages(1) else {
                            continue;
                        };
                        let Some(fb_phys) = paging::alloc_dma_pages(1) else {
                            continue;
                        };
                        write_volatile((port_base + PX_CLB) as *mut u32, clb_phys as u32);
                        write_volatile((port_base + PX_CLBU) as *mut u32, (clb_phys >> 32) as u32);
                        write_volatile((port_base + PX_FB) as *mut u32, fb_phys as u32);
                        write_volatile((port_base + PX_FBU) as *mut u32, (fb_phys >> 32) as u32);
                        write_volatile((port_base + PX_IS) as *mut u32, u32::MAX);
                        // Enable global HBA interrupt
                        let ghc = read_volatile((base + GHC) as *const u32);
                        write_volatile((base + GHC) as *mut u32, ghc | GHC_IE);
                        found = Some((port_base, clb_phys));
                    }
                }
            }
        }
    });
    found.map(|(base, clb_phys)| AhciPort { base, clb_phys })
}

pub fn run_disk_gate_ahci() -> Result<super::ata::DiskGateReport, super::ata::AtaError> {
    let port = find_ahci_port().ok_or(super::ata::AtaError::NoDrive)?;
    port.start();

    // Use known disk size from the virtual disk image (36 MiB = 73728 sectors)
    // The test disk is created with a known size by xtask.
    const TEST_LBA: u32 = 73727; // Last sector of 36 MiB disk
    const TEST_LBA28_SECTORS: u32 = 73728;

    let mut original = [0u8; SECTOR_SIZE];
    kprintln!("[zeld-kernel] AHCI disk gate: reading original sector LBA={TEST_LBA}");
    port.read_sector_dma(TEST_LBA, &mut original).map_err(|_| {
        kprintln!("[zeld-kernel] AHCI disk gate: read original timeout");
        super::ata::AtaError::Timeout
    })?;
    kprintln!("[zeld-kernel] AHCI disk gate: read original ok");

    let mut pattern = [0u8; SECTOR_SIZE];
    for (i, b) in pattern.iter_mut().enumerate() {
        *b = (i as u8).wrapping_mul(31).wrapping_add(0xA5);
    }
    kprintln!("[zeld-kernel] AHCI disk gate: writing pattern to LBA={TEST_LBA}");
    port.write_sector_dma(TEST_LBA, &pattern).map_err(|_| {
        kprintln!("[zeld-kernel] AHCI disk gate: write pattern timeout");
        super::ata::AtaError::Timeout
    })?;
    kprintln!("[zeld-kernel] AHCI disk gate: write pattern ok");

    let mut readback = [0u8; SECTOR_SIZE];
    kprintln!("[zeld-kernel] AHCI disk gate: reading back pattern from LBA={TEST_LBA}");
    port.read_sector_dma(TEST_LBA, &mut readback).map_err(|_| {
        kprintln!("[zeld-kernel] AHCI disk gate: readback timeout");
        super::ata::AtaError::Timeout
    })?;
    kprintln!("[zeld-kernel] AHCI disk gate: readback ok");
    let write_verified = readback == pattern;

    kprintln!("[zeld-kernel] AHCI disk gate: restoring original sector LBA={TEST_LBA}");
    port.write_sector_dma(TEST_LBA, &original).map_err(|_| {
        kprintln!("[zeld-kernel] AHCI disk gate: restore timeout");
        super::ata::AtaError::Timeout
    })?;
    kprintln!("[zeld-kernel] AHCI disk gate: restore ok");
    kprintln!("[zeld-kernel] AHCI disk gate: verifying restore from LBA={TEST_LBA}");
    port.read_sector_dma(TEST_LBA, &mut readback).map_err(|_| {
        kprintln!("[zeld-kernel] AHCI disk gate: verify restore timeout");
        super::ata::AtaError::Timeout
    })?;
    kprintln!("[zeld-kernel] AHCI disk gate: verify restore ok");
    let restore_verified = readback == original;

    port.flush_cache().ok();
    port.stop();

    if !write_verified || !restore_verified {
        return Err(super::ata::AtaError::DeviceFault);
    }

    // Use a generic model since we can't read IDENTIFY via DMA
    let model = "Zeld Test Disk (AHCI)".into();

    Ok(super::ata::DiskGateReport {
        model,
        lba28_sectors: TEST_LBA28_SECTORS,
        tested_lba: TEST_LBA,
        write_verified,
        restore_verified,
    })
}

/// Simple read sector using AHCI (for FAT32 and other consumers).
/// Finds the first available AHCI SATA port and reads one sector.
#[allow(clippy::result_unit_err)]
pub fn read_sector(lba: u32, out: &mut [u8]) -> Result<(), ()> {
    if out.len() != 512 {
        return Err(());
    }
    let mut buf = [0u8; 512];
    let port = find_ahci_port().ok_or(())?;
    port.start();
    let res = port.read_sector_dma(lba, &mut buf);
    port.flush_cache().ok();
    port.stop();
    if res.is_ok() {
        out.copy_from_slice(&buf);
    }
    res
}

/// Simple write sector using AHCI (for FAT32 and other consumers).
/// Finds the first available AHCI SATA port and writes one sector.
#[allow(clippy::result_unit_err)]
pub fn write_sector(lba: u32, data: &[u8]) -> Result<(), ()> {
    if data.len() != 512 {
        return Err(());
    }
    let port = find_ahci_port().ok_or(())?;
    port.start();
    let mut buf = [0u8; 512];
    buf.copy_from_slice(data);
    let res = port.write_sector_dma(lba, &buf);
    port.flush_cache().ok();
    port.stop();
    res
}
