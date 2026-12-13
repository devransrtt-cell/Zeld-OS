//! ZeldFS: a small original read/write filesystem with an fsck verifier.
//!
//! Layout (512-byte blocks):
//!
//! - block 0: superblock (`ZELDFS1\0`, geometry, checksum)
//! - blocks 1..=8: inode table (64 inodes x 64 bytes)
//! - block 9: data-block allocation bitmap (4096 data blocks max)
//! - blocks 10..: data area (files and directory contents)
//!
//! Directories store 32-byte entries (`inode: u32`, `name: [u8; 28]`). Files
//! use contiguous block runs, which the fsck pass verifies against the bitmap.

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

pub const BLOCK_SIZE: usize = 512;
const MAGIC: &[u8; 8] = b"ZELDFS1\0";
const VERSION: u32 = 1;
const INODE_SIZE: usize = 64;
/// Block LBA of the inode table (public for fsck corruption tests).
pub const INODE_TABLE_LBA: u32 = 1;
/// Encoded inode size in bytes (public for fsck corruption tests).
pub const INODE_SIZE_BYTES: usize = INODE_SIZE;
/// Block LBA of the data-block bitmap (public for fsck corruption tests).
pub const BITMAP_BLOCK_LBA: u32 = 9;
const INODES_PER_BLOCK: u32 = (BLOCK_SIZE / INODE_SIZE) as u32;
const INODE_COUNT: u32 = 64;
const INODE_TABLE_BLOCK: u32 = 1;
const INODE_BLOCKS: u32 = INODE_COUNT / INODES_PER_BLOCK;
const _: () = assert!(INODE_TABLE_BLOCK + INODE_BLOCKS == BITMAP_BLOCK_LBA);
const BITMAP_BLOCK: u32 = BITMAP_BLOCK_LBA;
const DATA_START: u32 = BITMAP_BLOCK + 1;
const DIR_ENTRY_SIZE: usize = 32;
const MAX_NAME: usize = 27;
const MAX_DATA_BLOCKS: u32 = BLOCK_SIZE as u32 * 8;

const MODE_FREE: u16 = 0;
const MODE_FILE: u16 = 1;
const MODE_DIR: u16 = 2;
const ROOT_INODE: u32 = 0;

/// ZeldFS error taxonomy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZeldError {
    Io,
    BadMagic,
    BadSuperblock,
    NotFound,
    Exists,
    NoSpace,
    BadName,
    IsDir,
    NotDir,
    Corrupt,
}

/// FNV-1a 32-bit hash, used for superblock/inode checksums and gate digests.
#[must_use]
pub fn fnv1a(bytes: &[u8]) -> u32 {
    let mut hash = 0x811C_9DC5u32;
    for byte in bytes {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// Minimal block device abstraction so ZeldFS can run on RAM or real disks.
pub trait BlockDevice {
    fn block_count(&self) -> u32;
    fn read_block(&mut self, lba: u32, out: &mut [u8; BLOCK_SIZE]) -> Result<(), ZeldError>;
    fn write_block(&mut self, lba: u32, data: &[u8; BLOCK_SIZE]) -> Result<(), ZeldError>;
}

/// RAM-backed block device used by the Stage 5 gate and its corruption tests.
#[derive(Clone)]
pub struct MemDisk {
    blocks: Vec<[u8; BLOCK_SIZE]>,
}

impl MemDisk {
    #[must_use]
    pub fn new(count: u32) -> Self {
        Self {
            blocks: vec![[0u8; BLOCK_SIZE]; count as usize],
        }
    }

    pub fn block_mut(&mut self, lba: u32) -> Option<&mut [u8; BLOCK_SIZE]> {
        self.blocks.get_mut(lba as usize)
    }
}

impl BlockDevice for MemDisk {
    fn block_count(&self) -> u32 {
        self.blocks.len() as u32
    }

    fn read_block(&mut self, lba: u32, out: &mut [u8; BLOCK_SIZE]) -> Result<(), ZeldError> {
        let block = self.blocks.get(lba as usize).ok_or(ZeldError::Io)?;
        out.copy_from_slice(block);
        Ok(())
    }

    fn write_block(&mut self, lba: u32, data: &[u8; BLOCK_SIZE]) -> Result<(), ZeldError> {
        let block = self.blocks.get_mut(lba as usize).ok_or(ZeldError::Io)?;
        block.copy_from_slice(data);
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Inode {
    mode: u16,
    links: u16,
    size: u32,
    first_block: u32,
    block_count: u32,
    parent: u32,
}

impl Inode {
    fn encode(&self, out: &mut [u8; INODE_SIZE]) {
        out.fill(0);
        out[0..2].copy_from_slice(&self.mode.to_le_bytes());
        out[2..4].copy_from_slice(&self.links.to_le_bytes());
        out[4..8].copy_from_slice(&self.size.to_le_bytes());
        out[8..12].copy_from_slice(&self.first_block.to_le_bytes());
        out[12..16].copy_from_slice(&self.block_count.to_le_bytes());
        out[16..20].copy_from_slice(&self.parent.to_le_bytes());
        let sum = fnv1a(&out[0..20]);
        out[20..24].copy_from_slice(&sum.to_le_bytes());
    }

    fn decode(raw: &[u8; INODE_SIZE]) -> Result<Self, ZeldError> {
        let u16_at = |off: usize| u16::from_le_bytes([raw[off], raw[off + 1]]);
        let u32_at =
            |off: usize| u32::from_le_bytes([raw[off], raw[off + 1], raw[off + 2], raw[off + 3]]);
        let mode = u16_at(0);
        if mode == MODE_FREE {
            // Free inode slots are zeroed by `format` and carry no checksum.
            return Ok(Self {
                mode: MODE_FREE,
                links: u16_at(2),
                size: u32_at(4),
                first_block: u32_at(8),
                block_count: u32_at(12),
                parent: u32_at(16),
            });
        }
        if u32_at(20) != fnv1a(&raw[0..20]) {
            return Err(ZeldError::Corrupt);
        }
        let inode = Self {
            mode,
            links: u16_at(2),
            size: u32_at(4),
            first_block: u32_at(8),
            block_count: u32_at(12),
            parent: u32_at(16),
        };
        if !matches!(inode.mode, MODE_FILE | MODE_DIR) {
            return Err(ZeldError::Corrupt);
        }
        Ok(inode)
    }
}

/// fsck summary for one ZeldFS image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FsckReport {
    pub total_blocks: u32,
    pub data_blocks: u32,
    pub free_blocks: u32,
    pub bitmap_used: u32,
    pub inodes_used: u32,
    pub files: u32,
    pub dirs: u32,
    pub entries: u32,
    pub errors: u32,
}

/// Mounted ZeldFS instance.
pub struct ZeldFs {
    dev: Box<dyn BlockDevice>,
    total_blocks: u32,
    free_blocks: u32,
}

impl ZeldFs {
    fn data_blocks(total_blocks: u32) -> u32 {
        total_blocks.saturating_sub(DATA_START)
    }

    fn geometry_ok(total_blocks: u32) -> bool {
        total_blocks > DATA_START && Self::data_blocks(total_blocks) <= MAX_DATA_BLOCKS
    }

    /// Formats a fresh filesystem with an empty root directory.
    pub fn format(dev: &mut dyn BlockDevice) -> Result<(), ZeldError> {
        let total_blocks = dev.block_count();
        if !Self::geometry_ok(total_blocks) {
            return Err(ZeldError::BadSuperblock);
        }
        let zero = [0u8; BLOCK_SIZE];
        for lba in 0..total_blocks {
            dev.write_block(lba, &zero)?;
        }

        let mut superblock = [0u8; BLOCK_SIZE];
        superblock[0..8].copy_from_slice(MAGIC);
        superblock[8..12].copy_from_slice(&VERSION.to_le_bytes());
        superblock[12..16].copy_from_slice(&(BLOCK_SIZE as u32).to_le_bytes());
        superblock[16..20].copy_from_slice(&total_blocks.to_le_bytes());
        superblock[20..24].copy_from_slice(&INODE_COUNT.to_le_bytes());
        superblock[24..28].copy_from_slice(&INODE_TABLE_BLOCK.to_le_bytes());
        superblock[28..32].copy_from_slice(&BITMAP_BLOCK.to_le_bytes());
        superblock[32..36].copy_from_slice(&DATA_START.to_le_bytes());
        let free = Self::data_blocks(total_blocks) - 1;
        superblock[36..40].copy_from_slice(&free.to_le_bytes());
        superblock[40..44].copy_from_slice(&ROOT_INODE.to_le_bytes());
        let sum = fnv1a(&superblock[0..64]);
        superblock[64..68].copy_from_slice(&sum.to_le_bytes());
        dev.write_block(0, &superblock)?;

        let root = Inode {
            mode: MODE_DIR,
            links: 1,
            size: 0,
            first_block: DATA_START,
            block_count: 1,
            parent: ROOT_INODE,
        };
        let mut inode_raw = [0u8; INODE_SIZE];
        root.encode(&mut inode_raw);
        let mut inode_block = [0u8; BLOCK_SIZE];
        inode_block[0..INODE_SIZE].copy_from_slice(&inode_raw);
        dev.write_block(INODE_TABLE_BLOCK, &inode_block)?;

        let mut bitmap = [0u8; BLOCK_SIZE];
        bitmap[0] = 0x01; // Block 0 of the data area belongs to the root directory.
        dev.write_block(BITMAP_BLOCK, &bitmap)?;

        Ok(())
    }

    /// Mounts and validates the superblock geometry.
    pub fn mount(mut dev: Box<dyn BlockDevice>) -> Result<Self, ZeldError> {
        let mut superblock = [0u8; BLOCK_SIZE];
        dev.read_block(0, &mut superblock)?;
        if &superblock[0..8] != MAGIC
            || u32::from_le_bytes(superblock[8..12].try_into().unwrap()) != VERSION
        {
            return Err(ZeldError::BadMagic);
        }
        let total_blocks = u32::from_le_bytes(superblock[16..20].try_into().unwrap());
        if !Self::geometry_ok(total_blocks)
            || total_blocks != dev.block_count()
            || u32::from_le_bytes(superblock[12..16].try_into().unwrap()) != BLOCK_SIZE as u32
            || u32::from_le_bytes(superblock[20..24].try_into().unwrap()) != INODE_COUNT
            || u32::from_le_bytes(superblock[24..28].try_into().unwrap()) != INODE_TABLE_BLOCK
            || u32::from_le_bytes(superblock[28..32].try_into().unwrap()) != BITMAP_BLOCK
            || u32::from_le_bytes(superblock[32..36].try_into().unwrap()) != DATA_START
            || u32::from_le_bytes(superblock[40..44].try_into().unwrap()) != ROOT_INODE
        {
            return Err(ZeldError::BadSuperblock);
        }
        if u32::from_le_bytes(superblock[64..68].try_into().unwrap()) != fnv1a(&superblock[0..64]) {
            return Err(ZeldError::Corrupt);
        }
        Ok(Self {
            dev,
            total_blocks,
            free_blocks: u32::from_le_bytes(superblock[36..40].try_into().unwrap()),
        })
    }

    /// Consumes the mount and returns its block device for corruption tests.
    #[must_use]
    pub fn into_device(self) -> Box<dyn BlockDevice> {
        self.dev
    }

    fn read_inode(&mut self, index: u32) -> Result<Inode, ZeldError> {
        if index >= INODE_COUNT {
            return Err(ZeldError::NotFound);
        }
        let block = INODE_TABLE_BLOCK + index / INODES_PER_BLOCK;
        let off = (index % INODES_PER_BLOCK) as usize * INODE_SIZE;
        let mut raw = [0u8; BLOCK_SIZE];
        self.dev.read_block(block, &mut raw)?;
        let mut inode_raw = [0u8; INODE_SIZE];
        inode_raw.copy_from_slice(&raw[off..off + INODE_SIZE]);
        Inode::decode(&inode_raw)
    }

    fn write_inode(&mut self, index: u32, inode: Inode) -> Result<(), ZeldError> {
        if index >= INODE_COUNT {
            return Err(ZeldError::NotFound);
        }
        let block = INODE_TABLE_BLOCK + index / INODES_PER_BLOCK;
        let off = (index % INODES_PER_BLOCK) as usize * INODE_SIZE;
        let mut raw = [0u8; BLOCK_SIZE];
        self.dev.read_block(block, &mut raw)?;
        let mut inode_raw = [0u8; INODE_SIZE];
        inode.encode(&mut inode_raw);
        raw[off..off + INODE_SIZE].copy_from_slice(&inode_raw);
        self.dev.write_block(block, &raw)
    }

    fn read_bitmap(&mut self) -> Result<[u8; BLOCK_SIZE], ZeldError> {
        let mut bitmap = [0u8; BLOCK_SIZE];
        self.dev.read_block(BITMAP_BLOCK, &mut bitmap)?;
        Ok(bitmap)
    }

    fn store_free_blocks(&mut self, free: u32) -> Result<(), ZeldError> {
        self.free_blocks = free;
        let mut superblock = [0u8; BLOCK_SIZE];
        self.dev.read_block(0, &mut superblock)?;
        superblock[36..40].copy_from_slice(&free.to_le_bytes());
        let sum = fnv1a(&superblock[0..64]);
        superblock[64..68].copy_from_slice(&sum.to_le_bytes());
        self.dev.write_block(0, &superblock)
    }

    fn bitmap_set(bitmap: &mut [u8; BLOCK_SIZE], index: u32) {
        bitmap[index as usize / 8] |= 1 << (index % 8);
    }

    fn bitmap_test(bitmap: &[u8; BLOCK_SIZE], index: u32) -> bool {
        bitmap[index as usize / 8] & (1 << (index % 8)) != 0
    }

    fn alloc_run(&mut self, count: u32) -> Result<u32, ZeldError> {
        if count == 0 || count > Self::data_blocks(self.total_blocks) {
            return Err(ZeldError::NoSpace);
        }
        let mut bitmap = self.read_bitmap()?;
        let usable = Self::data_blocks(self.total_blocks) as usize;
        let mut start = None;
        let mut run = 0u32;
        for index in 0..usable {
            if Self::bitmap_test(&bitmap, index as u32) {
                run = 0;
                continue;
            }
            if run == 0 {
                start = Some(index as u32);
            }
            run += 1;
            if run == count {
                let start = start.ok_or(ZeldError::Corrupt)?;
                for i in start..start + count {
                    Self::bitmap_set(&mut bitmap, i);
                }
                self.dev.write_block(BITMAP_BLOCK, &bitmap)?;
                self.store_free_blocks(self.free_blocks - count)?;
                return Ok(DATA_START + start);
            }
        }
        Err(ZeldError::NoSpace)
    }

    fn read_data(&mut self, first_block: u32, count: u32) -> Result<Vec<u8>, ZeldError> {
        if count as usize > BLOCK_SIZE {
            return Err(ZeldError::Corrupt);
        }
        let mut data = vec![0u8; count as usize * BLOCK_SIZE];
        for i in 0..count {
            let mut block = [0u8; BLOCK_SIZE];
            self.dev.read_block(first_block + i, &mut block)?;
            let off = i as usize * BLOCK_SIZE;
            data[off..off + BLOCK_SIZE].copy_from_slice(&block);
        }
        Ok(data)
    }

    fn write_data(&mut self, first_block: u32, data: &[u8]) -> Result<(), ZeldError> {
        let mut block = [0u8; BLOCK_SIZE];
        for (i, chunk) in data.chunks(BLOCK_SIZE).enumerate() {
            block.fill(0);
            block[..chunk.len()].copy_from_slice(chunk);
            self.dev.write_block(first_block + i as u32, &block)?;
        }
        Ok(())
    }

    fn find_free_inode(&mut self) -> Result<u32, ZeldError> {
        for index in 0..INODE_COUNT {
            if self.read_inode(index)?.mode == MODE_FREE {
                return Ok(index);
            }
        }
        Err(ZeldError::NoSpace)
    }

    fn append_root_entry(&mut self, inode: u32, name: &str) -> Result<(), ZeldError> {
        let mut root = self.read_inode(ROOT_INODE)?;
        let capacity = root.block_count * BLOCK_SIZE as u32;
        if root.size + DIR_ENTRY_SIZE as u32 > capacity {
            return Err(ZeldError::NoSpace);
        }
        let mut data = self.read_data(root.first_block, root.block_count)?;
        let off = root.size as usize;
        data[off..off + 4].copy_from_slice(&inode.to_le_bytes());
        data[off + 4..off + 4 + name.len()].copy_from_slice(name.as_bytes());
        self.write_data(root.first_block, &data[..capacity as usize])?;
        root.size += DIR_ENTRY_SIZE as u32;
        self.write_inode(ROOT_INODE, root)
    }

    /// Creates a file in the root directory.
    pub fn create_file(&mut self, name: &str, data: &[u8]) -> Result<u32, ZeldError> {
        if name.is_empty()
            || name.len() > MAX_NAME
            || name.contains('/')
            || name.contains('\\')
            || !name.bytes().all(|b| (0x20..0x7F).contains(&b))
        {
            return Err(ZeldError::BadName);
        }
        if self.lookup(name).is_ok() {
            return Err(ZeldError::Exists);
        }
        let blocks = (data.len() as u32).div_ceil(BLOCK_SIZE as u32);
        let first = if blocks == 0 {
            0
        } else {
            self.alloc_run(blocks)?
        };
        if blocks > 0 {
            self.write_data(first, data)?;
        }
        let index = self.find_free_inode()?;
        let inode = Inode {
            mode: MODE_FILE,
            links: 1,
            size: data.len() as u32,
            first_block: first,
            block_count: blocks,
            parent: ROOT_INODE,
        };
        self.write_inode(index, inode)?;
        self.append_root_entry(index, name)?;
        Ok(index)
    }

    fn root_entries(&mut self) -> Result<Vec<(u32, String)>, ZeldError> {
        let root = self.read_inode(ROOT_INODE)?;
        if root.mode != MODE_DIR || root.size % DIR_ENTRY_SIZE as u32 != 0 {
            return Err(ZeldError::Corrupt);
        }
        let data = self.read_data(root.first_block, root.block_count)?;
        let mut entries = Vec::new();
        for chunk in data[..root.size as usize].chunks(DIR_ENTRY_SIZE) {
            let inode = u32::from_le_bytes(chunk[0..4].try_into().unwrap());
            if inode == 0 {
                continue;
            }
            let name_bytes = &chunk[4..];
            let len = name_bytes
                .iter()
                .position(|b| *b == 0)
                .unwrap_or(name_bytes.len());
            let name = core::str::from_utf8(&name_bytes[..len]).map_err(|_| ZeldError::Corrupt)?;
            entries.push((inode, String::from(name)));
        }
        Ok(entries)
    }

    /// Looks up a root directory entry by name.
    pub fn lookup(&mut self, name: &str) -> Result<u32, ZeldError> {
        self.root_entries()?
            .into_iter()
            .find(|(_, entry)| entry == name)
            .map(|(inode, _)| inode)
            .ok_or(ZeldError::NotFound)
    }

    /// Lists root directory names.
    pub fn list(&mut self) -> Result<Vec<String>, ZeldError> {
        Ok(self
            .root_entries()?
            .into_iter()
            .map(|(_, name)| name)
            .collect())
    }

    /// Reads a whole file by inode.
    pub fn read_file(&mut self, inode: u32, out: &mut [u8]) -> Result<usize, ZeldError> {
        let meta = self.read_inode(inode)?;
        if meta.mode != MODE_FILE {
            return Err(ZeldError::IsDir);
        }
        if out.len() < meta.size as usize {
            return Err(ZeldError::Io);
        }
        let data = self.read_data(meta.first_block, meta.block_count)?;
        out[..meta.size as usize].copy_from_slice(&data[..meta.size as usize]);
        Ok(meta.size as usize)
    }

    /// Metadata for a path component (flat root namespace).
    pub fn metadata(&mut self, name: &str) -> Result<bool, ZeldError> {
        let inode = self.lookup(name)?;
        Ok(self.read_inode(inode)?.mode == MODE_DIR)
    }

    /// Returns `(is_dir, size)` for a root entry name.
    pub fn stat(&mut self, name: &str) -> Result<(bool, u32), ZeldError> {
        let inode = self.lookup(name)?;
        let meta = self.read_inode(inode)?;
        Ok((meta.mode == MODE_DIR, meta.size))
    }

    /// Copies the whole device image for fsck corruption tests.
    pub fn snapshot(&mut self) -> Result<MemDisk, ZeldError> {
        let count = self.dev.block_count();
        let mut copy = MemDisk::new(count);
        let mut block = [0u8; BLOCK_SIZE];
        for lba in 0..count {
            self.dev.read_block(lba, &mut block)?;
            copy.write_block(lba, &block)?;
        }
        Ok(copy)
    }

    /// Test hook: makes `to` reference the same data run as `from`.
    pub fn inject_cross_link(&mut self, from: u32, to: u32) -> Result<(), ZeldError> {
        let source = self.read_inode(from)?;
        let mut target = self.read_inode(to)?;
        target.first_block = source.first_block;
        target.block_count = source.block_count;
        target.size = source.size;
        self.write_inode(to, target)
    }

    /// Runs an fsck pass and reports structural errors.
    pub fn fsck(&mut self) -> Result<FsckReport, ZeldError> {
        let mut report = FsckReport {
            total_blocks: self.total_blocks,
            data_blocks: Self::data_blocks(self.total_blocks),
            free_blocks: self.free_blocks,
            bitmap_used: 0,
            inodes_used: 0,
            files: 0,
            dirs: 0,
            entries: 0,
            errors: 0,
        };

        let mut superblock = [0u8; BLOCK_SIZE];
        self.dev.read_block(0, &mut superblock)?;
        if &superblock[0..8] != MAGIC
            || u32::from_le_bytes(superblock[8..12].try_into().unwrap()) != VERSION
            || u32::from_le_bytes(superblock[16..20].try_into().unwrap()) != self.total_blocks
            || u32::from_le_bytes(superblock[64..68].try_into().unwrap())
                != fnv1a(&superblock[0..64])
        {
            report.errors += 1;
        }

        let bitmap = self.read_bitmap()?;
        for index in 0..report.data_blocks {
            if Self::bitmap_test(&bitmap, index) {
                report.bitmap_used += 1;
            }
        }
        if report.bitmap_used > report.data_blocks
            || report.free_blocks != report.data_blocks - report.bitmap_used
        {
            report.errors += 1;
        }

        let mut claimed = vec![u32::MAX; report.data_blocks as usize];
        let mut names: Vec<String> = Vec::new();
        let mut root = None;
        let mut entry_inodes: Vec<(u32, String)> = Vec::new();

        for index in 0..INODE_COUNT {
            let inode = match self.read_inode(index) {
                Ok(inode) => inode,
                Err(_) => {
                    report.errors += 1;
                    continue;
                }
            };
            match inode.mode {
                MODE_FREE => {
                    if inode.links != 0 || inode.size != 0 || inode.block_count != 0 {
                        report.errors += 1;
                    }
                }
                MODE_FILE | MODE_DIR => {
                    report.inodes_used += 1;
                    if inode.mode == MODE_FILE {
                        report.files += 1;
                    } else {
                        report.dirs += 1;
                    }
                    if inode.links == 0 || inode.parent >= INODE_COUNT {
                        report.errors += 1;
                    }
                    let expected_blocks = (inode.size as u64).div_ceil(BLOCK_SIZE as u64) as u32;
                    if inode.block_count != expected_blocks && inode.mode == MODE_FILE {
                        report.errors += 1;
                    }
                    if inode.mode == MODE_DIR && inode.size % DIR_ENTRY_SIZE as u32 != 0 {
                        report.errors += 1;
                    }
                    if inode.block_count > 0 {
                        let offset = inode.first_block.checked_sub(DATA_START);
                        let end = offset.map(|off| off + inode.block_count);
                        if offset.is_none() || end.is_none() || end.unwrap() > report.data_blocks {
                            report.errors += 1;
                            continue;
                        }
                        let offset = offset.unwrap();
                        for block in offset..offset + inode.block_count {
                            if !Self::bitmap_test(&bitmap, block) {
                                report.errors += 1;
                            }
                            if claimed[block as usize] != u32::MAX {
                                report.errors += 1; // Cross-linked block.
                            } else {
                                claimed[block as usize] = index;
                            }
                        }
                    }
                    if index == ROOT_INODE {
                        root = Some(inode);
                    }
                }
                _ => report.errors += 1,
            }
        }

        match root {
            Some(inode) if inode.mode == MODE_DIR && inode.parent == ROOT_INODE => {}
            _ => report.errors += 1,
        }

        if let Ok(entries) = self.root_entries() {
            report.entries = entries.len() as u32;
            for (inode_index, name) in entries {
                if inode_index >= INODE_COUNT || name.is_empty() || name.len() > MAX_NAME {
                    report.errors += 1;
                    continue;
                }
                if names.iter().any(|existing| existing == &name) {
                    report.errors += 1;
                }
                names.push(name.clone());
                match self.read_inode(inode_index) {
                    Ok(inode) if inode.mode != MODE_FREE && inode.parent == ROOT_INODE => {}
                    _ => report.errors += 1,
                }
                entry_inodes.push((inode_index, name));
            }
        } else {
            report.errors += 1;
        }

        for index in 0..INODE_COUNT {
            if index == ROOT_INODE {
                continue;
            }
            if let Ok(inode) = self.read_inode(index)
                && inode.mode != MODE_FREE
                && !entry_inodes.iter().any(|(entry, _)| *entry == index)
            {
                report.errors += 1; // Orphan inode.
            }
        }

        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_fs() -> ZeldFs {
        let mut disk = MemDisk::new(256);
        ZeldFs::format(&mut disk).unwrap();
        let mut fs = ZeldFs::mount(Box::new(disk)).unwrap();
        fs.create_file("hello.txt", b"Merhaba Zeld!").unwrap();
        fs.create_file("notes.txt", &[0xAB; 1000]).unwrap();
        fs
    }

    fn snapshot(fs: ZeldFs) -> MemDisk {
        let mut dev = fs.into_device();
        let count = dev.block_count();
        let mut copy = MemDisk::new(count);
        let mut block = [0u8; BLOCK_SIZE];
        for lba in 0..count {
            dev.read_block(lba, &mut block).unwrap();
            copy.write_block(lba, &block).unwrap();
        }
        copy
    }

    #[test]
    fn format_create_and_read_back() {
        let mut fs = sample_fs();
        assert_eq!(fs.list().unwrap(), vec!["hello.txt", "notes.txt"]);
        let inode = fs.lookup("hello.txt").unwrap();
        let mut out = [0u8; 64];
        let len = fs.read_file(inode, &mut out).unwrap();
        assert_eq!(&out[..len], b"Merhaba Zeld!");
        assert_eq!(fs.lookup("missing").unwrap_err(), ZeldError::NotFound);
    }

    #[test]
    fn fsck_accepts_clean_image() {
        let mut fs = sample_fs();
        let report = fs.fsck().unwrap();
        assert_eq!(report.errors, 0, "report: {report:?}");
        assert_eq!(report.files, 2);
        assert_eq!(report.entries, 2);
        assert_eq!(report.free_blocks + report.bitmap_used, report.data_blocks);
    }

    #[test]
    fn fsck_detects_superblock_bitmap_and_cross_link_corruption() {
        let clean = snapshot(sample_fs());

        let mut bad = clean.clone();
        bad.block_mut(0).unwrap()[0] ^= 0xFF;
        assert_eq!(
            ZeldFs::mount(Box::new(bad)).err(),
            Some(ZeldError::BadMagic)
        );

        let mut bad = clean.clone();
        bad.block_mut(BITMAP_BLOCK).unwrap()[0] &= 0xFE;
        let mut fs = ZeldFs::mount(Box::new(bad)).unwrap();
        assert!(fs.fsck().unwrap().errors > 0);

        let mut bad = clean.clone();
        let mut table = [0u8; BLOCK_SIZE];
        bad.read_block(INODE_TABLE_BLOCK, &mut table).unwrap();
        let mut raw = [0u8; INODE_SIZE];
        raw.copy_from_slice(&table[INODE_SIZE..2 * INODE_SIZE]);
        let first = Inode::decode(&raw).unwrap();
        raw.copy_from_slice(&table[2 * INODE_SIZE..3 * INODE_SIZE]);
        let mut second = Inode::decode(&raw).unwrap();
        raw.copy_from_slice(&table[2 * INODE_SIZE..3 * INODE_SIZE]);
        second.first_block = first.first_block;
        second.block_count = first.block_count;
        second.size = first.size;
        second.encode(&mut raw);
        table[2 * INODE_SIZE..3 * INODE_SIZE].copy_from_slice(&raw);
        bad.write_block(INODE_TABLE_BLOCK, &table).unwrap();
        let mut fs = ZeldFs::mount(Box::new(bad)).unwrap();
        assert!(fs.fsck().unwrap().errors > 0);
    }

    #[test]
    fn rejects_duplicate_and_invalid_names() {
        let mut fs = sample_fs();
        assert_eq!(
            fs.create_file("hello.txt", b"again").unwrap_err(),
            ZeldError::Exists
        );
        assert_eq!(
            fs.create_file("bad/name", b"x").unwrap_err(),
            ZeldError::BadName
        );
        assert_eq!(fs.create_file("", b"x").unwrap_err(), ZeldError::BadName);
    }
}
