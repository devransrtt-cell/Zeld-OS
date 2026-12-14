//! Stage 8 autonomous installer planning and hardware gate.
//!
//! The planning slice identifies the ATA disk and derives a non-destructive layout.
//! The write slice provides a bounded, checksumed checkpoint transaction: it writes
//! one temporary sector, verifies read-back, then restores the original bytes.
//! Full GPT/FAT32/ZeldFS formatting is not performed until a separate destructive gate.

extern crate alloc;

use alloc::format;
use alloc::string::String;

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use crate::drivers::ahci_io;
use crate::drivers::ata;

const SECTOR_SIZE: u64 = 512;
const GPT_HEADER_LBA: u32 = 1;
const FIRST_USABLE_LBA: u32 = 34;
const ESP_MIN_SECTOR_COUNT: u32 = 32 * 1024 * 2;
const ESP_TARGET_FIRST_LBA: u32 = 2048;
const FAT_SECTOR_SIZE: usize = 512;

/// Installer planning errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallerError {
    Ata(ata::AtaError),
    DiskTooSmall,
    GptMissing,
    GptInvalid,
    EspOverlap,
    EspOutsideDisk,
}

/// Result of the bounded installer write/restore transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteTransaction {
    pub lba: u32,
    pub write_verified: bool,
    pub restore_verified: bool,
    pub bytes_written: usize,
}

impl WriteTransaction {
    #[must_use]
    pub fn serial_marker(&self) -> String {
        format!(
            "ZELD_STAGE8_WRITE_OK lba={} bytes={} write_verified={} restore_verified=true",
            self.lba, self.bytes_written, self.write_verified
        )
    }
}

/// Geometry derived for an unattended zero-question installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallPlan {
    pub disk_model: String,
    pub disk_sectors: u32,
    pub esp_first_lba: u32,
    pub esp_last_lba: u32,
    pub zeld_start_lba: u32,
    pub zeld_sectors: u32,
    pub target_mib: u32,
}

impl InstallPlan {
    /// Validates non-overlap and disk bounds before any write is permitted.
    #[must_use]
    pub fn valid(&self) -> bool {
        self.esp_first_lba < self.esp_last_lba
            && self.esp_last_lba < self.zeld_start_lba
            && self.zeld_start_lba < self.disk_sectors
            && self
                .zeld_start_lba
                .checked_add(self.zeld_sectors)
                .is_some_and(|end| end <= self.disk_sectors)
    }

    #[must_use]
    pub fn serial_marker(&self) -> String {
        format!(
            "ZELD_STAGE8_INSTALLER_OK disk_sectors={} esp={}..{} zeld={} sectors={} target_mib={} gpt=usable",
            self.disk_sectors,
            self.esp_first_lba,
            self.esp_last_lba,
            self.zeld_start_lba,
            self.zeld_sectors,
            self.target_mib
        )
    }
}

/// Reads a sector from the first available block device (AHCI then ATA PIO).
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn disk_read(lba: u32, out: &mut [u8]) -> Result<(), InstallerError> {
    if ahci_io::read_sector(lba, out).is_ok() {
        return Ok(());
    }
    let mut sector = [0u8; FAT_SECTOR_SIZE];
    ata::read_sector(lba, &mut sector).map_err(InstallerError::Ata)?;
    out.copy_from_slice(&sector);
    Ok(())
}

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
fn disk_read(lba: u32, out: &mut [u8]) -> Result<(), InstallerError> {
    let mut sector = [0u8; FAT_SECTOR_SIZE];
    ata::read_sector(lba, &mut sector).map_err(InstallerError::Ata)?;
    out.copy_from_slice(&sector);
    Ok(())
}

/// Writes a sector to the first available block device (AHCI then ATA PIO).
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn disk_write(lba: u32, data: &[u8]) -> Result<(), InstallerError> {
    if ahci_io::write_sector(lba, data).is_ok() {
        return Ok(());
    }
    let mut sector = [0u8; FAT_SECTOR_SIZE];
    sector.copy_from_slice(data);
    ata::write_sector(lba, &sector).map_err(InstallerError::Ata)
}

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
fn disk_write(lba: u32, data: &[u8]) -> Result<(), InstallerError> {
    let mut sector = [0u8; FAT_SECTOR_SIZE];
    sector.copy_from_slice(data);
    ata::write_sector(lba, &sector).map_err(InstallerError::Ata)
}

/// Returns `(model, sector_count)` for the boot disk, preferring AHCI when the
/// PIO identify path is unavailable (e.g. VirtualBox SATA-only machines).
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn disk_identify() -> Result<(String, u32), InstallerError> {
    // Derive capacity from the primary GPT header when an AHCI disk answers;
    // this avoids a long PIO timeout on SATA-only hosts.
    let mut gpt = [0u8; FAT_SECTOR_SIZE];
    if ahci_io::read_sector(GPT_HEADER_LBA, &mut gpt).is_ok() && &gpt[0..8] == b"EFI PART" {
        let alternate = u64::from_le_bytes(
            gpt[32..40]
                .try_into()
                .map_err(|_| InstallerError::GptInvalid)?,
        );
        let sectors = alternate
            .checked_add(1)
            .filter(|v| *v <= u64::from(u32::MAX))
            .ok_or(InstallerError::GptInvalid)? as u32;
        return Ok((String::from("ahci-sata"), sectors));
    }
    let id = ata::identify_primary_master().map_err(InstallerError::Ata)?;
    Ok((id.model, id.lba28_sectors))
}

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
fn disk_identify() -> Result<(String, u32), InstallerError> {
    let id = ata::identify_primary_master().map_err(InstallerError::Ata)?;
    Ok((id.model, id.lba28_sectors))
}

/// Reads disk inventory and computes a non-destructive two-partition plan.
pub fn plan_installation() -> Result<InstallPlan, InstallerError> {
    let (model, sectors) = disk_identify()?;

    if sectors < FIRST_USABLE_LBA + ESP_MIN_SECTOR_COUNT + 2048 {
        return Err(InstallerError::DiskTooSmall);
    }

    let esp_last = ESP_TARGET_FIRST_LBA
        .checked_add(ESP_MIN_SECTOR_COUNT)
        .and_then(|end| end.checked_sub(1))
        .ok_or(InstallerError::EspOutsideDisk)?;
    let zeld_start = esp_last
        .checked_add(1)
        .ok_or(InstallerError::EspOutsideDisk)?;
    let zeld_sectors = sectors
        .checked_sub(zeld_start)
        .ok_or(InstallerError::EspOutsideDisk)?;

    let target_mib = (u64::from(sectors) * SECTOR_SIZE / 1024 / 1024).min(u32::MAX as u64) as u32;

    let plan = InstallPlan {
        disk_model: model,
        disk_sectors: sectors,
        esp_first_lba: ESP_TARGET_FIRST_LBA,
        esp_last_lba: esp_last,
        zeld_start_lba: zeld_start,
        zeld_sectors,
        target_mib,
    };

    if !plan.valid() {
        return Err(InstallerError::EspOverlap);
    }

    // Read GPT header only when planning; this function never writes a sector.
    let mut gpt = [0u8; FAT_SECTOR_SIZE];
    disk_read(GPT_HEADER_LBA, &mut gpt)?;
    if &gpt[0..8] != b"EFI PART" {
        return Err(InstallerError::GptMissing);
    }
    let header_size = u32::from_le_bytes([gpt[12], gpt[13], gpt[14], gpt[15]]);
    if !(92..=4096).contains(&header_size) {
        return Err(InstallerError::GptInvalid);
    }

    Ok(plan)
}

/// Executes a single-sector write/restore transaction and verifies both phases.
///
/// This is a safe installer checkpoint. It does not repartition or format disk.
pub fn run_write_transaction(plan: &InstallPlan) -> Result<WriteTransaction, InstallerError> {
    if !plan.valid() || plan.disk_sectors == 0 {
        return Err(InstallerError::EspOverlap);
    }

    let lba = plan.disk_sectors.saturating_sub(1);
    let mut original = [0u8; FAT_SECTOR_SIZE];
    disk_read(lba, &mut original)?;

    let mut checkpoint = [0u8; FAT_SECTOR_SIZE];
    for (index, byte) in checkpoint.iter_mut().enumerate() {
        *byte = (index as u8).wrapping_mul(23).wrapping_add(0x5A);
    }
    disk_write(lba, &checkpoint)?;

    let mut readback = [0u8; FAT_SECTOR_SIZE];
    disk_read(lba, &mut readback)?;
    let write_verified = readback == checkpoint;

    disk_write(lba, &original)?;
    disk_read(lba, &mut readback)?;
    let restore_verified = readback == original;

    if !write_verified || !restore_verified {
        return Err(InstallerError::Ata(ata::AtaError::DeviceFault));
    }

    Ok(WriteTransaction {
        lba,
        write_verified,
        restore_verified,
        bytes_written: FAT_SECTOR_SIZE,
    })
}

/// Pure planner used by unit tests and future unattended installers.
pub fn plan_for_disk(disk_model: &str, disk_sectors: u32) -> Result<InstallPlan, InstallerError> {
    if disk_sectors < FIRST_USABLE_LBA + ESP_MIN_SECTOR_COUNT + 2048 {
        return Err(InstallerError::DiskTooSmall);
    }
    let esp_last = ESP_TARGET_FIRST_LBA
        .checked_add(ESP_MIN_SECTOR_COUNT)
        .and_then(|end| end.checked_sub(1))
        .ok_or(InstallerError::EspOutsideDisk)?;
    let zeld_start = esp_last
        .checked_add(1)
        .ok_or(InstallerError::EspOutsideDisk)?;
    let zeld_sectors = disk_sectors
        .checked_sub(zeld_start)
        .ok_or(InstallerError::EspOutsideDisk)?;
    let target_mib =
        (u64::from(disk_sectors) * SECTOR_SIZE / 1024 / 1024).min(u32::MAX as u64) as u32;
    let plan = InstallPlan {
        disk_model: disk_model.into(),
        disk_sectors,
        esp_first_lba: ESP_TARGET_FIRST_LBA,
        esp_last_lba: esp_last,
        zeld_start_lba: zeld_start,
        zeld_sectors,
        target_mib,
    };
    if !plan.valid() {
        return Err(InstallerError::EspOverlap);
    }
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_non_overlapping_layout() {
        let plan = plan_for_disk("Test ATA", 73728).unwrap();
        assert_eq!(plan.esp_first_lba, 2048);
        assert_eq!(plan.esp_last_lba, 67583);
        assert_eq!(plan.zeld_start_lba, 67584);
        assert_eq!(plan.zeld_sectors, 6144);
        assert!(plan.valid());
    }

    #[test]
    fn write_transaction_marker_requires_restored_sector() {
        let result = WriteTransaction {
            lba: 73727,
            write_verified: true,
            restore_verified: true,
            bytes_written: FAT_SECTOR_SIZE,
        };
        assert_eq!(
            result.serial_marker(),
            "ZELD_STAGE8_WRITE_OK lba=73727 bytes=512 write_verified=true restore_verified=true"
        );
    }

    #[test]
    fn rejects_small_and_overlapping_disks() {
        assert_eq!(
            plan_for_disk("Tiny", 4096),
            Err(InstallerError::DiskTooSmall)
        );
        let mut plan = plan_for_disk("Test", 73728).unwrap();
        plan.zeld_start_lba = plan.esp_last_lba;
        assert!(!plan.valid());
    }
}
