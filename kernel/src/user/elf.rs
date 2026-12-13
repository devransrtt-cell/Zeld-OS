//! ELF64 parser and the Stage 6 ELF gate.
//!
//! Groundwork for the Linux ABI stage: parse real ELF64 executables, validate
//! program headers, and prove the on-disk kernel ELF has a sane loadable image
//! (entry point inside an executable PT_LOAD segment).

extern crate alloc;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::fs::fat32;

const ELF_MAGIC: [u8; 4] = [0x7F, b'E', b'L', b'F'];
const ELFCLASS64: u8 = 2;
const ELFDATA2LSB: u8 = 1;
const ET_EXEC: u16 = 2;
const ET_DYN: u16 = 3;
const EM_X86_64: u16 = 62;
const PT_LOAD: u32 = 1;
const PT_INTERP: u32 = 3;
const PT_DYNAMIC: u32 = 2;
const PF_X: u32 = 0x1;
const PF_W: u32 = 0x2;
const EHDR_SIZE: usize = 64;
const PHDR_SIZE: usize = 56;
const MAX_PHDRS: u16 = 64;

/// Dynamic section tag constants.
const DT_NULL: u64 = 0;
const DT_NEEDED: u64 = 1;
const _DT_PLTRELSZ: u64 = 2;
const _DT_PLTGOT: u64 = 3;
const _DT_HASH: u64 = 4;
const DT_STRTAB: u64 = 5;
const _DT_SYMTAB: u64 = 6;
const _DT_RELA: u64 = 7;
const _DT_RELASZ: u64 = 8;
const _DT_RELAENT: u64 = 9;
const DT_STRSZ: u64 = 10;
const _DT_SYMENT: u64 = 11;
const _DT_INIT: u64 = 12;
const _DT_FINI: u64 = 13;
const _DT_SONAME: u64 = 14;
const _DT_RPATH: u64 = 15;
const _DT_SYMBOLIC: u64 = 16;
const _DT_REL: u64 = 17;
const _DT_RELSZ: u64 = 18;
const _DT_RELENT: u64 = 19;
const _DT_PLTREL: u64 = 20;
const _DT_DEBUG: u64 = 21;
const _DT_TEXTREL: u64 = 22;
const _DT_JMPREL: u64 = 23;
const _DT_BIND_NOW: u64 = 24;
const _DT_INIT_ARRAY: u64 = 25;
const _DT_FINI_ARRAY: u64 = 26;
const _DT_INIT_ARRAYSZ: u64 = 27;
const _DT_FINI_ARRAYSZ: u64 = 28;
const _DT_RUNPATH: u64 = 29;
const _DT_FLAGS: u64 = 30;
const _DT_ENCODING: u64 = 32;
const _DT_PREINIT_ARRAY: u64 = 32;
const _DT_PREINIT_ARRAYSZ: u64 = 33;
const _DT_SYMTAB_SHNDX: u64 = 34;
const DYN_ENTRY_SIZE: usize = 16;

/// ELF parsing error taxonomy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElfError {
    Io,
    TooSmall,
    BadMagic,
    BadClass,
    BadEndian,
    BadType,
    BadMachine,
    BadHeader,
    BadSegment,
    BadEntry,
    TooManySegments,
}

/// One PT_LOAD program header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadSegment {
    pub vaddr: u64,
    pub memsz: u64,
    pub filesz: u64,
    pub offset: u64,
    pub flags: u32,
}

impl LoadSegment {
    #[must_use]
    pub fn executable(&self) -> bool {
        self.flags & PF_X != 0
    }

    #[must_use]
    pub fn writable(&self) -> bool {
        self.flags & PF_W != 0
    }

    #[must_use]
    pub fn contains(&self, addr: u64) -> bool {
        addr >= self.vaddr && addr < self.vaddr.saturating_add(self.memsz)
    }
}

/// A single dynamic section entry (DT_*).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DynamicEntry {
    pub tag: u64,
    pub val: u64,
}

impl DynamicEntry {
    #[must_use]
    pub fn is_needed(&self) -> bool {
        self.tag == DT_NEEDED
    }
    #[must_use]
    pub fn needed_offset(&self) -> u32 {
        self.val as u32
    }
}

/// Parsed ELF64 image summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfImage {
    pub entry: u64,
    pub segments: Vec<LoadSegment>,
    pub interpreter: Option<String>,
    pub dynamic: Vec<DynamicEntry>,
    pub dynstr_offset: u64,
    pub dynstr_size: u64,
}

impl ElfImage {
    #[must_use]
    pub fn total_memsz(&self) -> u64 {
        self.segments.iter().map(|segment| segment.memsz).sum()
    }

    #[must_use]
    pub fn executable_bytes(&self) -> u64 {
        self.segments
            .iter()
            .filter(|segment| segment.executable())
            .map(|segment| segment.memsz)
            .sum()
    }

    #[must_use]
    pub fn writable_bytes(&self) -> u64 {
        self.segments
            .iter()
            .filter(|segment| segment.writable())
            .map(|segment| segment.memsz)
            .sum()
    }

    #[must_use]
    pub fn entry_in_executable(&self) -> bool {
        self.segments
            .iter()
            .any(|segment| segment.executable() && segment.contains(self.entry))
    }

    /// Returns the list of needed shared libraries (DT_NEEDED) by reading
    /// the string table at `dynstr_offset` with size `dynstr_size`.
    pub fn needed_libraries(&self, file_data: &[u8]) -> alloc::vec::Vec<alloc::string::String> {
        let mut libs = alloc::vec::Vec::new();
        if self.dynstr_offset == 0 || self.dynstr_size == 0 {
            return libs;
        }
        let start = self.dynstr_offset as usize;
        let end = start.saturating_add(self.dynstr_size as usize);
        if end > file_data.len() {
            return libs;
        }
        let strtab = &file_data[start..end];
        for entry in &self.dynamic {
            if entry.is_needed() {
                let offset = entry.needed_offset() as usize;
                if offset < strtab.len() {
                    let null_pos = strtab[offset..]
                        .iter()
                        .position(|b| *b == 0)
                        .unwrap_or(strtab.len() - offset);
                    let name = core::str::from_utf8(&strtab[offset..offset + null_pos]);
                    if let Ok(name) = name {
                        libs.push(alloc::string::ToString::to_string(name));
                    }
                }
            }
        }
        libs
    }
}

fn u16_at(bytes: &[u8], off: usize) -> Result<u16, ElfError> {
    let raw = bytes.get(off..off + 2).ok_or(ElfError::BadHeader)?;
    Ok(u16::from_le_bytes([raw[0], raw[1]]))
}

fn u32_at(bytes: &[u8], off: usize) -> Result<u32, ElfError> {
    let raw = bytes.get(off..off + 4).ok_or(ElfError::BadHeader)?;
    Ok(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn u64_at(bytes: &[u8], off: usize) -> Result<u64, ElfError> {
    let raw = bytes.get(off..off + 8).ok_or(ElfError::BadHeader)?;
    Ok(u64::from_le_bytes([
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
    ]))
}

/// Parses an ELF64 x86_64 executable and returns its loadable segments.
pub fn parse_elf64(bytes: &[u8]) -> Result<ElfImage, ElfError> {
    if bytes.len() < EHDR_SIZE {
        return Err(ElfError::TooSmall);
    }
    if bytes[0..4] != ELF_MAGIC {
        return Err(ElfError::BadMagic);
    }
    if bytes[4] != ELFCLASS64 {
        return Err(ElfError::BadClass);
    }
    if bytes[5] != ELFDATA2LSB {
        return Err(ElfError::BadEndian);
    }
    let e_type = u16_at(bytes, 16)?;
    if e_type != ET_EXEC && e_type != ET_DYN {
        return Err(ElfError::BadType);
    }
    if u16_at(bytes, 18)? != EM_X86_64 {
        return Err(ElfError::BadMachine);
    }
    let entry = u64_at(bytes, 24)?;
    let phoff = u64_at(bytes, 32)?;
    let phentsize = u16_at(bytes, 54)?;
    let phnum = u16_at(bytes, 56)?;
    if phentsize as usize != PHDR_SIZE || phnum == 0 {
        return Err(ElfError::BadHeader);
    }
    if phnum > MAX_PHDRS {
        return Err(ElfError::TooManySegments);
    }

    let table_end = phoff
        .checked_add(u64::from(phnum) * PHDR_SIZE as u64)
        .ok_or(ElfError::BadHeader)?;
    if table_end > bytes.len() as u64 {
        return Err(ElfError::BadHeader);
    }

    let mut segments = Vec::new();
    let mut interpreter = None;
    let mut dynamic = Vec::new();
    let mut dynstr_offset = 0u64;
    let mut dynstr_size = 0u64;

    for index in 0..phnum {
        let base = (phoff as usize) + usize::from(index) * PHDR_SIZE;
        let header = &bytes[base..base + PHDR_SIZE];
        let ptype = u32_at(header, 0)?;
        if ptype == PT_LOAD {
            let offset = u64_at(header, 8)?;
            let vaddr = u64_at(header, 16)?;
            let filesz = u64_at(header, 32)?;
            let memsz = u64_at(header, 40)?;
            let flags = u32_at(header, 4)?;
            if filesz > memsz
                || offset
                    .checked_add(filesz)
                    .is_none_or(|end| end > bytes.len() as u64)
                || vaddr.checked_add(memsz).is_none()
                || vaddr == 0
            {
                return Err(ElfError::BadSegment);
            }
            segments.push(LoadSegment {
                vaddr,
                memsz,
                filesz,
                offset,
                flags,
            });
        } else if ptype == PT_INTERP {
            let offset = u64_at(header, 8)?;
            let filesz = u64_at(header, 32)?;
            let start = offset as usize;
            let end = start.saturating_add(filesz as usize);
            if end > bytes.len() {
                return Err(ElfError::BadHeader);
            }
            let raw = &bytes[start..end];
            let len = raw.iter().position(|byte| *byte == 0).unwrap_or(raw.len());
            interpreter = core::str::from_utf8(&raw[..len])
                .ok()
                .map(alloc::string::ToString::to_string);
        } else if ptype == PT_DYNAMIC {
            let offset = u64_at(header, 8)?;
            let filesz = u64_at(header, 32)?;
            let start = offset as usize;
            let end = start.saturating_add(filesz as usize);
            if end > bytes.len() || filesz % DYN_ENTRY_SIZE as u64 != 0 {
                return Err(ElfError::BadHeader);
            }
            for i in (start..end).step_by(DYN_ENTRY_SIZE) {
                let tag = u64_at(bytes, i)?;
                let val = u64_at(bytes, i + 8)?;
                if tag == DT_NULL {
                    break;
                }
                if tag == DT_STRTAB {
                    dynstr_offset = val;
                } else if tag == DT_STRSZ {
                    dynstr_size = val;
                }
                dynamic.push(DynamicEntry { tag, val });
            }
        }
    }
    if segments.is_empty() {
        return Err(ElfError::BadSegment);
    }

    let image = ElfImage {
        entry,
        segments,
        interpreter,
        dynamic,
        dynstr_offset,
        dynstr_size,
    };
    if !image.entry_in_executable() {
        return Err(ElfError::BadEntry);
    }
    Ok(image)
}

/// Stage 6 ELF gate result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElfGateReport {
    pub segments: u32,
    pub entry: u64,
    pub total_memsz: u64,
    pub executable_bytes: u64,
    pub writable_bytes: u64,
}

/// Parses the real `\EFI\ZELD\KERNEL.ELF` image from the FAT32 ESP.
pub fn run_stage6_elf_gate() -> Result<ElfGateReport, ElfError> {
    let part = fat32::find_esp_partition().map_err(|_| ElfError::Io)?;
    let volume = fat32::mount(part).map_err(|_| ElfError::Io)?;
    let entry =
        fat32::resolve_path(&volume, &["EFI", "ZELD", "KERNEL.ELF"]).map_err(|_| ElfError::Io)?;
    let mut data = vec![0u8; entry.size as usize];
    let read = volume
        .read_file(entry, &mut data)
        .map_err(|_| ElfError::Io)?;
    data.truncate(read);

    let image = parse_elf64(&data)?;
    Ok(ElfGateReport {
        segments: image.segments.len() as u32,
        entry: image.entry,
        total_memsz: image.total_memsz(),
        executable_bytes: image.executable_bytes(),
        writable_bytes: image.writable_bytes(),
    })
}

impl ElfGateReport {
    /// Formats the one-line COM1 gate marker.
    #[must_use]
    pub fn serial_marker(&self) -> alloc::string::String {
        alloc::format!(
            "ZELD_STAGE6_ELF_OK segments={} entry=0x{:x} memsz={} exec={} writable={}",
            self.segments,
            self.entry,
            self.total_memsz,
            self.executable_bytes,
            self.writable_bytes
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_elf() -> Vec<u8> {
        let mut bytes = vec![0u8; EHDR_SIZE + PHDR_SIZE * 2];
        bytes[0..4].copy_from_slice(&ELF_MAGIC);
        bytes[4] = ELFCLASS64;
        bytes[5] = ELFDATA2LSB;
        bytes[6] = 1;
        bytes[16..18].copy_from_slice(&ET_EXEC.to_le_bytes());
        bytes[18..20].copy_from_slice(&EM_X86_64.to_le_bytes());
        bytes[24..32].copy_from_slice(&0x20_0000u64.to_le_bytes());
        bytes[32..40].copy_from_slice(&(EHDR_SIZE as u64).to_le_bytes());
        bytes[54..56].copy_from_slice(&(PHDR_SIZE as u16).to_le_bytes());
        bytes[56..58].copy_from_slice(&2u16.to_le_bytes());

        let first = EHDR_SIZE;
        bytes[first..first + 4].copy_from_slice(&PT_LOAD.to_le_bytes());
        bytes[first + 4..first + 8].copy_from_slice(&(PF_X | 0x4).to_le_bytes());
        bytes[first + 8..first + 16].copy_from_slice(&0u64.to_le_bytes());
        bytes[first + 16..first + 24].copy_from_slice(&0x20_0000u64.to_le_bytes());
        bytes[first + 32..first + 40].copy_from_slice(&128u64.to_le_bytes());
        bytes[first + 40..first + 48].copy_from_slice(&256u64.to_le_bytes());

        let second = EHDR_SIZE + PHDR_SIZE;
        bytes[second..second + 4].copy_from_slice(&PT_LOAD.to_le_bytes());
        bytes[second + 4..second + 8].copy_from_slice(&(PF_W | 0x4).to_le_bytes());
        bytes[second + 8..second + 16].copy_from_slice(&64u64.to_le_bytes());
        bytes[second + 16..second + 24].copy_from_slice(&0x21_0000u64.to_le_bytes());
        bytes[second + 32..second + 40].copy_from_slice(&64u64.to_le_bytes());
        bytes[second + 40..second + 48].copy_from_slice(&512u64.to_le_bytes());
        bytes
    }

    #[test]
    fn parses_valid_elf64_and_segment_stats() {
        let image = parse_elf64(&sample_elf()).unwrap();
        assert_eq!(image.entry, 0x20_0000);
        assert_eq!(image.segments.len(), 2);
        assert_eq!(image.total_memsz(), 256 + 512);
        assert_eq!(image.executable_bytes(), 256);
        assert_eq!(image.writable_bytes(), 512);
        assert_eq!(image.interpreter, None);
        assert!(image.entry_in_executable());
    }

    #[test]
    fn rejects_bad_magic_class_machine_and_entry() {
        let mut elf = sample_elf();
        elf[0] = 0;
        assert_eq!(parse_elf64(&elf).unwrap_err(), ElfError::BadMagic);

        let mut elf = sample_elf();
        elf[4] = 1;
        assert_eq!(parse_elf64(&elf).unwrap_err(), ElfError::BadClass);

        let mut elf = sample_elf();
        elf[18..20].copy_from_slice(&3u16.to_le_bytes());
        assert_eq!(parse_elf64(&elf).unwrap_err(), ElfError::BadMachine);

        let mut elf = sample_elf();
        elf[24..32].copy_from_slice(&0x99_0000u64.to_le_bytes());
        assert_eq!(parse_elf64(&elf).unwrap_err(), ElfError::BadEntry);
    }

    #[test]
    fn rejects_truncated_program_header_table() {
        let mut elf = sample_elf();
        elf[56..58].copy_from_slice(&8u16.to_le_bytes());
        assert_eq!(parse_elf64(&elf).unwrap_err(), ElfError::BadHeader);
        assert_eq!(parse_elf64(&elf[..32]).unwrap_err(), ElfError::TooSmall);
    }
}
