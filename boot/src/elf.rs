//! Clean-room ELF64 parser and `PT_LOAD` validator for `zeld-boot`.

use zeld_abi::KERNEL_VIRT_BASE;

const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];
const EI_CLASS_64: u8 = 2;
const EI_DATA_LE: u8 = 1;
const EI_VERSION_CURRENT: u8 = 1;
const ET_EXEC: u16 = 2;
const EM_X86_64: u16 = 62;
const PT_LOAD: u32 = 1;
const MIN_EHDR_SIZE: usize = 64;
const MIN_PHDR_SIZE: usize = 56;
const PAGE_SIZE: u64 = 4096;

/// Errors returned while parsing or validating a kernel ELF64 image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElfError {
    TooSmall,
    BadMagic,
    UnsupportedClass,
    UnsupportedEndianness,
    UnsupportedVersion,
    UnsupportedType,
    UnsupportedArch,
    BadProgramHeaderTable,
    NoLoadSegments,
    SegmentOutOfBounds,
    SegmentOverflow,
    NonHigherHalfSegment,
    EntryOutsideSegments,
}

/// Parsed `PT_LOAD` segment descriptor from an ELF64 image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadSegment {
    pub vaddr: u64,
    pub offset: usize,
    pub filesz: usize,
    pub memsz: usize,
    pub flags: u32,
}

/// Parsed ELF64 image view backed by the caller's byte slice.
pub struct Elf64Image<'a> {
    bytes: &'a [u8],
    entry: u64,
    phoff: usize,
    phentsize: usize,
    phnum: usize,
    min_vaddr: u64,
    max_vaddr: u64,
}

impl<'a> Elf64Image<'a> {
    /// Parses and validates an ELF64 executable targeting higher-half x86_64.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, ElfError> {
        if bytes.len() < MIN_EHDR_SIZE {
            return Err(ElfError::TooSmall);
        }
        if bytes[0..4] != ELF_MAGIC {
            return Err(ElfError::BadMagic);
        }
        if bytes[4] != EI_CLASS_64 {
            return Err(ElfError::UnsupportedClass);
        }
        if bytes[5] != EI_DATA_LE {
            return Err(ElfError::UnsupportedEndianness);
        }
        if bytes[6] != EI_VERSION_CURRENT {
            return Err(ElfError::UnsupportedVersion);
        }

        let e_type = read_u16(bytes, 16)?;
        if e_type != ET_EXEC {
            return Err(ElfError::UnsupportedType);
        }
        let e_machine = read_u16(bytes, 18)?;
        if e_machine != EM_X86_64 {
            return Err(ElfError::UnsupportedArch);
        }
        let e_version = read_u32(bytes, 20)?;
        if e_version != 1 {
            return Err(ElfError::UnsupportedVersion);
        }

        let entry = read_u64(bytes, 24)?;
        let phoff_u64 = read_u64(bytes, 32)?;
        let phentsize = usize::from(read_u16(bytes, 54)?);
        let phnum = usize::from(read_u16(bytes, 56)?);

        if phnum == 0 || phentsize < MIN_PHDR_SIZE {
            return Err(ElfError::BadProgramHeaderTable);
        }
        let phoff = usize::try_from(phoff_u64).map_err(|_| ElfError::BadProgramHeaderTable)?;
        let ph_bytes = phnum
            .checked_mul(phentsize)
            .ok_or(ElfError::BadProgramHeaderTable)?;
        let ph_end = phoff
            .checked_add(ph_bytes)
            .ok_or(ElfError::BadProgramHeaderTable)?;
        if ph_end > bytes.len() {
            return Err(ElfError::BadProgramHeaderTable);
        }

        let mut min_vaddr = u64::MAX;
        let mut max_vaddr = 0u64;
        let mut load_count = 0usize;
        let mut entry_covered = false;

        for idx in 0..phnum {
            let base = phoff + idx * phentsize;
            let p_type = read_u32(bytes, base)?;
            if p_type != PT_LOAD {
                continue;
            }
            let p_flags = read_u32(bytes, base + 4)?;
            let p_offset = read_u64(bytes, base + 8)?;
            let p_vaddr = read_u64(bytes, base + 16)?;
            let p_filesz = read_u64(bytes, base + 32)?;
            let p_memsz = read_u64(bytes, base + 40)?;
            let _ = p_flags;

            if p_memsz == 0 {
                continue;
            }
            if p_filesz > p_memsz {
                return Err(ElfError::SegmentOverflow);
            }
            if p_vaddr < KERNEL_VIRT_BASE {
                return Err(ElfError::NonHigherHalfSegment);
            }

            let file_end = p_offset
                .checked_add(p_filesz)
                .ok_or(ElfError::SegmentOverflow)?;
            if file_end > bytes.len() as u64 {
                return Err(ElfError::SegmentOutOfBounds);
            }

            let seg_end = p_vaddr
                .checked_add(p_memsz)
                .ok_or(ElfError::SegmentOverflow)?;
            if entry >= p_vaddr && entry < seg_end {
                entry_covered = true;
            }

            let aligned_start = align_down(p_vaddr, PAGE_SIZE);
            let aligned_end = align_up(seg_end, PAGE_SIZE).ok_or(ElfError::SegmentOverflow)?;
            min_vaddr = min_vaddr.min(aligned_start);
            max_vaddr = max_vaddr.max(aligned_end);
            load_count += 1;
        }

        if load_count == 0 {
            return Err(ElfError::NoLoadSegments);
        }
        if !entry_covered {
            return Err(ElfError::EntryOutsideSegments);
        }

        Ok(Self {
            bytes,
            entry,
            phoff,
            phentsize,
            phnum,
            min_vaddr,
            max_vaddr,
        })
    }

    /// Virtual entry point address (`e_entry`).
    #[must_use]
    pub const fn entry(&self) -> u64 {
        self.entry
    }

    /// Lowest page-aligned virtual address across all `PT_LOAD` segments.
    #[must_use]
    pub const fn min_vaddr(&self) -> u64 {
        self.min_vaddr
    }

    /// Highest page-aligned exclusive virtual address across all `PT_LOAD` segments.
    #[must_use]
    pub const fn max_vaddr(&self) -> u64 {
        self.max_vaddr
    }

    /// Total page-aligned virtual span in bytes.
    #[must_use]
    pub const fn image_size(&self) -> u64 {
        self.max_vaddr - self.min_vaddr
    }

    /// Iterates over all non-empty `PT_LOAD` segments.
    pub fn load_segments(&self) -> impl Iterator<Item = LoadSegment> + '_ {
        (0..self.phnum).filter_map(move |idx| {
            let base = self.phoff + idx * self.phentsize;
            let p_type = read_u32(self.bytes, base).ok()?;
            if p_type != PT_LOAD {
                return None;
            }
            let flags = read_u32(self.bytes, base + 4).ok()?;
            let offset = usize::try_from(read_u64(self.bytes, base + 8).ok()?).ok()?;
            let vaddr = read_u64(self.bytes, base + 16).ok()?;
            let filesz = usize::try_from(read_u64(self.bytes, base + 32).ok()?).ok()?;
            let memsz = usize::try_from(read_u64(self.bytes, base + 40).ok()?).ok()?;
            if memsz == 0 {
                return None;
            }
            Some(LoadSegment {
                vaddr,
                offset,
                filesz,
                memsz,
                flags,
            })
        })
    }

    /// Returns the raw file slice for a validated [`LoadSegment`].
    #[must_use]
    pub fn segment_bytes(&self, seg: LoadSegment) -> &[u8] {
        &self.bytes[seg.offset..seg.offset + seg.filesz]
    }
}

const fn align_down(addr: u64, align: u64) -> u64 {
    addr & !(align - 1)
}

const fn align_up(addr: u64, align: u64) -> Option<u64> {
    let mask = align - 1;
    match addr.checked_add(mask) {
        Some(v) => Some(v & !mask),
        None => None,
    }
}

fn read_u16(bytes: &[u8], off: usize) -> Result<u16, ElfError> {
    let slice = bytes.get(off..off + 2).ok_or(ElfError::TooSmall)?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], off: usize) -> Result<u32, ElfError> {
    let slice = bytes.get(off..off + 4).ok_or(ElfError::TooSmall)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64(bytes: &[u8], off: usize) -> Result<u64, ElfError> {
    let slice = bytes.get(off..off + 8).ok_or(ElfError::TooSmall)?;
    Ok(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_minimal_elf(vaddr: u64, entry: u64, filesz: u64, memsz: u64) -> Vec<u8> {
        let mut buf = vec![0u8; 256];
        buf[0..4].copy_from_slice(&ELF_MAGIC);
        buf[4] = EI_CLASS_64;
        buf[5] = EI_DATA_LE;
        buf[6] = EI_VERSION_CURRENT;
        buf[16..18].copy_from_slice(&ET_EXEC.to_le_bytes());
        buf[18..20].copy_from_slice(&EM_X86_64.to_le_bytes());
        buf[20..24].copy_from_slice(&1u32.to_le_bytes());
        buf[24..32].copy_from_slice(&entry.to_le_bytes());
        buf[32..40].copy_from_slice(&64u64.to_le_bytes()); // phoff
        buf[54..56].copy_from_slice(&56u16.to_le_bytes()); // phentsize
        buf[56..58].copy_from_slice(&1u16.to_le_bytes()); // phnum

        let ph = 64;
        buf[ph..ph + 4].copy_from_slice(&PT_LOAD.to_le_bytes());
        buf[ph + 4..ph + 8].copy_from_slice(&5u32.to_le_bytes()); // PF_R | PF_X
        buf[ph + 8..ph + 16].copy_from_slice(&128u64.to_le_bytes()); // p_offset
        buf[ph + 16..ph + 24].copy_from_slice(&vaddr.to_le_bytes());
        buf[ph + 24..ph + 32].copy_from_slice(&vaddr.to_le_bytes());
        buf[ph + 32..ph + 40].copy_from_slice(&filesz.to_le_bytes());
        buf[ph + 40..ph + 48].copy_from_slice(&memsz.to_le_bytes());
        buf[ph + 48..ph + 56].copy_from_slice(&4096u64.to_le_bytes());
        buf[128..132].copy_from_slice(&[0xCC, 0x90, 0xEB, 0xFE]);
        buf
    }

    #[test]
    fn parses_valid_higher_half_elf() {
        let raw = build_minimal_elf(KERNEL_VIRT_BASE, KERNEL_VIRT_BASE + 0x10, 64, 8192);
        let img = Elf64Image::parse(&raw).expect("valid ELF");
        assert_eq!(img.entry(), KERNEL_VIRT_BASE + 0x10);
        assert_eq!(img.min_vaddr(), KERNEL_VIRT_BASE);
        assert_eq!(img.max_vaddr(), KERNEL_VIRT_BASE + 8192);
        assert_eq!(img.image_size(), 8192);
        let segs: Vec<_> = img.load_segments().collect();
        assert_eq!(segs.len(), 1);
        assert_eq!(&img.segment_bytes(segs[0])[..4], &[0xCC, 0x90, 0xEB, 0xFE]);
    }

    #[test]
    fn rejects_bad_magic_and_low_segments_and_entry_outside() {
        let mut bad_magic = build_minimal_elf(KERNEL_VIRT_BASE, KERNEL_VIRT_BASE, 16, 16);
        bad_magic[0] = 0;
        assert_eq!(
            Elf64Image::parse(&bad_magic).err(),
            Some(ElfError::BadMagic)
        );

        let low = build_minimal_elf(0x20_0000, 0x20_0000, 16, 16);
        assert_eq!(
            Elf64Image::parse(&low).err(),
            Some(ElfError::NonHigherHalfSegment)
        );

        let bad_entry = build_minimal_elf(KERNEL_VIRT_BASE, KERNEL_VIRT_BASE + 0x2000, 16, 16);
        assert_eq!(
            Elf64Image::parse(&bad_entry).err(),
            Some(ElfError::EntryOutsideSegments)
        );

        let filesz_gt_memsz = build_minimal_elf(KERNEL_VIRT_BASE, KERNEL_VIRT_BASE, 64, 32);
        assert_eq!(
            Elf64Image::parse(&filesz_gt_memsz).err(),
            Some(ElfError::SegmentOverflow)
        );
    }
}
