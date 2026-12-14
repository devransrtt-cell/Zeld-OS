//! Read-only GPT + FAT32 filesystem support and the Stage 5 filesystem gate.
//!
//! The gate walks the real EFI System Partition on the ATA disk, resolves
//! `\EFI\ZELD\KERNEL.ELF`, validates the on-disk ELF magic bytes, then proves
//! write support with a create/read-back/delete round trip.

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
use crate::drivers::ata;
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use crate::drivers::{ahci_io, ata};

const SECTOR_SIZE: usize = 512;
const GPT_SIGNATURE: &[u8; 8] = b"EFI PART";
const ESP_TYPE_GUID: [u8; 16] = [
    0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B,
];
const MAX_CLUSTERS: u32 = 4 * 1024 * 1024;
const ATTR_DIRECTORY: u8 = 0x10;
const ATTR_LFN: u8 = 0x0F;

/// Filesystem gate error taxonomy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsError {
    Io,
    NoGpt,
    NoEsp,
    BadBpb,
    Truncated,
    NotFound,
    NotElf,
    Loop,
}

/// Parsed FAT32 volume geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fat32Volume {
    pub partition_lba: u32,
    pub sectors_per_cluster: u32,
    pub reserved_sectors: u32,
    pub num_fats: u32,
    pub fat_size_sectors: u32,
    pub root_cluster: u32,
    pub data_start_lba: u32,
    pub total_sectors: u32,
    pub total_clusters: u32,
}

/// Resolved FAT32 directory entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirEntry {
    pub cluster: u32,
    pub size: u32,
    pub is_dir: bool,
}

/// Result of the Stage 5 filesystem gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FsGateReport {
    pub path: String,
    pub size: u32,
    pub magic: [u8; 4],
    pub clusters: u32,
    pub digest: u32,
    pub boot_size: u32,
    pub boot_mz: bool,
    pub write_bytes: u32,
    pub write_clusters: u32,
    pub write_verified: bool,
    pub write_removed: bool,
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn read_lba(lba: u32, out: &mut [u8]) -> Result<(), FsError> {
    if out.len() != SECTOR_SIZE || lba == u32::MAX {
        return Err(FsError::Io);
    }
    // Prefer AHCI DMA; fall back to legacy ATA PIO when no AHCI controller is
    // present (e.g. Bochs i440fx/IDE).
    if ahci_io::read_sector(lba, out).is_ok() {
        return Ok(());
    }
    let mut sector = [0u8; SECTOR_SIZE];
    ata::read_sector(lba, &mut sector).map_err(|_| FsError::Io)?;
    out.copy_from_slice(&sector);
    Ok(())
}

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
fn read_lba(lba: u32, out: &mut [u8]) -> Result<(), FsError> {
    if out.len() != SECTOR_SIZE || lba == u32::MAX {
        return Err(FsError::Io);
    }
    let mut sector = [0u8; SECTOR_SIZE];
    crate::drivers::ata::read_sector(lba, &mut sector).map_err(|_| FsError::Io)?;
    out.copy_from_slice(&sector);
    Ok(())
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn write_lba(lba: u32, data: &[u8]) -> Result<(), FsError> {
    if data.len() != SECTOR_SIZE || lba == u32::MAX {
        return Err(FsError::Io);
    }
    let mut sector = [0u8; SECTOR_SIZE];
    sector.copy_from_slice(data);
    if ahci_io::write_sector(lba, &sector).is_ok() {
        return Ok(());
    }
    ata::write_sector(lba, &sector).map_err(|_| FsError::Io)
}

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
fn write_lba(lba: u32, data: &[u8]) -> Result<(), FsError> {
    if data.len() != SECTOR_SIZE || lba == u32::MAX {
        return Err(FsError::Io);
    }
    let mut sector = [0u8; SECTOR_SIZE];
    sector.copy_from_slice(data);
    crate::drivers::ata::write_sector(lba, &sector).map_err(|_| FsError::Io)
}

fn u32_at(bytes: &[u8], off: usize) -> Result<u32, FsError> {
    let s = bytes.get(off..off + 4).ok_or(FsError::Truncated)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn u64_at(bytes: &[u8], off: usize) -> Result<u64, FsError> {
    let s = bytes.get(off..off + 8).ok_or(FsError::Truncated)?;
    Ok(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn u16_at(bytes: &[u8], off: usize) -> Result<u16, FsError> {
    let s = bytes.get(off..off + 2).ok_or(FsError::Truncated)?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

/// Finds the EFI System Partition start LBA from the primary GPT.
pub fn find_esp_partition() -> Result<u32, FsError> {
    let mut sector = [0u8; SECTOR_SIZE];
    read_lba(1, &mut sector)?;
    if &sector[0..8] != GPT_SIGNATURE {
        return Err(FsError::NoGpt);
    }
    let entries_lba = u64_at(&sector, 72)?;
    let entry_count = u32_at(&sector, 80)?.min(128);
    let entry_size = u32_at(&sector, 84)? as usize;
    if entries_lba > u64::from(u32::MAX) || !(128..=512).contains(&entry_size) {
        return Err(FsError::NoGpt);
    }

    let sectors = (entry_count as usize * entry_size).div_ceil(SECTOR_SIZE);
    let mut entry_sector = [0u8; SECTOR_SIZE];
    let mut entries = Vec::with_capacity(sectors * SECTOR_SIZE);
    for i in 0..sectors {
        read_lba(entries_lba as u32 + i as u32, &mut entry_sector)?;
        entries.extend_from_slice(&entry_sector);
    }

    for i in 0..entry_count as usize {
        let off = i * entry_size;
        let entry = entries
            .get(off..off + entry_size)
            .ok_or(FsError::Truncated)?;
        if entry[0..16] == ESP_TYPE_GUID {
            let start = u64_at(entry, 32)?;
            if start == 0 || start > u64::from(u32::MAX) {
                return Err(FsError::NoEsp);
            }
            return Ok(start as u32);
        }
    }
    Err(FsError::NoEsp)
}

/// Parses the FAT32 BPB at `partition_lba`.
pub fn mount(partition_lba: u32) -> Result<Fat32Volume, FsError> {
    let mut bpb = [0u8; SECTOR_SIZE];
    read_lba(partition_lba, &mut bpb)?;
    if bpb[510] != 0x55 || bpb[511] != 0xAA {
        return Err(FsError::BadBpb);
    }
    let bytes_per_sector = u16_at(&bpb, 11)?;
    let sectors_per_cluster = bpb[13];
    let reserved_sectors = u16_at(&bpb, 14)?;
    let num_fats = bpb[16];
    let fat_size_sectors = u32_at(&bpb, 36)?;
    let total_sectors = u32_at(&bpb, 32)?;
    let root_cluster = u32_at(&bpb, 44)?;
    if bytes_per_sector != SECTOR_SIZE as u16
        || sectors_per_cluster == 0
        || !sectors_per_cluster.is_power_of_two()
        || sectors_per_cluster > 128
        || reserved_sectors == 0
        || num_fats == 0
        || fat_size_sectors == 0
        || total_sectors == 0
        || root_cluster < 2
    {
        return Err(FsError::BadBpb);
    }
    let data_start = partition_lba as u64
        + u64::from(reserved_sectors)
        + u64::from(num_fats) * u64::from(fat_size_sectors);
    if data_start > u64::from(u32::MAX) {
        return Err(FsError::BadBpb);
    }
    let data_sectors = u64::from(total_sectors)
        - u64::from(reserved_sectors)
        - u64::from(num_fats) * u64::from(fat_size_sectors);
    let total_clusters = data_sectors / u64::from(sectors_per_cluster);
    if total_clusters < 2 || total_clusters > u64::from(MAX_CLUSTERS) {
        return Err(FsError::BadBpb);
    }

    Ok(Fat32Volume {
        partition_lba,
        sectors_per_cluster: u32::from(sectors_per_cluster),
        reserved_sectors: u32::from(reserved_sectors),
        num_fats: u32::from(num_fats),
        fat_size_sectors,
        root_cluster,
        data_start_lba: data_start as u32,
        total_sectors,
        total_clusters: total_clusters as u32,
    })
}

impl Fat32Volume {
    fn cluster_lba(&self, cluster: u32) -> Result<u32, FsError> {
        let idx = cluster.checked_sub(2).ok_or(FsError::BadBpb)?;
        let lba =
            u64::from(self.data_start_lba) + u64::from(idx) * u64::from(self.sectors_per_cluster);
        if lba > u64::from(u32::MAX) {
            return Err(FsError::BadBpb);
        }
        Ok(lba as u32)
    }

    fn next_cluster(&self, cluster: u32) -> Result<u32, FsError> {
        let byte = u64::from(cluster) * 4;
        let lba = u64::from(self.partition_lba)
            + u64::from(self.reserved_sectors)
            + byte / SECTOR_SIZE as u64;
        let off = (byte % SECTOR_SIZE as u64) as usize;
        if lba > u64::from(u32::MAX) {
            return Err(FsError::BadBpb);
        }
        let mut sector = [0u8; SECTOR_SIZE];
        read_lba(lba as u32, &mut sector)?;
        let entry = u32_at(&sector, off)? & 0x0FFF_FFFF;
        if entry >= 0x0FFF_FFF8 {
            return Ok(0);
        }
        if !(2..=MAX_CLUSTERS).contains(&entry) {
            return Err(FsError::Loop);
        }
        Ok(entry)
    }

    /// Reads one cluster's bytes into `out` (must match the cluster size).
    fn read_cluster(&self, cluster: u32, out: &mut [u8]) -> Result<(), FsError> {
        let expected = self.sectors_per_cluster as usize * SECTOR_SIZE;
        if out.len() != expected {
            return Err(FsError::Io);
        }
        let start = self.cluster_lba(cluster)?;
        for i in 0..self.sectors_per_cluster as usize {
            let off = i * SECTOR_SIZE;
            read_lba(start + i as u32, &mut out[off..off + SECTOR_SIZE])?;
        }
        Ok(())
    }

    /// Reads a whole file by following its FAT cluster chain into `out`.
    pub fn read_file(&self, entry: DirEntry, out: &mut [u8]) -> Result<usize, FsError> {
        if entry.is_dir || entry.cluster < 2 {
            return Err(FsError::NotFound);
        }
        let cluster_size = self.sectors_per_cluster as usize * SECTOR_SIZE;
        let mut cluster_bytes = vec![0u8; cluster_size];
        let mut cluster = entry.cluster;
        let mut written = 0usize;
        let mut visited = 0u32;
        while written < entry.size as usize {
            self.read_cluster(cluster, &mut cluster_bytes)?;
            let take = (entry.size as usize - written).min(cluster_size);
            out[written..written + take].copy_from_slice(&cluster_bytes[..take]);
            written += take;
            if written >= entry.size as usize {
                break;
            }
            cluster = self.next_cluster(cluster)?;
            if cluster == 0 {
                return Err(FsError::Truncated);
            }
            visited += 1;
            if visited > MAX_CLUSTERS {
                return Err(FsError::Loop);
            }
        }
        Ok(written)
    }

    fn fat_sector_lba(&self, fat_index: u32, cluster: u32) -> Result<u32, FsError> {
        let sector = (u64::from(cluster) * 4) / SECTOR_SIZE as u64;
        let lba = u64::from(self.partition_lba)
            + u64::from(self.reserved_sectors)
            + u64::from(fat_index) * u64::from(self.fat_size_sectors)
            + sector;
        if lba > u64::from(u32::MAX) {
            return Err(FsError::BadBpb);
        }
        Ok(lba as u32)
    }

    fn set_fat_entry(&self, cluster: u32, value: u32) -> Result<(), FsError> {
        let off = ((u64::from(cluster) * 4) % SECTOR_SIZE as u64) as usize;
        let mut sector = [0u8; SECTOR_SIZE];
        for fat in 0..self.num_fats {
            let lba = self.fat_sector_lba(fat, cluster)?;
            read_lba(lba, &mut sector)?;
            let old = u32_at(&sector, off)?;
            let merged = (old & 0xF000_0000) | (value & 0x0FFF_FFFF);
            sector[off..off + 4].copy_from_slice(&merged.to_le_bytes());
            write_lba(lba, &sector)?;
        }
        Ok(())
    }

    fn write_cluster_bytes(&self, cluster: u32, data: &[u8]) -> Result<(), FsError> {
        let expected = self.sectors_per_cluster as usize * SECTOR_SIZE;
        if data.len() != expected {
            return Err(FsError::Io);
        }
        let start = self.cluster_lba(cluster)?;
        for i in 0..self.sectors_per_cluster as usize {
            let off = i * SECTOR_SIZE;
            write_lba(start + i as u32, &data[off..off + SECTOR_SIZE])?;
        }
        Ok(())
    }

    fn find_free_cluster(&self, start: u32) -> Result<u32, FsError> {
        for cluster in start..2 + self.total_clusters {
            let off = ((u64::from(cluster) * 4) % SECTOR_SIZE as u64) as usize;
            let mut sector = [0u8; SECTOR_SIZE];
            read_lba(self.fat_sector_lba(0, cluster)?, &mut sector)?;
            if u32_at(&sector, off)? & 0x0FFF_FFFF == 0 {
                return Ok(cluster);
            }
        }
        Err(FsError::Truncated)
    }

    /// Allocates a cluster chain, copies `data`, and adds a root directory entry.
    pub fn create_root_file(&self, name: [u8; 11], data: &[u8]) -> Result<DirEntry, FsError> {
        let cluster_size = self.sectors_per_cluster as usize * SECTOR_SIZE;
        let count = data.len().div_ceil(cluster_size).max(1);
        let mut chain = Vec::with_capacity(count);
        let mut cursor = 2u32;
        while chain.len() < count {
            let cluster = self.find_free_cluster(cursor)?;
            chain.push(cluster);
            cursor = cluster + 1;
        }
        for (i, cluster) in chain.iter().enumerate() {
            let next = chain.get(i + 1).copied().unwrap_or(0x0FFF_FFFF);
            self.set_fat_entry(*cluster, next)?;
        }

        let mut buffer = vec![0u8; cluster_size];
        for (i, cluster) in chain.iter().enumerate() {
            let start = i * cluster_size;
            let end = (start + cluster_size).min(data.len());
            buffer.iter_mut().for_each(|b| *b = 0);
            buffer[..end - start].copy_from_slice(&data[start..end]);
            self.write_cluster_bytes(*cluster, &buffer)?;
        }

        let mut root = vec![0u8; cluster_size];
        self.read_cluster(self.root_cluster, &mut root)?;
        let mut slot = None;
        let mut off = 0;
        while off + 32 <= root.len() {
            if root[off] == 0 || root[off] == 0xE5 {
                slot = Some(off);
                break;
            }
            off += 32;
        }
        let off = slot.ok_or(FsError::Truncated)?;
        root[off..off + 32].fill(0);
        root[off..off + 11].copy_from_slice(&name);
        root[off + 11] = 0x20;
        let low = (chain[0] & 0xFFFF) as u16;
        let high = (chain[0] >> 16) as u16;
        root[off + 20..off + 22].copy_from_slice(&high.to_le_bytes());
        root[off + 26..off + 28].copy_from_slice(&low.to_le_bytes());
        root[off + 28..off + 32].copy_from_slice(&(data.len() as u32).to_le_bytes());
        self.write_cluster_bytes(self.root_cluster, &root)?;

        Ok(DirEntry {
            cluster: chain[0],
            size: data.len() as u32,
            is_dir: false,
        })
    }

    /// Creates an empty root directory with `.`/`..` entries.
    pub fn create_root_dir(&self, name: [u8; 11]) -> Result<DirEntry, FsError> {
        let cluster_size = self.sectors_per_cluster as usize * SECTOR_SIZE;
        let cluster = self.find_free_cluster(2)?;
        self.set_fat_entry(cluster, 0x0FFF_FFFF)?;

        let mut buffer = vec![0u8; cluster_size];
        // "." entry points at the new directory itself.
        buffer[0..11].copy_from_slice(b".          ");
        buffer[11] = 0x10;
        buffer[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
        buffer[26..28].copy_from_slice(&((cluster & 0xFFFF) as u16).to_le_bytes());
        // ".." entry points at the root cluster.
        buffer[32..43].copy_from_slice(b"..         ");
        buffer[43] = 0x10;
        buffer[52..54].copy_from_slice(&((self.root_cluster >> 16) as u16).to_le_bytes());
        buffer[58..60].copy_from_slice(&((self.root_cluster & 0xFFFF) as u16).to_le_bytes());
        self.write_cluster_bytes(cluster, &buffer)?;

        let mut root = vec![0u8; cluster_size];
        self.read_cluster(self.root_cluster, &mut root)?;
        let mut slot = None;
        let mut off = 0;
        while off + 32 <= root.len() {
            if root[off] == 0 || root[off] == 0xE5 {
                slot = Some(off);
                break;
            }
            off += 32;
        }
        let off = slot.ok_or(FsError::Truncated)?;
        root[off..off + 32].fill(0);
        root[off..off + 11].copy_from_slice(&name);
        root[off + 11] = 0x10;
        root[off + 20..off + 22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
        root[off + 26..off + 28].copy_from_slice(&((cluster & 0xFFFF) as u16).to_le_bytes());
        self.write_cluster_bytes(self.root_cluster, &root)?;

        Ok(DirEntry {
            cluster,
            size: 0,
            is_dir: true,
        })
    }

    /// Deletes a root directory entry and frees its cluster chain.
    pub fn delete_root_file(&self, name: &str) -> Result<(), FsError> {
        let cluster_size = self.sectors_per_cluster as usize * SECTOR_SIZE;
        let mut root = vec![0u8; cluster_size];
        self.read_cluster(self.root_cluster, &mut root)?;
        let mut off = 0;
        while off + 32 <= root.len() {
            if root[off] == 0 {
                return Err(FsError::NotFound);
            }
            if entry_name(&root[off..off + 32]).is_some_and(|n| n.eq_ignore_ascii_case(name)) {
                let first = u32::from(u16::from_le_bytes([root[off + 26], root[off + 27]]))
                    | (u32::from(u16::from_le_bytes([root[off + 20], root[off + 21]])) << 16);
                root[off] = 0xE5;
                self.write_cluster_bytes(self.root_cluster, &root)?;

                let mut cluster = first;
                let mut visited = 0u32;
                while (2..=MAX_CLUSTERS).contains(&cluster) {
                    let next = self.next_cluster(cluster)?;
                    self.set_fat_entry(cluster, 0)?;
                    if next == 0 {
                        break;
                    }
                    cluster = next;
                    visited += 1;
                    if visited > MAX_CLUSTERS {
                        return Err(FsError::Loop);
                    }
                }
                return Ok(());
            }
            off += 32;
        }
        Err(FsError::NotFound)
    }

    /// Renames a root directory entry (8.3 name, no data movement).
    pub fn rename_root_file(&self, old: &str, new: [u8; 11]) -> Result<(), FsError> {
        let cluster_size = self.sectors_per_cluster as usize * SECTOR_SIZE;
        let mut root = vec![0u8; cluster_size];
        self.read_cluster(self.root_cluster, &mut root)?;
        let mut off = 0;
        while off + 32 <= root.len() {
            if root[off] == 0 {
                return Err(FsError::NotFound);
            }
            if entry_name(&root[off..off + 32]).is_some_and(|n| n.eq_ignore_ascii_case(old)) {
                root[off..off + 11].copy_from_slice(&new);
                self.write_cluster_bytes(self.root_cluster, &root)?;
                return Ok(());
            }
            off += 32;
        }
        Err(FsError::NotFound)
    }

    /// Recursively lists the volume tree up to `max_depth` levels below the root.
    pub fn walk_tree(&self, max_depth: u32) -> Result<Vec<(String, bool)>, FsError> {
        let mut out = Vec::new();
        self.walk_into(self.root_cluster, "", 0, max_depth, &mut out)?;
        Ok(out)
    }

    fn walk_into(
        &self,
        start_cluster: u32,
        prefix: &str,
        depth: u32,
        max_depth: u32,
        out: &mut Vec<(String, bool)>,
    ) -> Result<(), FsError> {
        if depth >= max_depth {
            return Ok(());
        }
        let cluster_size = self.sectors_per_cluster as usize * SECTOR_SIZE;
        let mut buffer = vec![0u8; cluster_size];
        let mut cluster = start_cluster;
        let mut visited = 0u32;
        loop {
            self.read_cluster(cluster, &mut buffer)?;
            let mut off = 0;
            while off + 32 <= buffer.len() {
                let entry = &buffer[off..off + 32];
                off += 32;
                if entry[0] == 0 {
                    return Ok(());
                }
                if entry[0] == 0xE5 {
                    continue;
                }
                let attr = entry[11];
                if attr == ATTR_LFN || attr & 0x08 != 0 {
                    continue;
                }
                let Some(name) = entry_name(entry).filter(|name| name != "." && name != "..")
                else {
                    continue;
                };
                let is_dir = attr & ATTR_DIRECTORY != 0;
                let path = if is_dir {
                    format!("{prefix}{name}/")
                } else {
                    format!("{prefix}{name}")
                };
                out.push((path, is_dir));
                if is_dir {
                    let child = u32::from(u16::from_le_bytes([entry[26], entry[27]]))
                        | (u32::from(u16::from_le_bytes([entry[20], entry[21]])) << 16);
                    if child >= 2 {
                        self.walk_into(
                            child,
                            &format!("{prefix}{name}/"),
                            depth + 1,
                            max_depth,
                            out,
                        )?;
                    }
                }
            }
            let next = self.next_cluster(cluster)?;
            if next == 0 {
                return Ok(());
            }
            cluster = next;
            visited += 1;
            if visited > MAX_CLUSTERS {
                return Err(FsError::Loop);
            }
        }
    }

    /// Lists file names inside a directory cluster chain.
    pub fn list_directory(&self, start_cluster: u32) -> Result<Vec<String>, FsError> {
        Ok(self
            .list_entries(start_cluster)?
            .into_iter()
            .map(|(name, _)| name)
            .collect())
    }

    /// Lists `(name, is_directory)` entries inside a directory cluster chain.
    pub fn list_entries(&self, start_cluster: u32) -> Result<Vec<(String, bool)>, FsError> {
        let cluster_size = self.sectors_per_cluster as usize * SECTOR_SIZE;
        let mut buffer = vec![0u8; cluster_size];
        let mut cluster = start_cluster;
        let mut visited = 0u32;
        let mut names = Vec::new();
        loop {
            self.read_cluster(cluster, &mut buffer)?;
            let mut off = 0;
            while off + 32 <= buffer.len() {
                let entry = &buffer[off..off + 32];
                off += 32;
                if entry[0] == 0 {
                    return Ok(names);
                }
                if entry[0] == 0xE5 {
                    continue;
                }
                let attr = entry[11];
                if attr == ATTR_LFN || attr & 0x08 != 0 {
                    continue;
                }
                if let Some(name) = entry_name(entry).filter(|name| name != "." && name != "..") {
                    names.push((name, attr & ATTR_DIRECTORY != 0));
                }
            }
            let next = self.next_cluster(cluster)?;
            if next == 0 {
                return Ok(names);
            }
            cluster = next;
            visited += 1;
            if visited > MAX_CLUSTERS {
                return Err(FsError::Loop);
            }
        }
    }

    /// Looks up one uppercase 8.3 path component inside a directory cluster chain.
    pub fn find_in_directory(&self, start_cluster: u32, name: &str) -> Result<DirEntry, FsError> {
        let cluster_size = self.sectors_per_cluster as usize * SECTOR_SIZE;
        let mut buffer = vec![0u8; cluster_size];
        let mut cluster = start_cluster;
        let mut visited = 0u32;
        loop {
            self.read_cluster(cluster, &mut buffer)?;
            let mut off = 0;
            while off + 32 <= buffer.len() {
                let entry = &buffer[off..off + 32];
                off += 32;
                if entry[0] == 0 {
                    return Err(FsError::NotFound);
                }
                if entry[0] == 0xE5 {
                    continue;
                }
                let attr = entry[11];
                if attr == ATTR_LFN || attr & 0x08 != 0 {
                    continue;
                }
                if entry_name(entry).is_some_and(|n| n.eq_ignore_ascii_case(name)) {
                    let cluster = u32::from(u16::from_le_bytes([entry[26], entry[27]]))
                        | (u32::from(u16::from_le_bytes([entry[20], entry[21]])) << 16);
                    let size = u32::from_le_bytes([entry[28], entry[29], entry[30], entry[31]]);
                    return Ok(DirEntry {
                        cluster,
                        size,
                        is_dir: attr & ATTR_DIRECTORY != 0,
                    });
                }
            }
            let next = self.next_cluster(cluster)?;
            if next == 0 {
                return Err(FsError::NotFound);
            }
            cluster = next;
            visited += 1;
            if visited > MAX_CLUSTERS {
                return Err(FsError::Loop);
            }
        }
    }
}

/// Formats an 8.3 directory name (`"KERNEL  ELF"` -> `"KERNEL.ELF"`).
#[must_use]
pub fn entry_name(entry: &[u8]) -> Option<String> {
    if entry.len() < 11 || entry[0] == 0 || entry[0] == 0xE5 {
        return None;
    }
    let base = core::str::from_utf8(&entry[0..8]).ok()?.trim_end();
    let ext = core::str::from_utf8(&entry[8..11]).ok()?.trim_end();
    if base.is_empty() {
        return None;
    }
    let mut name = String::from(base);
    if !ext.is_empty() {
        name.push('.');
        name.push_str(ext);
    }
    Some(name)
}

/// Resolves an 8.3 path from the volume root.
pub fn resolve_path(volume: &Fat32Volume, components: &[&str]) -> Result<DirEntry, FsError> {
    let mut entry = DirEntry {
        cluster: volume.root_cluster,
        size: 0,
        is_dir: true,
    };
    for component in components {
        if !entry.is_dir {
            return Err(FsError::NotFound);
        }
        entry = volume.find_in_directory(entry.cluster, component)?;
    }
    if entry.is_dir || entry.cluster < 2 {
        return Err(FsError::NotFound);
    }
    Ok(entry)
}

/// Result of the FAT32 create/read/delete round trip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteProof {
    pub bytes: u32,
    pub clusters: u32,
    pub verified: bool,
    pub removed: bool,
}

/// Proves FAT32 write support: create, read back, compare, delete, confirm gone.
fn run_write_proof(volume: &Fat32Volume) -> Result<WriteProof, FsError> {
    const NAME: [u8; 11] = *b"ZELDPROBBIN";
    let cluster_size = volume.sectors_per_cluster as usize * SECTOR_SIZE;
    let len = cluster_size * 2 + 137;
    let mut pattern = vec![0u8; len];
    for (i, byte) in pattern.iter_mut().enumerate() {
        *byte = (i as u8).wrapping_mul(31).wrapping_add(7);
    }

    let entry = volume.create_root_file(NAME, &pattern)?;
    let clusters = (len as u32).div_ceil(cluster_size as u32);

    let found = volume.find_in_directory(volume.root_cluster, "ZELDPROB.BIN")?;
    if found.cluster != entry.cluster || found.size != len as u32 {
        return Err(FsError::Truncated);
    }
    let mut back = vec![0u8; len];
    let read = volume.read_file(found, &mut back)?;
    let verified = read == len && back == pattern;

    volume.delete_root_file("ZELDPROB.BIN")?;
    let removed = volume
        .find_in_directory(volume.root_cluster, "ZELDPROB.BIN")
        .is_err();

    Ok(WriteProof {
        bytes: len as u32,
        clusters,
        verified,
        removed,
    })
}

/// Resolves the kernel ELF + boot loader and validates their headers.
pub fn run_stage5_gate() -> Result<FsGateReport, FsError> {
    let part = find_esp_partition()?;
    let volume = mount(part)?;

    let entry = resolve_path(&volume, &["EFI", "ZELD", "KERNEL.ELF"])?;

    let mut first = [0u8; SECTOR_SIZE];
    read_lba(volume.cluster_lba(entry.cluster)?, &mut first)?;
    let magic = [first[0], first[1], first[2], first[3]];
    if magic != *b"\x7FELF" {
        return Err(FsError::NotElf);
    }

    let boot = resolve_path(&volume, &["EFI", "BOOT", "BOOTX64.EFI"])?;
    let mut boot_first = [0u8; SECTOR_SIZE];
    read_lba(volume.cluster_lba(boot.cluster)?, &mut boot_first)?;
    let boot_mz = boot_first[0] == b'M' && boot_first[1] == b'Z';
    if !boot_mz {
        return Err(FsError::BadBpb);
    }

    let clusters = entry
        .size
        .div_ceil(volume.sectors_per_cluster * SECTOR_SIZE as u32);

    let mut file = vec![0u8; entry.size as usize];
    let read = volume.read_file(entry, &mut file)?;
    if read != entry.size as usize {
        return Err(FsError::Truncated);
    }
    let mut digest = 0x811C_9DC5u32;
    for byte in &file {
        digest ^= u32::from(*byte);
        digest = digest.wrapping_mul(0x0100_0193);
    }

    let write = run_write_proof(&volume)?;
    if !write.verified || !write.removed {
        return Err(FsError::Io);
    }

    Ok(FsGateReport {
        path: String::from("\\EFI\\ZELD\\KERNEL.ELF"),
        size: entry.size,
        magic,
        clusters,
        digest,
        boot_size: boot.size,
        boot_mz,
        write_bytes: write.bytes,
        write_clusters: write.clusters,
        write_verified: write.verified,
        write_removed: write.removed,
    })
}

impl FsGateReport {
    /// Formats the one-line COM1 gate marker.
    #[must_use]
    pub fn serial_marker(&self) -> String {
        alloc::format!(
            "ZELD_STAGE5_FAT32_OK path={} bytes={} clusters={} magic={:02x}{:02x}{:02x}{:02x} digest={:08x} boot_bytes={} boot_mz={} write_bytes={} write_clusters={} write_verified={} write_removed={}",
            self.path,
            self.size,
            self.clusters,
            self.magic[0],
            self.magic[1],
            self.magic[2],
            self.magic[3],
            self.digest,
            self.boot_size,
            self.boot_mz,
            self.write_bytes,
            self.write_clusters,
            self.write_verified,
            self.write_removed
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_83_names() {
        let mut entry = [0u8; 32];
        entry[0..11].copy_from_slice(b"KERNEL  ELF");
        assert_eq!(entry_name(&entry).as_deref(), Some("KERNEL.ELF"));

        entry[0..11].copy_from_slice(b"EFI        ");
        assert_eq!(entry_name(&entry).as_deref(), Some("EFI"));

        entry[0..11].copy_from_slice(b"NOEXT      ");
        assert_eq!(entry_name(&entry).as_deref(), Some("NOEXT"));
    }

    #[test]
    fn rejects_deleted_and_empty_entries() {
        let mut entry = [0u8; 32];
        entry[0] = 0xE5;
        assert_eq!(entry_name(&entry), None);
        entry[0] = 0;
        assert_eq!(entry_name(&entry), None);
    }

    #[test]
    fn parses_gpt_geometry_helpers() {
        let mut header = [0u8; SECTOR_SIZE];
        header[0..8].copy_from_slice(GPT_SIGNATURE);
        header[72..80].copy_from_slice(&2u64.to_le_bytes());
        header[80..84].copy_from_slice(&4u32.to_le_bytes());
        header[84..88].copy_from_slice(&128u32.to_le_bytes());
        assert_eq!(u64_at(&header, 72), Ok(2));
        assert_eq!(u32_at(&header, 80), Ok(4));
        assert_eq!(u32_at(&header, 84), Ok(128));
    }
}
