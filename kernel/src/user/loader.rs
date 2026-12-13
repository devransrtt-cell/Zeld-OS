//! ELF `PT_LOAD` mapper and the Stage 6 Ring 3 execution gate.
//!
//! The kernel reads `\EFI\ZELD\INIT.ELF` from the FAT32 ESP, builds an isolated
//! user PML4, copies each `PT_LOAD` page into a fresh frame, maps it with W^X
//! flags, maps a stack, and jumps to the ELF entry point in Ring 3.

extern crate alloc;

use super::elf::{ElfError, LoadSegment};

/// PID assigned to the Stage 6 user program (outside the Stage 3 range).
pub const STAGE6_PID: u64 = 4242;
/// Largest single `PT_LOAD` memory image accepted by the loader (16 MiB).
const MAX_SEGMENT_BYTES: u64 = 16 * 1024 * 1024;
/// Page size used by the mapper.
const PAGE: u64 = 4096;

/// Loader failure taxonomy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoadError {
    Elf(ElfError),
    Io,
    OutOfMemory,
    Map,
    BadFlags,
    SegmentTooBig,
    Spawn,
    Timeout,
}

/// A successfully mapped static ELF image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoadedElf {
    pub cr3: u64,
    pub entry: u64,
    pub rsp: u64,
    pub segments: u32,
    pub pages: u32,
}

/// Stage 6 execution-gate report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stage6ExecReport {
    pub entry: u64,
    pub segments: u32,
    pub pages: u32,
    pub exit_code: u64,
}

impl Stage6ExecReport {
    /// Formats the one-line COM1 gate marker.
    #[must_use]
    pub fn serial_marker(&self) -> alloc::string::String {
        alloc::format!(
            "ZELD_STAGE6_EXEC_OK entry=0x{:x} segments={} pages={} exit={}",
            self.entry,
            self.segments,
            self.pages,
            self.exit_code
        )
    }
}

/// Returns the page-aligned start of `addr`.
#[must_use]
pub const fn align_down(addr: u64) -> u64 {
    addr & !(PAGE - 1)
}

/// Returns the page-aligned end of `addr` (exclusive).
#[must_use]
pub const fn align_up(addr: u64) -> u64 {
    (addr + PAGE - 1) & !(PAGE - 1)
}

/// Counts the pages a segment spans and rejects oversized images.
pub fn segment_page_count(segment: &LoadSegment) -> Result<u64, LoadError> {
    if segment.memsz > MAX_SEGMENT_BYTES {
        return Err(LoadError::SegmentTooBig);
    }
    let start = align_down(segment.vaddr);
    let end = align_up(segment.vaddr.saturating_add(segment.memsz));
    Ok((end.saturating_sub(start)) / PAGE)
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod native {
    use super::*;
    use crate::arch::apic;
    use crate::fs::fat32;
    use crate::mm::paging::PageFlags;
    use crate::mm::{frame, paging};
    use crate::sched;
    use crate::user::USER_STACK_VADDR;
    use alloc::vec;
    use alloc::vec::Vec;
    use core::sync::atomic::{AtomicU64, Ordering};

    static EXIT_CODE: AtomicU64 = AtomicU64::new(u64::MAX);

    /// Reads `\EFI\ZELD\INIT.ELF` from the ESP and maps it into a new user PML4.
    pub fn load_from_esp() -> Result<LoadedElf, LoadError> {
        let part = fat32::find_esp_partition().map_err(|_| LoadError::Io)?;
        let volume = fat32::mount(part).map_err(|_| LoadError::Io)?;
        let entry = fat32::resolve_path(&volume, &["EFI", "ZELD", "INIT.ELF"])
            .map_err(|_| LoadError::Io)?;
        let mut data = vec![0u8; entry.size as usize];
        let read = volume
            .read_file(entry, &mut data)
            .map_err(|_| LoadError::Io)?;
        data.truncate(read);
        map_image(&data)
    }

    /// Maps a validated ELF64 image into a fresh user address space.
    pub fn map_image(data: &[u8]) -> Result<LoadedElf, LoadError> {
        let image = crate::user::elf::parse_elf64(data).map_err(LoadError::Elf)?;
        let mut total_pages = 0u64;
        for segment in &image.segments {
            total_pages = total_pages
                .checked_add(segment_page_count(segment)?)
                .ok_or(LoadError::SegmentTooBig)?;
        }

        let hhdm = frame::hhdm_offset();
        let cr3 = paging::create_user_address_space().ok_or(LoadError::OutOfMemory)?;
        let mut mapped_pages = 0u32;
        let mut pages: Vec<(u64, u64)> = Vec::new();

        for segment in &image.segments {
            let flags = segment_flags(segment)?;
            let start = align_down(segment.vaddr);
            let end = align_up(segment.vaddr.saturating_add(segment.memsz));
            let mut vaddr = start;
            while vaddr < end {
                let phys = if let Some((_, phys)) = pages.iter().find(|(virt, _)| *virt == vaddr) {
                    *phys
                } else {
                    let phys = match frame::alloc_zeroed_frame() {
                        Some(phys) => phys,
                        None => {
                            paging::destroy_user_address_space(cr3);
                            return Err(LoadError::OutOfMemory);
                        }
                    };
                    if paging::map_user_page(cr3, vaddr, phys, flags).is_err() {
                        frame::free_frame(phys);
                        paging::destroy_user_address_space(cr3);
                        return Err(LoadError::Map);
                    }
                    pages.push((vaddr, phys));
                    mapped_pages += 1;
                    phys
                };

                let page_end = vaddr.saturating_add(PAGE);
                let copy_start = vaddr.max(segment.vaddr);
                let copy_end = page_end.min(segment.vaddr.saturating_add(segment.filesz));
                if copy_start < copy_end {
                    let dst_off = (copy_start - vaddr) as usize;
                    let src_off = (segment.offset + (copy_start - segment.vaddr)) as usize;
                    let len = (copy_end - copy_start) as usize;
                    // SAFETY: `src_off + len` is inside `data` (validated by the ELF
                    // parser) and `phys` is a fresh 4 KiB frame mapped via HHDM.
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            data.as_ptr().add(src_off),
                            (hhdm + phys + dst_off as u64) as *mut u8,
                            len,
                        );
                    }
                }
                vaddr = page_end;
            }
        }

        let stack = match frame::alloc_zeroed_frame() {
            Some(phys) => phys,
            None => {
                paging::destroy_user_address_space(cr3);
                return Err(LoadError::OutOfMemory);
            }
        };
        let stack_flags = PageFlags::PRESENT
            .union(PageFlags::WRITABLE)
            .union(PageFlags::USER)
            .union(PageFlags::NO_EXECUTE);
        if paging::map_user_page(cr3, USER_STACK_VADDR, stack, stack_flags).is_err() {
            frame::free_frame(stack);
            paging::destroy_user_address_space(cr3);
            return Err(LoadError::Map);
        }

        Ok(LoadedElf {
            cr3,
            entry: image.entry,
            rsp: USER_STACK_VADDR + PAGE - 16,
            segments: image.segments.len() as u32,
            pages: mapped_pages,
        })
    }

    fn segment_flags(segment: &LoadSegment) -> Result<PageFlags, LoadError> {
        if segment.writable() && segment.executable() {
            return Err(LoadError::BadFlags);
        }
        let mut flags = PageFlags::PRESENT.union(PageFlags::USER);
        if segment.writable() {
            flags = flags.union(PageFlags::WRITABLE);
        }
        if !segment.executable() {
            flags = flags.union(PageFlags::NO_EXECUTE);
        }
        Ok(flags)
    }

    /// Records the Stage 6 program exit status from the syscall dispatcher.
    pub fn record_exit(code: u64) {
        EXIT_CODE.store(code, Ordering::Release);
    }

    /// Loads `INIT.ELF`, runs it in Ring 3, and waits for its exit syscall.
    pub fn run_stage6_exec_gate() -> Result<Stage6ExecReport, LoadError> {
        let image = load_from_esp()?;
        EXIT_CODE.store(u64::MAX, Ordering::Release);
        if sched::spawn_user_process(
            0,
            "init6",
            STAGE6_PID,
            image.cr3,
            image.entry,
            image.rsp,
            0,
            0,
            0,
        )
        .is_none()
        {
            paging::destroy_user_address_space(image.cr3);
            return Err(LoadError::Spawn);
        }

        for _ in 0..5_000 {
            let code = EXIT_CODE.load(Ordering::Acquire);
            if code != u64::MAX {
                return Ok(Stage6ExecReport {
                    entry: image.entry,
                    segments: image.segments,
                    pages: image.pages,
                    exit_code: code,
                });
            }
            sched::yield_now();
            apic::pit_delay_ms(1);
        }
        Err(LoadError::Timeout)
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub use native::{load_from_esp, map_image, record_exit, run_stage6_exec_gate};

#[cfg(test)]
mod tests {
    use super::*;

    fn segment(vaddr: u64, memsz: u64) -> LoadSegment {
        LoadSegment {
            vaddr,
            memsz,
            filesz: memsz,
            offset: 0,
            flags: 0x5,
        }
    }

    #[test]
    fn page_alignment_and_segment_page_counts() {
        assert_eq!(align_down(0x40_0123), 0x40_0000);
        assert_eq!(align_up(0x40_0123), 0x40_1000);
        assert_eq!(segment_page_count(&segment(0x40_0000, 1)).unwrap(), 1);
        assert_eq!(segment_page_count(&segment(0x40_0FFF, 2)).unwrap(), 2);
        assert_eq!(
            segment_page_count(&segment(0x40_0000, MAX_SEGMENT_BYTES + 1)).unwrap_err(),
            LoadError::SegmentTooBig
        );
    }
}
