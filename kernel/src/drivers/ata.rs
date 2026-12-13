//! Clean-room ATA PIO (LBA28) driver and Stage 4 disk read/write gate.
//!
//! The gate proves the full path driver->hardware->driver by reading the last
//! disk sector, writing a deterministic pattern, verifying it, then restoring
//! the original sector contents.

extern crate alloc;

use alloc::format;
use alloc::string::String;

use crate::arch::io::{inb, inw, io_wait, outb, outw};

const PRIMARY_IO: u16 = 0x1F0;
const PRIMARY_CONTROL: u16 = 0x3F6;

const STATUS_ERR: u8 = 0x01;
const STATUS_DRQ: u8 = 0x08;
const STATUS_DF: u8 = 0x20;
const STATUS_BUSY: u8 = 0x80;

const CMD_READ_SECTORS: u8 = 0x20;
const CMD_WRITE_SECTORS: u8 = 0x30;
const CMD_FLUSH_CACHE: u8 = 0xE7;
const CMD_IDENTIFY: u8 = 0xEC;

const SECTOR_SIZE: usize = 512;
const POLL_LIMIT: u32 = 4_000_000;

/// ATA PIO error taxonomy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtaError {
    Timeout,
    DeviceFault,
    NoDrive,
    Atapi,
}

/// Result of `IDENTIFY DEVICE` for the primary master.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AtaIdentify {
    pub model: String,
    pub lba28_sectors: u32,
}

/// Reads the primary-bus status register.
fn status() -> u8 {
    // SAFETY: Primary ATA status port is readable.
    unsafe { inb(PRIMARY_IO + 7) }
}

fn wait_not_busy() -> Result<(), AtaError> {
    for _ in 0..POLL_LIMIT {
        let s = status();
        if s == 0 {
            return Err(AtaError::NoDrive);
        }
        if s & STATUS_BUSY == 0 {
            return Ok(());
        }
        core::hint::spin_loop();
    }
    Err(AtaError::Timeout)
}

fn wait_drq() -> Result<(), AtaError> {
    wait_not_busy()?;
    for _ in 0..POLL_LIMIT {
        let s = status();
        if s & (STATUS_ERR | STATUS_DF) != 0 {
            return Err(AtaError::DeviceFault);
        }
        if s & STATUS_DRQ != 0 {
            return Ok(());
        }
        core::hint::spin_loop();
    }
    Err(AtaError::Timeout)
}

fn select_lba(lba: u32) {
    let drive = 0xE0 | (((lba >> 24) & 0x0F) as u8);
    // SAFETY: Primary ATA task-file registers are writable.
    unsafe {
        outb(PRIMARY_CONTROL, 0);
        outb(PRIMARY_IO + 6, drive);
        io_wait();
    }
}

/// Sends `IDENTIFY DEVICE` to the primary master and decodes model/capacity.
pub fn identify_primary_master() -> Result<AtaIdentify, AtaError> {
    // SAFETY: Primary ATA task-file registers are writable.
    unsafe {
        outb(PRIMARY_CONTROL, 0);
        outb(PRIMARY_IO + 6, 0xA0);
        io_wait();
        outb(PRIMARY_IO + 2, 0);
        outb(PRIMARY_IO + 3, 0);
        outb(PRIMARY_IO + 4, 0);
        outb(PRIMARY_IO + 5, 0);
        outb(PRIMARY_IO + 7, CMD_IDENTIFY);
    }

    let mut s = status();
    if s == 0 {
        return Err(AtaError::NoDrive);
    }
    wait_not_busy()?;
    s = status();
    if s & STATUS_ERR != 0 {
        return Err(AtaError::DeviceFault);
    }
    // LBA mid/low nonzero after IDENTIFY marks an ATAPI device (not our ATA disk).
    // SAFETY: Primary ATA task-file registers are readable.
    let (lba_mid, lba_hi) = unsafe { (inb(PRIMARY_IO + 4), inb(PRIMARY_IO + 5)) };
    if lba_mid != 0 || lba_hi != 0 {
        return Err(AtaError::Atapi);
    }
    wait_drq()?;

    let mut words = [0u16; 256];
    for word in &mut words {
        // SAFETY: DRQ is set, so the data port returns identify words.
        *word = unsafe { inw(PRIMARY_IO) };
    }

    // Model is 40 ASCII bytes in words 27..=46, byte-swapped per word.
    let mut model = [0u8; 40];
    for (i, chunk) in words[27..47].iter().enumerate() {
        model[i * 2] = (*chunk >> 8) as u8;
        model[i * 2 + 1] = *chunk as u8;
    }
    let model = String::from_utf8_lossy(&model).trim().into();

    let lba28_sectors = (u32::from(words[60]) | (u32::from(words[61]) << 16)).max(1);
    Ok(AtaIdentify {
        model,
        lba28_sectors,
    })
}

/// Reads one 512-byte sector via PIO.
pub fn read_sector(lba: u32, out: &mut [u8; SECTOR_SIZE]) -> Result<(), AtaError> {
    wait_not_busy()?;
    select_lba(lba);
    // SAFETY: Primary ATA task-file registers are writable.
    unsafe {
        outb(PRIMARY_IO + 2, 1);
        outb(PRIMARY_IO + 3, lba as u8);
        outb(PRIMARY_IO + 4, (lba >> 8) as u8);
        outb(PRIMARY_IO + 5, (lba >> 16) as u8);
        outb(PRIMARY_IO + 7, CMD_READ_SECTORS);
    }
    wait_drq()?;
    for i in 0..SECTOR_SIZE / 2 {
        // SAFETY: DRQ is set, so the data port returns sector words.
        let word = unsafe { inw(PRIMARY_IO) };
        out[i * 2] = word as u8;
        out[i * 2 + 1] = (word >> 8) as u8;
    }
    wait_not_busy()
}

/// Writes one 512-byte sector via PIO and flushes the device cache.
pub fn write_sector(lba: u32, data: &[u8; SECTOR_SIZE]) -> Result<(), AtaError> {
    wait_not_busy()?;
    select_lba(lba);
    // SAFETY: Primary ATA task-file registers are writable.
    unsafe {
        outb(PRIMARY_IO + 2, 1);
        outb(PRIMARY_IO + 3, lba as u8);
        outb(PRIMARY_IO + 4, (lba >> 8) as u8);
        outb(PRIMARY_IO + 5, (lba >> 16) as u8);
        outb(PRIMARY_IO + 7, CMD_WRITE_SECTORS);
    }
    wait_drq()?;
    for i in 0..SECTOR_SIZE / 2 {
        let word = u16::from(data[i * 2]) | (u16::from(data[i * 2 + 1]) << 8);
        // SAFETY: DRQ is set, so the data port accepts sector words.
        unsafe { outw(PRIMARY_IO, word) };
    }
    wait_not_busy()?;
    // SAFETY: Primary ATA command register is writable.
    unsafe { outb(PRIMARY_IO + 7, CMD_FLUSH_CACHE) };
    wait_not_busy()
}

/// Summary of the Stage 4 disk verification gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskGateReport {
    pub model: String,
    pub lba28_sectors: u32,
    pub tested_lba: u32,
    pub write_verified: bool,
    pub restore_verified: bool,
}

/// Reads, overwrites, verifies, then restores the last disk sector.
pub fn run_disk_gate() -> Result<DiskGateReport, AtaError> {
    let id = identify_primary_master()?;
    let tested_lba = id.lba28_sectors.saturating_sub(1);

    let mut original = [0u8; SECTOR_SIZE];
    read_sector(tested_lba, &mut original)?;

    let mut pattern = [0u8; SECTOR_SIZE];
    for (i, byte) in pattern.iter_mut().enumerate() {
        *byte = (i as u8).wrapping_mul(31).wrapping_add(0xA5);
    }
    write_sector(tested_lba, &pattern)?;

    let mut readback = [0u8; SECTOR_SIZE];
    read_sector(tested_lba, &mut readback)?;
    let write_verified = readback == pattern;

    write_sector(tested_lba, &original)?;
    read_sector(tested_lba, &mut readback)?;
    let restore_verified = readback == original;

    if !write_verified || !restore_verified {
        return Err(AtaError::DeviceFault);
    }

    Ok(DiskGateReport {
        model: id.model,
        lba28_sectors: id.lba28_sectors,
        tested_lba,
        write_verified,
        restore_verified,
    })
}

impl DiskGateReport {
    /// Formats the one-line COM1 gate marker.
    #[must_use]
    pub fn serial_marker(&self) -> String {
        format!(
            "ZELD_STAGE4_DISK_OK lba={} sectors={} write={} restore={} model={}",
            self.tested_lba,
            self.lba28_sectors,
            self.write_verified,
            self.restore_verified,
            self.model
        )
    }
}
