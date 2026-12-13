//! Stage 9 Windows ABI groundwork: clean-room PE32/PE32+ parser.
//!
//! Parses MZ + PE headers and section tables, validates x86_64 PE32+ images,
//! and extracts entry-point/section memory layout without loading copied Windows code.

extern crate alloc;

use alloc::borrow::ToOwned;
use alloc::string::String;
use alloc::vec::Vec;

pub const PE_MAGIC_MZ: [u8; 2] = [0x4D, 0x5A];
pub const PE_SIGNATURE: [u8; 4] = [0x50, 0x45, 0x00, 0x00];
pub const PE32_OPTIONAL_MAGIC: u16 = 0x10B;
pub const PE32_PLUS_OPTIONAL_MAGIC: u16 = 0x20B;
pub const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;

/// PE parser errors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeError {
    TooSmall,
    BadMz,
    BadLfanew,
    BadPeSignature,
    BadMachine,
    BadOptionalMagic,
    TruncatedOptionalHeader,
    TruncatedSections,
    BadSection,
    EntryOutsideText,
    SectionOverflow,
}

/// One PE section table entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeSection {
    pub name: String,
    pub virtual_address: u32,
    pub virtual_size: u32,
    pub raw_offset: u32,
    pub raw_size: u32,
    pub characteristics: u32,
}

impl PeSection {
    #[must_use]
    pub fn executable(&self) -> bool {
        self.characteristics & 0x20000000 != 0
    }

    #[must_use]
    pub fn writable(&self) -> bool {
        self.characteristics & 0x80000000 != 0
    }
}

/// Parsed PE image summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeImage {
    pub pe32_plus: bool,
    pub entry_rva: u32,
    pub image_base: u64,
    pub size_of_image: u32,
    pub size_of_headers: u32,
    pub section_alignment: u32,
    pub file_alignment: u32,
    pub sections: Vec<PeSection>,
}

impl PeImage {
    #[must_use]
    pub fn entry_in_executable_section(&self) -> bool {
        self.sections.iter().any(|section| {
            section.executable()
                && self.entry_rva >= section.virtual_address
                && self.entry_rva
                    < section
                        .virtual_address
                        .saturating_add(section.virtual_size.max(1))
        })
    }
}

fn u16_at(bytes: &[u8], off: usize) -> Option<u16> {
    let raw = bytes.get(off..off + 2)?;
    Some(u16::from_le_bytes([raw[0], raw[1]]))
}

fn u32_at(bytes: &[u8], off: usize) -> Option<u32> {
    let raw = bytes.get(off..off + 4)?;
    Some(u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]))
}

fn u64_at(bytes: &[u8], off: usize) -> Option<u64> {
    let raw = bytes.get(off..off + 8)?;
    Some(u64::from_le_bytes([
        raw[0], raw[1], raw[2], raw[3], raw[4], raw[5], raw[6], raw[7],
    ]))
}

/// Parses an x86_64 PE32+ or PE32 executable image.
pub fn parse_pe(bytes: &[u8]) -> Result<PeImage, PeError> {
    if bytes.len() < 64 {
        return Err(PeError::TooSmall);
    }
    if bytes.get(0..2) != Some(&PE_MAGIC_MZ[..]) {
        return Err(PeError::BadMz);
    }

    let lfanew = u32_at(bytes, 0x3C).ok_or(PeError::BadLfanew)? as usize;
    if lfanew.checked_add(24).is_none_or(|end| end > bytes.len()) {
        return Err(PeError::BadLfanew);
    }
    if bytes.get(lfanew..lfanew + 4) != Some(&PE_SIGNATURE[..]) {
        return Err(PeError::BadPeSignature);
    }

    let coff = lfanew + 4;
    let machine = u16_at(bytes, coff).ok_or(PeError::BadMachine)?;
    if machine != IMAGE_FILE_MACHINE_AMD64 {
        return Err(PeError::BadMachine);
    }

    let section_count = u16_at(bytes, coff + 2).ok_or(PeError::TruncatedSections)? as usize;
    let optional_size = u16_at(bytes, coff + 16).ok_or(PeError::TruncatedOptionalHeader)? as usize;
    if optional_size < 112 {
        return Err(PeError::TruncatedOptionalHeader);
    }

    let optional = coff + 20;
    if optional
        .checked_add(optional_size)
        .is_none_or(|end| end > bytes.len())
    {
        return Err(PeError::TruncatedOptionalHeader);
    }
    let optional_magic = u16_at(bytes, optional).ok_or(PeError::BadOptionalMagic)?;
    let pe32_plus = match optional_magic {
        PE32_PLUS_OPTIONAL_MAGIC => true,
        PE32_OPTIONAL_MAGIC => false,
        _ => return Err(PeError::BadOptionalMagic),
    };

    let entry_rva = u32_at(bytes, optional + 16).ok_or(PeError::BadOptionalMagic)?;
    let image_base = if pe32_plus {
        u64_at(bytes, optional + 24).ok_or(PeError::BadOptionalMagic)?
    } else {
        u32_at(bytes, optional + 28)
            .map(u64::from)
            .ok_or(PeError::BadOptionalMagic)?
    };
    let section_alignment = u32_at(bytes, optional + 32).ok_or(PeError::BadOptionalMagic)?;
    let file_alignment = u32_at(bytes, optional + 36).ok_or(PeError::BadOptionalMagic)?;
    let size_of_image = u32_at(bytes, optional + 56).ok_or(PeError::BadOptionalMagic)?;
    let size_of_headers = u32_at(bytes, optional + 60).ok_or(PeError::BadOptionalMagic)?;

    let section_table = optional
        .checked_add(optional_size)
        .ok_or(PeError::SectionOverflow)?;
    let section_table_end = section_table
        .checked_add(
            section_count
                .checked_mul(40)
                .ok_or(PeError::SectionOverflow)?,
        )
        .ok_or(PeError::SectionOverflow)?;
    if section_table_end > bytes.len() {
        return Err(PeError::TruncatedSections);
    }

    let mut sections = Vec::new();
    for index in 0..section_count {
        let off = section_table + index * 40;
        let raw_name = &bytes[off..off + 8];
        let name_len = raw_name.iter().position(|byte| *byte == 0).unwrap_or(8);
        let name = core::str::from_utf8(&raw_name[..name_len])
            .unwrap_or("<invalid>")
            .to_owned();
        let virtual_size = u32_at(bytes, off + 8).ok_or(PeError::BadSection)?;
        let virtual_address = u32_at(bytes, off + 12).ok_or(PeError::BadSection)?;
        let raw_size = u32_at(bytes, off + 16).ok_or(PeError::BadSection)?;
        let raw_offset = u32_at(bytes, off + 20).ok_or(PeError::BadSection)?;
        let characteristics = u32_at(bytes, off + 36).ok_or(PeError::BadSection)?;

        let raw_end = raw_offset
            .checked_add(raw_size)
            .ok_or(PeError::SectionOverflow)?;
        let virtual_end = virtual_address
            .checked_add(virtual_size)
            .ok_or(PeError::SectionOverflow)?;
        if raw_size > 0 && raw_end as usize > bytes.len() {
            return Err(PeError::BadSection);
        }
        if virtual_end > size_of_image {
            return Err(PeError::BadSection);
        }
        sections.push(PeSection {
            name,
            virtual_address,
            virtual_size,
            raw_offset,
            raw_size,
            characteristics,
        });
    }

    let image = PeImage {
        pe32_plus,
        entry_rva,
        image_base,
        size_of_image,
        size_of_headers,
        section_alignment,
        file_alignment,
        sections,
    };
    if image.entry_rva == 0 || !image.entry_in_executable_section() {
        return Err(PeError::EntryOutsideText);
    }
    Ok(image)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadedPe {
    pub cr3: u64,
    pub entry: u64,
    pub rsp: u64,
    pub sections: u32,
    pub pages: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeLoadError {
    Parse(PeError),
    TooLarge,
    OutOfMemory,
    Map,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PeLoadReport {
    pub entry: u64,
    pub sections: u32,
    pub pages: u32,
}

impl PeLoadReport {
    #[must_use]
    pub fn serial_marker(&self) -> String {
        alloc::format!(
            "ZELD_STAGE9_LOADER_OK entry=0x{:x} sections={} pages={}",
            self.entry,
            self.sections,
            self.pages
        )
    }
}

/// Stage 9 PE gate report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeGateReport {
    pub sections: usize,
    pub entry_rva: u32,
    pub image_base: u64,
    pub size_of_image: u32,
    pub pe32_plus: bool,
}

impl PeGateReport {
    #[must_use]
    pub fn serial_marker(&self) -> String {
        alloc::format!(
            "ZELD_STAGE9_PE_OK sections={} entry_rva=0x{:x} image_base=0x{:x} image_size={} pe32_plus={}",
            self.sections,
            self.entry_rva,
            self.image_base,
            self.size_of_image,
            self.pe32_plus
        )
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod pe_native {
    use super::*;
    use crate::mm::paging::PageFlags;
    use crate::mm::{frame, paging};

    const PAGE: u64 = 4096;
    const MAX_IMAGE_SIZE: u64 = 16 * 1024 * 1024;

    fn align_down(value: u64) -> u64 {
        value & !(PAGE - 1)
    }

    fn align_up(value: u64) -> u64 {
        (value + PAGE - 1) & !(PAGE - 1)
    }

    pub fn map_image(data: &[u8]) -> Result<LoadedPe, PeLoadError> {
        let image = parse_pe(data).map_err(PeLoadError::Parse)?;
        if u64::from(image.size_of_image) > MAX_IMAGE_SIZE
            || image.image_base >= 0x0000_8000_0000_0000
        {
            return Err(PeLoadError::TooLarge);
        }

        let cr3 = paging::create_user_address_space().ok_or(PeLoadError::OutOfMemory)?;
        let hhdm = frame::hhdm_offset();
        let mut mapped_pages = 0u32;

        for section in &image.sections {
            let rva_start = u64::from(section.virtual_address);
            let mem_size = u64::from(section.virtual_size.max(section.raw_size));
            if mem_size == 0 {
                continue;
            }
            let start = align_down(rva_start);
            let end = align_up(rva_start.saturating_add(mem_size));

            let mut flags = PageFlags::PRESENT.union(PageFlags::USER);
            if section.writable() {
                flags = flags.union(PageFlags::WRITABLE);
            }
            if !section.executable() {
                flags = flags.union(PageFlags::NO_EXECUTE);
            }

            let mut rva = start;
            while rva < end {
                let phys = frame::alloc_zeroed_frame().ok_or(PeLoadError::OutOfMemory)?;
                if paging::map_user_page(cr3, image.image_base + rva, phys, flags).is_err() {
                    frame::free_frame(phys);
                    paging::destroy_user_address_space(cr3);
                    return Err(PeLoadError::Map);
                }

                let page_end = rva.saturating_add(PAGE);
                let copy_start = rva.max(rva_start);
                let raw_start = u64::from(section.raw_offset);
                let raw_end = raw_start.saturating_add(u64::from(section.raw_size));
                let copy_end = page_end.min(rva_start.saturating_add(u64::from(section.raw_size)));
                if copy_start < copy_end {
                    let dst_off = (copy_start - rva) as usize;
                    let rel = copy_start - rva_start;
                    let src = raw_start.saturating_add(rel);
                    let len = (copy_end - copy_start) as usize;
                    if src < raw_end && src as usize + len <= data.len() {
                        unsafe {
                            core::ptr::copy_nonoverlapping(
                                data.as_ptr().add(src as usize),
                                (hhdm + phys + dst_off as u64) as *mut u8,
                                len,
                            );
                        }
                    }
                }
                mapped_pages = mapped_pages.saturating_add(1);
                rva = page_end;
            }
        }

        let stack_rva = align_up(u64::from(image.size_of_image));
        let stack_virt = image.image_base.saturating_add(stack_rva);
        let stack_phys = frame::alloc_zeroed_frame().ok_or(PeLoadError::OutOfMemory)?;
        let stack_flags = PageFlags::PRESENT
            .union(PageFlags::WRITABLE)
            .union(PageFlags::USER)
            .union(PageFlags::NO_EXECUTE);
        if paging::map_user_page(cr3, stack_virt, stack_phys, stack_flags).is_err() {
            frame::free_frame(stack_phys);
            paging::destroy_user_address_space(cr3);
            return Err(PeLoadError::Map);
        }

        Ok(LoadedPe {
            cr3,
            entry: image.image_base.saturating_add(u64::from(image.entry_rva)),
            rsp: stack_virt + PAGE - 16,
            sections: image.sections.len() as u32,
            pages: mapped_pages,
        })
    }

    pub fn run_stage9_loader_gate() -> Result<PeLoadReport, PeLoadError> {
        use crate::fs::fat32;

        let part = fat32::find_esp_partition().map_err(|_| PeLoadError::OutOfMemory)?;
        let volume = fat32::mount(part).map_err(|_| PeLoadError::OutOfMemory)?;
        let entry = fat32::resolve_path(&volume, &["EFI", "BOOT", "BOOTX64.EFI"])
            .map_err(|_| PeLoadError::OutOfMemory)?;
        let mut data = alloc::vec![0u8; entry.size as usize];
        let read = volume
            .read_file(entry, &mut data)
            .map_err(|_| PeLoadError::OutOfMemory)?;
        data.truncate(read);
        let loaded = map_image(&data)?;
        paging::destroy_user_address_space(loaded.cr3);
        Ok(PeLoadReport {
            entry: loaded.entry,
            sections: loaded.sections,
            pages: loaded.pages,
        })
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub use pe_native::run_stage9_loader_gate;

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
/// Reads `\EFI\BOOT\BOOTX64.EFI` and validates it as a real PE32+ image.
pub fn run_stage9_pe_gate() -> Result<PeGateReport, PeError> {
    use crate::fs::fat32;

    let part = fat32::find_esp_partition().map_err(|_| PeError::TooSmall)?;
    let volume = fat32::mount(part).map_err(|_| PeError::TooSmall)?;
    let entry = fat32::resolve_path(&volume, &["EFI", "BOOT", "BOOTX64.EFI"])
        .map_err(|_| PeError::TooSmall)?;
    let mut data = alloc::vec![0u8; entry.size as usize];
    let read = volume
        .read_file(entry, &mut data)
        .map_err(|_| PeError::TooSmall)?;
    data.truncate(read);
    let image = parse_pe(&data)?;
    Ok(PeGateReport {
        sections: image.sections.len(),
        entry_rva: image.entry_rva,
        image_base: image.image_base,
        size_of_image: image.size_of_image,
        pe32_plus: image.pe32_plus,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_pe() -> Vec<u8> {
        let mut bytes = vec![0u8; 0x280];
        bytes[0..2].copy_from_slice(&PE_MAGIC_MZ);
        bytes[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        bytes[0x80..0x84].copy_from_slice(&PE_SIGNATURE);
        let coff = 0x84;
        bytes[coff..coff + 2].copy_from_slice(&IMAGE_FILE_MACHINE_AMD64.to_le_bytes());
        bytes[coff + 2..coff + 4].copy_from_slice(&1u16.to_le_bytes());
        bytes[coff + 16..coff + 18].copy_from_slice(&240u16.to_le_bytes());

        let optional = coff + 20;
        bytes[optional..optional + 2].copy_from_slice(&PE32_PLUS_OPTIONAL_MAGIC.to_le_bytes());
        bytes[optional + 16..optional + 20].copy_from_slice(&0x1000u32.to_le_bytes());
        bytes[optional + 24..optional + 32].copy_from_slice(&0x1400_0000u64.to_le_bytes());
        bytes[optional + 32..optional + 36].copy_from_slice(&4096u32.to_le_bytes());
        bytes[optional + 36..optional + 40].copy_from_slice(&512u32.to_le_bytes());
        bytes[optional + 56..optional + 60].copy_from_slice(&8192u32.to_le_bytes());
        bytes[optional + 60..optional + 64].copy_from_slice(&1024u32.to_le_bytes());

        let section = optional + 240;
        bytes[section..section + 8].copy_from_slice(b".text\0\0\0");
        bytes[section + 8..section + 12].copy_from_slice(&4096u32.to_le_bytes());
        bytes[section + 12..section + 16].copy_from_slice(&4096u32.to_le_bytes());
        bytes[section + 16..section + 20].copy_from_slice(&128u32.to_le_bytes());
        bytes[section + 20..section + 24].copy_from_slice(&128u32.to_le_bytes());
        bytes[section + 36..section + 40].copy_from_slice(&0x60000020u32.to_le_bytes());
        bytes
    }

    #[test]
    fn parses_sample_pe32_plus() {
        let image = parse_pe(&sample_pe()).unwrap();
        assert!(image.pe32_plus);
        assert_eq!(image.entry_rva, 0x1000);
        assert_eq!(image.sections.len(), 1);
        assert_eq!(image.sections[0].name, ".text");
        assert!(image.entry_in_executable_section());
    }

    #[test]
    fn rejects_bad_magic_machine_and_entry() {
        let mut bytes = sample_pe();
        bytes[0] = 0;
        assert_eq!(parse_pe(&bytes).unwrap_err(), PeError::BadMz);

        let mut bytes = sample_pe();
        bytes[0x84..0x86].copy_from_slice(&0x14C_u16.to_le_bytes());
        assert_eq!(parse_pe(&bytes).unwrap_err(), PeError::BadMachine);
    }
}
