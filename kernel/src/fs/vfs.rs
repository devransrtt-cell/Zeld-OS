//! Mount-table VFS and the Stage 5 filesystem gate.
//!
//! Backends: ZeldFS mounted at `/` (read/write RAM image whose fsck pass is
//! exercised with injected corruption) and the real GPT/FAT32 ESP mounted at
//! `/esp`, so the boot loader and kernel can be read through one path API.

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::fs::fat32::{self, DirEntry, Fat32Volume, FsError};
use crate::fs::zeld::{self, MemDisk, ZeldError, ZeldFs};

/// VFS error taxonomy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VfsError {
    NotFound,
    NotDir,
    IsDir,
    Unsupported,
    InvalidPath,
    NoMount,
    Io,
}

/// Node metadata returned by `lookup`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Metadata {
    pub is_dir: bool,
    pub size: u32,
}

/// A mounted filesystem implementation.
pub trait FsBackend {
    fn lookup(&mut self, components: &[&str]) -> Result<Metadata, VfsError>;
    fn read(&mut self, components: &[&str], out: &mut [u8]) -> Result<usize, VfsError>;

    fn readdir(&mut self, _components: &[&str]) -> Result<Vec<String>, VfsError> {
        Err(VfsError::Unsupported)
    }

    fn create_dir(&mut self, _components: &[&str]) -> Result<(), VfsError> {
        Err(VfsError::Unsupported)
    }

    fn write_file(&mut self, _components: &[&str], _data: &[u8]) -> Result<(), VfsError> {
        Err(VfsError::Unsupported)
    }

    fn unlink(&mut self, _components: &[&str]) -> Result<(), VfsError> {
        Err(VfsError::Unsupported)
    }

    fn rename(&mut self, _from: &[&str], _to: &[&str]) -> Result<(), VfsError> {
        Err(VfsError::Unsupported)
    }
}

struct Mount {
    prefix: String,
    backend: Box<dyn FsBackend>,
}

/// Mount table with longest-prefix path routing.
#[derive(Default)]
pub struct Vfs {
    mounts: Vec<Mount>,
}

impl Vfs {
    #[must_use]
    pub fn new() -> Self {
        Self { mounts: Vec::new() }
    }

    /// Mounts `backend` at `prefix` (`/` or `/esp`).
    pub fn mount(&mut self, prefix: &str, backend: Box<dyn FsBackend>) {
        let normalized = prefix.trim_end_matches('/');
        let prefix = if normalized.is_empty() {
            String::from("/")
        } else {
            String::from(normalized)
        };
        self.mounts.push(Mount { prefix, backend });
    }

    /// Chooses the longest matching mount for pre-split components.
    fn match_mount(&self, components: &[&str]) -> Option<(usize, usize)> {
        let mut best: Option<(usize, usize)> = None;
        for (index, mount) in self.mounts.iter().enumerate() {
            let prefix = split_path(&mount.prefix).ok()?;
            if components.len() >= prefix.len()
                && components[..prefix.len()] == prefix[..]
                && best.is_none_or(|(_, len)| prefix.len() > len)
            {
                best = Some((index, prefix.len()));
            }
        }
        best
    }

    fn route<'a, 'p>(
        &'a mut self,
        path: &'p str,
    ) -> Result<(&'a mut dyn FsBackend, Vec<&'p str>), VfsError> {
        let components = split_path(path)?;
        let (index, len) = self.match_mount(&components).ok_or(VfsError::NoMount)?;
        Ok((
            self.mounts[index].backend.as_mut(),
            components[len..].to_vec(),
        ))
    }

    pub fn lookup(&mut self, path: &str) -> Result<Metadata, VfsError> {
        let (backend, components) = self.route(path)?;
        backend.lookup(&components)
    }

    pub fn read(&mut self, path: &str, out: &mut [u8]) -> Result<usize, VfsError> {
        let (backend, components) = self.route(path)?;
        backend.read(&components, out)
    }

    pub fn readdir(&mut self, path: &str) -> Result<Vec<String>, VfsError> {
        let (backend, components) = self.route(path)?;
        backend.readdir(&components)
    }

    pub fn create_dir(&mut self, path: &str) -> Result<(), VfsError> {
        let (backend, components) = self.route(path)?;
        backend.create_dir(&components)
    }

    pub fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), VfsError> {
        let (backend, components) = self.route(path)?;
        backend.write_file(&components, data)
    }

    pub fn unlink(&mut self, path: &str) -> Result<(), VfsError> {
        let (backend, components) = self.route(path)?;
        backend.unlink(&components)
    }

    pub fn rename(&mut self, from: &str, to: &str) -> Result<(), VfsError> {
        let from_components = split_path(from)?;
        let to_components = split_path(to)?;
        let (from_index, from_len) = self
            .match_mount(&from_components)
            .ok_or(VfsError::NoMount)?;
        let (to_index, to_len) = self.match_mount(&to_components).ok_or(VfsError::NoMount)?;
        if from_index != to_index {
            return Err(VfsError::InvalidPath);
        }
        let backend = self.mounts[from_index].backend.as_mut();
        backend.rename(&from_components[from_len..], &to_components[to_len..])
    }

    /// Number of mounted filesystems.
    #[must_use]
    pub fn mount_count(&self) -> u32 {
        self.mounts.len() as u32
    }
}

fn split_path(path: &str) -> Result<Vec<&str>, VfsError> {
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => return Err(VfsError::InvalidPath),
            other => parts.push(other),
        }
    }
    Ok(parts)
}

fn map_zeld(error: ZeldError) -> VfsError {
    match error {
        ZeldError::NotFound => VfsError::NotFound,
        ZeldError::IsDir => VfsError::IsDir,
        ZeldError::NotDir => VfsError::NotDir,
        _ => VfsError::Io,
    }
}

fn map_fat(error: FsError) -> VfsError {
    match error {
        FsError::NotFound => VfsError::NotFound,
        _ => VfsError::Io,
    }
}

/// ZeldFS backend (flat root namespace).
pub struct ZeldBackend {
    fs: ZeldFs,
}

impl ZeldBackend {
    #[must_use]
    pub fn new(fs: ZeldFs) -> Self {
        Self { fs }
    }
}

impl FsBackend for ZeldBackend {
    fn lookup(&mut self, components: &[&str]) -> Result<Metadata, VfsError> {
        if components.is_empty() {
            return Ok(Metadata {
                is_dir: true,
                size: 0,
            });
        }
        let (is_dir, size) = self.fs.stat(components[0]).map_err(map_zeld)?;
        if components.len() > 1 {
            return Err(VfsError::NotDir);
        }
        Ok(Metadata { is_dir, size })
    }

    fn read(&mut self, components: &[&str], out: &mut [u8]) -> Result<usize, VfsError> {
        if components.is_empty() {
            return Err(VfsError::IsDir);
        }
        let inode = self.fs.lookup(components[0]).map_err(map_zeld)?;
        if components.len() > 1 {
            return Err(VfsError::NotDir);
        }
        self.fs.read_file(inode, out).map_err(map_zeld)
    }

    fn readdir(&mut self, components: &[&str]) -> Result<Vec<String>, VfsError> {
        if !components.is_empty() {
            return Err(VfsError::NotDir);
        }
        self.fs.list().map_err(map_zeld)
    }
}

/// FAT32 ESP backend (read-only, real ATA disk).
pub struct Fat32Backend {
    volume: Fat32Volume,
}

impl Fat32Backend {
    #[must_use]
    pub fn new(volume: Fat32Volume) -> Self {
        Self { volume }
    }

    fn resolve(&self, components: &[&str]) -> Result<Option<DirEntry>, VfsError> {
        let mut cluster = self.volume.root_cluster;
        let mut entry = None;
        for (index, component) in components.iter().enumerate() {
            let found = self
                .volume
                .find_in_directory(cluster, component)
                .map_err(map_fat)?;
            if index + 1 < components.len() {
                if !found.is_dir {
                    return Err(VfsError::NotDir);
                }
                cluster = found.cluster;
            }
            entry = Some(found);
        }
        Ok(entry)
    }
}

impl FsBackend for Fat32Backend {
    fn lookup(&mut self, components: &[&str]) -> Result<Metadata, VfsError> {
        match self.resolve(components)? {
            Some(entry) => Ok(Metadata {
                is_dir: entry.is_dir,
                size: entry.size,
            }),
            None => Ok(Metadata {
                is_dir: true,
                size: 0,
            }),
        }
    }

    fn read(&mut self, components: &[&str], out: &mut [u8]) -> Result<usize, VfsError> {
        let entry = self.resolve(components)?.ok_or(VfsError::IsDir)?;
        if entry.is_dir {
            return Err(VfsError::IsDir);
        }
        self.volume.read_file(entry, out).map_err(map_fat)
    }

    fn readdir(&mut self, components: &[&str]) -> Result<Vec<String>, VfsError> {
        let cluster = match self.resolve(components)? {
            None => self.volume.root_cluster,
            Some(entry) if entry.is_dir => entry.cluster,
            Some(_) => return Err(VfsError::NotDir),
        };
        self.volume.list_directory(cluster).map_err(map_fat)
    }

    fn create_dir(&mut self, components: &[&str]) -> Result<(), VfsError> {
        let name = root_83(components)?;
        self.volume
            .create_root_dir(name)
            .map(|_| ())
            .map_err(map_fat)
    }

    fn write_file(&mut self, components: &[&str], data: &[u8]) -> Result<(), VfsError> {
        let name = root_83(components)?;
        let path = sole_component(components)?;
        if self.resolve(components)?.is_some() {
            self.volume.delete_root_file(path).map_err(map_fat)?;
        }
        self.volume
            .create_root_file(name, data)
            .map(|_| ())
            .map_err(map_fat)
    }

    fn unlink(&mut self, components: &[&str]) -> Result<(), VfsError> {
        let path = sole_component(components)?;
        self.volume.delete_root_file(path).map_err(map_fat)
    }

    fn rename(&mut self, from: &[&str], to: &[&str]) -> Result<(), VfsError> {
        let old = sole_component(from)?;
        let new = root_83(to)?;
        self.volume.rename_root_file(old, new).map_err(map_fat)
    }
}

/// Only flat root-level writes are supported by the ESP backend.
fn sole_component<'a>(components: &'a [&'a str]) -> Result<&'a str, VfsError> {
    match components {
        [name] => Ok(name),
        [] => Err(VfsError::InvalidPath),
        _ => Err(VfsError::Unsupported),
    }
}

/// Converts `name` to an uppercase 8.3 directory entry name.
fn root_83(components: &[&str]) -> Result<[u8; 11], VfsError> {
    let name = sole_component(components)?;
    let (stem, ext) = name.split_once('.').unwrap_or((name, ""));
    if stem.is_empty() || stem.len() > 8 || ext.len() > 3 {
        return Err(VfsError::InvalidPath);
    }
    let mut out = [b' '; 11];
    for (slot, byte) in stem.bytes().enumerate() {
        out[slot] = byte.to_ascii_uppercase();
    }
    for (slot, byte) in ext.bytes().enumerate() {
        out[8 + slot] = byte.to_ascii_uppercase();
    }
    Ok(out)
}

/// Gate error type bridging VFS, ZeldFS and FAT32 failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateError {
    Vfs(VfsError),
    Zeld(ZeldError),
    Fat(FsError),
    Check(&'static str),
}

impl From<VfsError> for GateError {
    fn from(value: VfsError) -> Self {
        Self::Vfs(value)
    }
}

impl From<ZeldError> for GateError {
    fn from(value: ZeldError) -> Self {
        Self::Zeld(value)
    }
}

impl From<FsError> for GateError {
    fn from(value: FsError) -> Self {
        Self::Fat(value)
    }
}

/// Stage 5 gate result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VfsGateReport {
    pub mounts: u32,
    pub zeld_files: u32,
    pub root_entries: u32,
    pub hello_len: u32,
    pub esp_elf_bytes: u32,
    pub esp_digest: u32,
    pub fat_listing: u32,
    pub fsck_errors: u32,
    pub corrupt_detected: u32,
}

fn fsck_errors(disk: MemDisk) -> Option<u32> {
    let mut fs = ZeldFs::mount(Box::new(disk)).ok()?;
    fs.fsck().ok().map(|report| report.errors)
}

fn corrupt_superblock(mut disk: MemDisk) -> bool {
    if let Some(block) = disk.block_mut(0) {
        block[0] ^= 0xFF;
    }
    ZeldFs::mount(Box::new(disk)).is_err()
}

fn corrupt_bitmap(mut disk: MemDisk) -> bool {
    if let Some(block) = disk.block_mut(zeld::BITMAP_BLOCK_LBA) {
        block[0] &= 0xFE;
    }
    fsck_errors(disk).is_some_and(|errors| errors > 0)
}

fn corrupt_inode_pointer(mut disk: MemDisk) -> bool {
    if let Some(block) = disk.block_mut(zeld::INODE_TABLE_LBA) {
        let off = zeld::INODE_SIZE_BYTES;
        block[off + 8..off + 12].copy_from_slice(&u32::MAX.to_le_bytes());
    }
    fsck_errors(disk).is_some_and(|errors| errors > 0)
}

fn corrupt_cross_link(disk: MemDisk) -> bool {
    let mut fs = match ZeldFs::mount(Box::new(disk)) {
        Ok(fs) => fs,
        Err(_) => return false,
    };
    if fs.inject_cross_link(1, 2).is_err() {
        return false;
    }
    fs.fsck().is_ok_and(|report| report.errors > 0)
}

/// Builds a ZeldFS image, proves fsck + corruption detection, then mounts it
/// alongside the real FAT32 ESP and reads both through the VFS.
pub fn run_stage5_vfs_gate() -> Result<VfsGateReport, GateError> {
    let part = fat32::find_esp_partition()?;
    let volume = fat32::mount(part)?;

    // Direct ESP reference read: `\EFI\ZELD\KERNEL.ELF`.
    let mut cluster = volume.root_cluster;
    let mut elf_entry = None;
    for component in ["EFI", "ZELD", "KERNEL.ELF"] {
        let found = volume.find_in_directory(cluster, component)?;
        if found.is_dir {
            cluster = found.cluster;
        }
        elf_entry = Some(found);
    }
    let elf_entry = elf_entry.ok_or(VfsError::NotFound)?;
    let mut elf_direct = vec![0u8; elf_entry.size as usize];
    let elf_read = volume.read_file(elf_entry, &mut elf_direct)?;
    elf_direct.truncate(elf_read);
    let elf_digest = zeld::fnv1a(&elf_direct);

    // ZeldFS image with two files, then a clean fsck pass.
    let mut disk = MemDisk::new(1024);
    ZeldFs::format(&mut disk)?;
    let mut zfs = ZeldFs::mount(Box::new(disk))?;
    zfs.create_file("hello.txt", b"Merhaba Zeld!")?;
    let pattern: Vec<u8> = (0..1400u32)
        .map(|i| (i as u8).wrapping_mul(17).wrapping_add(3))
        .collect();
    zfs.create_file("readme.txt", &pattern)?;
    let fsck = zfs.fsck()?;
    if fsck.errors != 0 {
        return Err(GateError::Check("fsck"));
    }

    let clean = zfs.snapshot()?;
    let mut corrupt_detected = 0u32;
    if corrupt_superblock(clean.clone()) {
        corrupt_detected += 1;
    }
    if corrupt_bitmap(clean.clone()) {
        corrupt_detected += 1;
    }
    if corrupt_inode_pointer(clean.clone()) {
        corrupt_detected += 1;
    }
    if corrupt_cross_link(clean) {
        corrupt_detected += 1;
    }

    let mut vfs = Vfs::new();
    vfs.mount("/", Box::new(ZeldBackend::new(zfs)));
    vfs.mount("/esp", Box::new(Fat32Backend::new(volume)));

    let hello_meta = vfs.lookup("/hello.txt")?;
    let mut hello = vec![0u8; hello_meta.size as usize];
    let hello_read = vfs.read("/hello.txt", &mut hello)?;
    if hello_read != hello_meta.size as usize || &hello[..hello_read] != b"Merhaba Zeld!" {
        return Err(GateError::Check("hello"));
    }

    let elf_meta = vfs.lookup("/esp/EFI/ZELD/KERNEL.ELF")?;
    let mut elf_via_vfs = vec![0u8; elf_meta.size as usize];
    let elf_read_vfs = vfs.read("/esp/EFI/ZELD/KERNEL.ELF", &mut elf_via_vfs)?;
    if elf_read_vfs != elf_meta.size as usize || elf_via_vfs[..elf_read_vfs] != elf_direct {
        return Err(GateError::Check("elf"));
    }

    let root = vfs.readdir("/")?;
    let efi = vfs.readdir("/esp/EFI")?;
    if !efi.iter().any(|name| name == "BOOT") || !efi.iter().any(|name| name == "ZELD") {
        return Err(GateError::Check("listing"));
    }

    Ok(VfsGateReport {
        mounts: vfs.mount_count(),
        zeld_files: 2,
        root_entries: root.len() as u32,
        hello_len: hello_read as u32,
        esp_elf_bytes: elf_read_vfs as u32,
        esp_digest: elf_digest,
        fat_listing: efi.len() as u32,
        fsck_errors: fsck.errors,
        corrupt_detected,
    })
}

impl VfsGateReport {
    /// Formats the one-line COM1 gate marker.
    #[must_use]
    pub fn serial_marker(&self) -> String {
        alloc::format!(
            "ZELD_STAGE5_VFS_OK mounts={} zeld_files={} root_entries={} hello_bytes={} esp_bytes={} esp_digest={:08x} fat_entries={} fsck_errors={} corrupt_detected={}/4",
            self.mounts,
            self.zeld_files,
            self.root_entries,
            self.hello_len,
            self.esp_elf_bytes,
            self.esp_digest,
            self.fat_listing,
            self.fsck_errors,
            self.corrupt_detected
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mounted() -> Vfs {
        let mut disk = MemDisk::new(256);
        ZeldFs::format(&mut disk).unwrap();
        let mut fs = ZeldFs::mount(Box::new(disk)).unwrap();
        fs.create_file("hello.txt", b"Merhaba Zeld!").unwrap();
        fs.create_file("notes.txt", b"notlar").unwrap();
        let mut vfs = Vfs::new();
        vfs.mount("/", Box::new(ZeldBackend::new(fs)));
        vfs
    }

    #[test]
    fn routes_longest_prefix_and_reads_files() {
        let mut vfs = mounted();
        assert_eq!(vfs.mount_count(), 1);
        let meta = vfs.lookup("/hello.txt").unwrap();
        assert_eq!(meta.size, 13);
        assert!(!meta.is_dir);
        let mut out = [0u8; 32];
        let len = vfs.read("/hello.txt", &mut out).unwrap();
        assert_eq!(&out[..len], b"Merhaba Zeld!");

        assert!(vfs.lookup("/").unwrap().is_dir);
        let names = vfs.readdir("/").unwrap();
        assert_eq!(names, vec!["hello.txt", "notes.txt"]);
    }

    #[test]
    fn rejects_bad_paths_and_missing_mounts() {
        let mut vfs = mounted();
        assert_eq!(vfs.lookup("/../etc").unwrap_err(), VfsError::InvalidPath);
        assert_eq!(vfs.lookup("/missing").unwrap_err(), VfsError::NotFound);
        assert_eq!(
            vfs.read("/nothing/here", &mut [0u8; 4]).unwrap_err(),
            VfsError::NotFound
        );
    }

    #[test]
    fn fat_name_conversion_is_uppercase_8_3() {
        assert_eq!(root_83(&["notlar.txt"]).unwrap(), *b"NOTLAR  TXT");
        assert_eq!(root_83(&["A"]).unwrap(), *b"A          ");
        assert_eq!(
            root_83(&["too-long-name.txt"]).unwrap_err(),
            VfsError::InvalidPath
        );
        assert_eq!(root_83(&["a", "b"]).unwrap_err(), VfsError::Unsupported);
        assert_eq!(root_83(&[]).unwrap_err(), VfsError::InvalidPath);
    }
}
