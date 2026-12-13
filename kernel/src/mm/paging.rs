//! Kernel 4-level x86_64 page-table manager with W^X enforcement and MMIO helpers.

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use crate::mm::frame;
use crate::sync::IrqSpinLock;
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use zeld_abi::{BootInfo, MemoryRegionKind};

/// 4 KiB standard page size.
pub const PAGE_4K: u64 = 4096;
/// 2 MiB huge page size.
pub const PAGE_2M: u64 = 2 * 1024 * 1024;

/// Higher-half virtual base address reserved for the kernel heap.
pub const KERNEL_HEAP_BASE: u64 = 0xFFFF_C000_0000_0000;
/// Initial mapped kernel heap size (16 MiB).
pub const KERNEL_HEAP_SIZE: u64 = 16 * 1024 * 1024;
/// Virtual base address used to map kernel MMIO windows (LAPIC, IOAPIC, etc.).
pub const KERNEL_MMIO_BASE: u64 = 0xFFFF_D000_0000_0000;

const PTE_ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

/// Hardware page-table entry flags for x86_64 4-level paging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(transparent)]
pub struct PageFlags(pub u64);

impl PageFlags {
    pub const PRESENT: Self = Self(1 << 0);
    pub const WRITABLE: Self = Self(1 << 1);
    pub const USER: Self = Self(1 << 2);
    pub const WRITE_THROUGH: Self = Self(1 << 3);
    pub const NO_CACHE: Self = Self(1 << 4);
    pub const HUGE: Self = Self(1 << 7);
    pub const GLOBAL: Self = Self(1 << 8);
    pub const NO_EXECUTE: Self = Self(1 << 63);

    /// Combines two flag masks.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns `true` if all bits in `other` are set.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

/// Errors returned by [`KernelAddressSpace`] mapping operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapError {
    OutOfFrames,
    UnalignedAddress,
    AlreadyMapped,
    NotMapped,
    ConflictingPageSize,
    AddressOverflow,
}

/// Source of zeroed 4 KiB physical frames for intermediate page-table allocations.
pub trait FrameSource {
    /// Allocates one zeroed 4 KiB physical frame.
    fn alloc_zeroed_frame(&mut self) -> Option<u64>;
    /// Frees a 4 KiB physical frame.
    fn free_frame(&mut self, phys: u64);
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
struct GlobalFrameSource;

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
impl FrameSource for GlobalFrameSource {
    fn alloc_zeroed_frame(&mut self) -> Option<u64> {
        frame::alloc_zeroed_frame()
    }

    fn free_frame(&mut self, phys: u64) {
        let _ = frame::free_frame(phys);
    }
}

/// 4-level x86_64 address space rooted at `pml4_phys` and accessed via `hhdm_offset`.
pub struct KernelAddressSpace {
    pml4_phys: u64,
    hhdm_offset: u64,
}

impl KernelAddressSpace {
    /// Allocates a new root PML4 table from `frames`.
    pub fn new<F: FrameSource>(frames: &mut F, hhdm_offset: u64) -> Result<Self, MapError> {
        let pml4_phys = frames.alloc_zeroed_frame().ok_or(MapError::OutOfFrames)?;
        Ok(Self {
            pml4_phys,
            hhdm_offset,
        })
    }

    /// Returns the physical address of the root PML4 table (`CR3`).
    #[must_use]
    pub const fn pml4_phys(&self) -> u64 {
        self.pml4_phys
    }

    /// Maps a single 4 KiB virtual page `virt` -> `phys` with `flags`.
    pub fn map_4k<F: FrameSource>(
        &mut self,
        frames: &mut F,
        virt: u64,
        phys: u64,
        flags: PageFlags,
    ) -> Result<(), MapError> {
        if !virt.is_multiple_of(PAGE_4K) || !phys.is_multiple_of(PAGE_4K) {
            return Err(MapError::UnalignedAddress);
        }
        let pml4_idx = ((virt >> 39) & 0x1FF) as usize;
        let pdpt_idx = ((virt >> 30) & 0x1FF) as usize;
        let pd_idx = ((virt >> 21) & 0x1FF) as usize;
        let pt_idx = ((virt >> 12) & 0x1FF) as usize;

        let intermediate_flags = if flags.contains(PageFlags::USER) {
            PageFlags::PRESENT
                .union(PageFlags::WRITABLE)
                .union(PageFlags::USER)
        } else {
            PageFlags::PRESENT.union(PageFlags::WRITABLE)
        };

        let pdpt_phys = self.ensure_child(frames, self.pml4_phys, pml4_idx, intermediate_flags)?;
        let pd_phys = self.ensure_child(frames, pdpt_phys, pdpt_idx, intermediate_flags)?;
        let pt_phys = self.ensure_child(frames, pd_phys, pd_idx, intermediate_flags)?;

        // SAFETY: `pt_phys` is a valid mapped 4 KiB page table.
        let pt = unsafe { self.table_mut(pt_phys) };
        if (pt[pt_idx] & PageFlags::PRESENT.0) != 0 {
            return Err(MapError::AlreadyMapped);
        }
        pt[pt_idx] = (phys & PTE_ADDR_MASK) | flags.union(PageFlags::PRESENT).0;
        Ok(())
    }

    /// Maps a contiguous 4 KiB-aligned range `[virt_start, virt_start + len)` -> `phys_start`.
    pub fn map_range_4k<F: FrameSource>(
        &mut self,
        frames: &mut F,
        virt_start: u64,
        phys_start: u64,
        len: u64,
        flags: PageFlags,
    ) -> Result<(), MapError> {
        if !virt_start.is_multiple_of(PAGE_4K)
            || !phys_start.is_multiple_of(PAGE_4K)
            || !len.is_multiple_of(PAGE_4K)
        {
            return Err(MapError::UnalignedAddress);
        }
        if virt_start.checked_add(len).is_none() || phys_start.checked_add(len).is_none() {
            return Err(MapError::AddressOverflow);
        }
        let mut offset = 0u64;
        while offset < len {
            self.map_4k(frames, virt_start + offset, phys_start + offset, flags)?;
            offset += PAGE_4K;
        }
        Ok(())
    }

    /// Maps a contiguous 2 MiB-aligned range `[virt_start, virt_start + len)` -> `phys_start`.
    pub fn map_range_2m<F: FrameSource>(
        &mut self,
        frames: &mut F,
        virt_start: u64,
        phys_start: u64,
        len: u64,
        flags: PageFlags,
    ) -> Result<(), MapError> {
        if !virt_start.is_multiple_of(PAGE_2M)
            || !phys_start.is_multiple_of(PAGE_2M)
            || !len.is_multiple_of(PAGE_2M)
        {
            return Err(MapError::UnalignedAddress);
        }
        if virt_start.checked_add(len).is_none() || phys_start.checked_add(len).is_none() {
            return Err(MapError::AddressOverflow);
        }
        let intermediate_flags = if flags.contains(PageFlags::USER) {
            PageFlags::PRESENT
                .union(PageFlags::WRITABLE)
                .union(PageFlags::USER)
        } else {
            PageFlags::PRESENT.union(PageFlags::WRITABLE)
        };

        let mut offset = 0u64;
        while offset < len {
            let v = virt_start + offset;
            let p = phys_start + offset;
            let pml4_idx = ((v >> 39) & 0x1FF) as usize;
            let pdpt_idx = ((v >> 30) & 0x1FF) as usize;
            let pd_idx = ((v >> 21) & 0x1FF) as usize;

            let pdpt_phys =
                self.ensure_child(frames, self.pml4_phys, pml4_idx, intermediate_flags)?;
            let pd_phys = self.ensure_child(frames, pdpt_phys, pdpt_idx, intermediate_flags)?;
            // SAFETY: `pd_phys` is a valid mapped page directory.
            let pd = unsafe { self.table_mut(pd_phys) };
            if (pd[pd_idx] & PageFlags::PRESENT.0) != 0 {
                return Err(MapError::ConflictingPageSize);
            }
            pd[pd_idx] =
                (p & PTE_ADDR_MASK) | flags.union(PageFlags::PRESENT).union(PageFlags::HUGE).0;
            offset += PAGE_2M;
        }
        Ok(())
    }

    /// Unmaps a single 4 KiB page at `virt`, returning its mapped physical address.
    pub fn unmap_4k(&mut self, virt: u64) -> Result<u64, MapError> {
        if !virt.is_multiple_of(PAGE_4K) {
            return Err(MapError::UnalignedAddress);
        }
        let pml4_idx = ((virt >> 39) & 0x1FF) as usize;
        let pdpt_idx = ((virt >> 30) & 0x1FF) as usize;
        let pd_idx = ((virt >> 21) & 0x1FF) as usize;
        let pt_idx = ((virt >> 12) & 0x1FF) as usize;

        // SAFETY: Reading valid page tables through `hhdm_offset`.
        let pml4e = unsafe { self.table_ref(self.pml4_phys)[pml4_idx] };
        if (pml4e & PageFlags::PRESENT.0) == 0 {
            return Err(MapError::NotMapped);
        }
        // SAFETY: `pml4e` is present and points to a PDPT.
        let pdpte = unsafe { self.table_ref(pml4e & PTE_ADDR_MASK)[pdpt_idx] };
        if (pdpte & PageFlags::PRESENT.0) == 0 {
            return Err(MapError::NotMapped);
        }
        // SAFETY: `pdpte` is present and points to a PD.
        let pde = unsafe { self.table_ref(pdpte & PTE_ADDR_MASK)[pd_idx] };
        if (pde & PageFlags::PRESENT.0) == 0 {
            return Err(MapError::NotMapped);
        }
        if (pde & PageFlags::HUGE.0) != 0 {
            return Err(MapError::ConflictingPageSize);
        }
        // SAFETY: `pde` is present and points to a 4 KiB PT.
        let pt = unsafe { self.table_mut(pde & PTE_ADDR_MASK) };
        let pte = pt[pt_idx];
        if (pte & PageFlags::PRESENT.0) == 0 {
            return Err(MapError::NotMapped);
        }
        pt[pt_idx] = 0;
        Ok(pte & PTE_ADDR_MASK)
    }

    /// Copies shared higher-half kernel PML4 entries (`256..512`) from `src_pml4_phys`.
    ///
    /// # Safety
    ///
    /// `src_pml4_phys` must be a valid PML4 frame mapped via `hhdm_offset`.
    pub unsafe fn clone_upper_half_from(&mut self, src_pml4_phys: u64) {
        // SAFETY: Caller guarantees both `src_pml4_phys` and `self.pml4_phys` are valid PML4s.
        unsafe {
            let src = self.table_ref(src_pml4_phys);
            let mut upper = [0u64; 256];
            upper.copy_from_slice(&src[256..512]);
            self.table_mut(self.pml4_phys)[256..512].copy_from_slice(&upper);
        }
    }

    /// Frees all low-half (`0..256`) user-space page tables and mapped 4 KiB data frames,
    /// leaving shared higher-half kernel entries untouched, then frees the PML4 itself.
    pub fn free_user_half_and_pml4<F: FrameSource>(&mut self, frames: &mut F) {
        for pml4_idx in 0..256 {
            // SAFETY: Reading our own PML4 via HHDM.
            let pml4e = unsafe { self.table_ref(self.pml4_phys)[pml4_idx] };
            if (pml4e & PageFlags::PRESENT.0) == 0 {
                continue;
            }
            let pdpt_phys = pml4e & PTE_ADDR_MASK;
            for pdpt_idx in 0..512 {
                // SAFETY: `pdpt_phys` is owned exclusively by this user address space.
                let pdpte = unsafe { self.table_ref(pdpt_phys)[pdpt_idx] };
                if (pdpte & PageFlags::PRESENT.0) == 0 || (pdpte & PageFlags::HUGE.0) != 0 {
                    continue;
                }
                let pd_phys = pdpte & PTE_ADDR_MASK;
                for pd_idx in 0..512 {
                    // SAFETY: `pd_phys` is owned exclusively by this user address space.
                    let pde = unsafe { self.table_ref(pd_phys)[pd_idx] };
                    if (pde & PageFlags::PRESENT.0) == 0 || (pde & PageFlags::HUGE.0) != 0 {
                        continue;
                    }
                    let pt_phys = pde & PTE_ADDR_MASK;
                    for pt_idx in 0..512 {
                        // SAFETY: `pt_phys` is owned exclusively by this user address space.
                        let pte = unsafe { self.table_ref(pt_phys)[pt_idx] };
                        if (pte & PageFlags::PRESENT.0) != 0 {
                            frames.free_frame(pte & PTE_ADDR_MASK);
                        }
                    }
                    frames.free_frame(pt_phys);
                }
                frames.free_frame(pd_phys);
            }
            frames.free_frame(pdpt_phys);
        }
        frames.free_frame(self.pml4_phys);
    }

    /// Translates `virt` to `(phys, raw_leaf_flags)` if mapped.
    #[must_use]
    pub fn translate(&self, virt: u64) -> Option<(u64, PageFlags)> {
        let pml4_idx = ((virt >> 39) & 0x1FF) as usize;
        let pdpt_idx = ((virt >> 30) & 0x1FF) as usize;
        let pd_idx = ((virt >> 21) & 0x1FF) as usize;
        let pt_idx = ((virt >> 12) & 0x1FF) as usize;

        // SAFETY: All present table entries point to valid frames mapped via `hhdm_offset`.
        unsafe {
            let pml4e = self.table_ref(self.pml4_phys)[pml4_idx];
            if (pml4e & PageFlags::PRESENT.0) == 0 {
                return None;
            }
            let pdpte = self.table_ref(pml4e & PTE_ADDR_MASK)[pdpt_idx];
            if (pdpte & PageFlags::PRESENT.0) == 0 {
                return None;
            }
            let pde = self.table_ref(pdpte & PTE_ADDR_MASK)[pd_idx];
            if (pde & PageFlags::PRESENT.0) == 0 {
                return None;
            }
            if (pde & PageFlags::HUGE.0) != 0 {
                let phys = (pde & PTE_ADDR_MASK) + (virt & (PAGE_2M - 1));
                return Some((phys, PageFlags(pde & !PTE_ADDR_MASK)));
            }
            let pte = self.table_ref(pde & PTE_ADDR_MASK)[pt_idx];
            if (pte & PageFlags::PRESENT.0) == 0 {
                return None;
            }
            let phys = (pte & PTE_ADDR_MASK) + (virt & (PAGE_4K - 1));
            Some((phys, PageFlags(pte & !PTE_ADDR_MASK)))
        }
    }

    fn ensure_child<F: FrameSource>(
        &mut self,
        frames: &mut F,
        parent_phys: u64,
        idx: usize,
        intermediate_flags: PageFlags,
    ) -> Result<u64, MapError> {
        // SAFETY: `parent_phys` is a valid mapped table.
        let entry = unsafe { self.table_ref(parent_phys)[idx] };
        if (entry & PageFlags::PRESENT.0) != 0 {
            if (entry & PageFlags::HUGE.0) != 0 {
                return Err(MapError::ConflictingPageSize);
            }
            if intermediate_flags.contains(PageFlags::USER) && (entry & PageFlags::USER.0) == 0 {
                // SAFETY: Promote intermediate entry to allow user-space access when needed.
                unsafe {
                    self.table_mut(parent_phys)[idx] = entry | PageFlags::USER.0;
                }
            }
            return Ok(entry & PTE_ADDR_MASK);
        }
        let child_phys = frames.alloc_zeroed_frame().ok_or(MapError::OutOfFrames)?;
        // SAFETY: `parent_phys` is a valid mapped table.
        unsafe {
            self.table_mut(parent_phys)[idx] = (child_phys & PTE_ADDR_MASK) | intermediate_flags.0;
        }
        Ok(child_phys)
    }

    unsafe fn table_ref(&self, phys: u64) -> &[u64; 512] {
        let virt = self.hhdm_offset.wrapping_add(phys) as *const [u64; 512];
        // SAFETY: Caller guarantees `phys` is a valid page-table frame mapped at `hhdm_offset`.
        unsafe { &*virt }
    }

    unsafe fn table_mut(&mut self, phys: u64) -> &mut [u64; 512] {
        let virt = self.hhdm_offset.wrapping_add(phys) as *mut [u64; 512];
        // SAFETY: Caller guarantees `phys` is a valid page-table frame mapped at `hhdm_offset`.
        unsafe { &mut *virt }
    }
}

static KERNEL_ASPACE: IrqSpinLock<Option<KernelAddressSpace>> = IrqSpinLock::new(None);
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
static NEXT_MMIO_VIRT: IrqSpinLock<u64> = IrqSpinLock::new(KERNEL_MMIO_BASE);

/// Builds the kernel's permanent higher-half 4-level page tables (with W^X sections,
/// HHDM, framebuffer, and kernel heap) and switches `CR3` to it.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn init_kernel_paging(info: &BootInfo) -> u64 {
    unsafe extern "C" {
        static __text_start: u8;
        static __text_end: u8;
        static __rodata_start: u8;
        static __rodata_end: u8;
        static __data_start: u8;
        static __bss_end: u8;
    }

    // SAFETY: Running in ring 0 on x86_64.
    unsafe {
        crate::arch::cpu::enable_nx_and_write_protect();
    }

    let mut frame_src = GlobalFrameSource;
    let mut aspace = KernelAddressSpace::new(&mut frame_src, info.hhdm_offset)
        .expect("failed to allocate kernel PML4");

    // Determine max physical memory to map into HHDM (2 MiB aligned, minimum 4 GiB).
    // SAFETY: `BootInfo::memory_map` is valid via bootloader HHDM.
    let regions = unsafe { info.memory_map() };
    let mut max_phys = 4u64 * 1024 * 1024 * 1024;
    for r in regions {
        if matches!(
            r.kind,
            MemoryRegionKind::Usable
                | MemoryRegionKind::BootloaderReclaimable
                | MemoryRegionKind::KernelAndModules
                | MemoryRegionKind::AcpiReclaimable
                | MemoryRegionKind::AcpiNvs
        ) && let Some(end) = r.end()
        {
            max_phys = max_phys.max(end);
        }
    }
    let hhdm_span = align_up_2m(max_phys);
    let hhdm_flags = PageFlags::PRESENT
        .union(PageFlags::WRITABLE)
        .union(PageFlags::NO_EXECUTE);
    aspace
        .map_range_2m(&mut frame_src, info.hhdm_offset, 0, hhdm_span, hhdm_flags)
        .expect("failed to map HHDM");

    if let Some(fb) = info.framebuffer() {
        let fb_end = fb.addr.saturating_add(fb.size);
        if fb_end > hhdm_span {
            let start_2m = fb.addr.max(hhdm_span) & !(PAGE_2M - 1);
            let end_2m = align_up_2m(fb_end);
            if end_2m > start_2m {
                aspace
                    .map_range_2m(
                        &mut frame_src,
                        info.hhdm_offset + start_2m,
                        start_2m,
                        end_2m - start_2m,
                        hhdm_flags.union(PageFlags::WRITE_THROUGH),
                    )
                    .expect("failed to map framebuffer");
            }
        }
    }

    // Map kernel ELF sections with strict W^X permissions.
    let text_start = (&raw const __text_start) as u64;
    let text_end = (&raw const __text_end) as u64;
    let rodata_start = (&raw const __rodata_start) as u64;
    let rodata_end = (&raw const __rodata_end) as u64;
    let data_start = (&raw const __data_start) as u64;
    let bss_end = (&raw const __bss_end) as u64;

    map_kernel_section(
        &mut aspace,
        &mut frame_src,
        info,
        text_start,
        text_end,
        PageFlags::PRESENT.union(PageFlags::GLOBAL),
    );
    map_kernel_section(
        &mut aspace,
        &mut frame_src,
        info,
        rodata_start,
        rodata_end,
        PageFlags::PRESENT
            .union(PageFlags::GLOBAL)
            .union(PageFlags::NO_EXECUTE),
    );
    map_kernel_section(
        &mut aspace,
        &mut frame_src,
        info,
        data_start,
        bss_end,
        PageFlags::PRESENT
            .union(PageFlags::WRITABLE)
            .union(PageFlags::GLOBAL)
            .union(PageFlags::NO_EXECUTE),
    );

    // Map kernel heap pages with fresh physical frames.
    let heap_flags = PageFlags::PRESENT
        .union(PageFlags::WRITABLE)
        .union(PageFlags::GLOBAL)
        .union(PageFlags::NO_EXECUTE);
    let mut heap_off = 0u64;
    while heap_off < KERNEL_HEAP_SIZE {
        let phys = frame_src
            .alloc_zeroed_frame()
            .expect("out of physical frames for kernel heap");
        aspace
            .map_4k(
                &mut frame_src,
                KERNEL_HEAP_BASE + heap_off,
                phys,
                heap_flags,
            )
            .expect("failed to map kernel heap page");
        heap_off += PAGE_4K;
    }

    let pml4_phys = aspace.pml4_phys();
    *KERNEL_ASPACE.lock() = Some(aspace);

    // SAFETY: `pml4_phys` maps HHDM, current stack, and higher-half kernel sections.
    unsafe {
        crate::arch::cpu::write_cr3(pml4_phys);
    }
    pml4_phys
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn map_kernel_section(
    aspace: &mut KernelAddressSpace,
    frame_src: &mut GlobalFrameSource,
    info: &BootInfo,
    virt_start: u64,
    virt_end: u64,
    flags: PageFlags,
) {
    if virt_end <= virt_start {
        return;
    }
    let phys_start = info.kernel_phys_base + (virt_start - info.kernel_virt_base);
    aspace
        .map_range_4k(
            frame_src,
            virt_start,
            phys_start,
            virt_end - virt_start,
            flags,
        )
        .expect("failed to map kernel section");
}

/// Maps a 4 KiB uncacheable MMIO page at `phys` into the kernel MMIO window,
/// returning its higher-half virtual address.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn map_mmio_page(phys: u64) -> Option<u64> {
    let aligned_phys = phys & !(PAGE_4K - 1);
    let page_off = phys & (PAGE_4K - 1);

    let mut next_virt = NEXT_MMIO_VIRT.lock();
    let virt = *next_virt;
    *next_virt = virt.checked_add(PAGE_4K)?;
    drop(next_virt);

    let mut guard = KERNEL_ASPACE.lock();
    let aspace = guard.as_mut()?;
    let mut frame_src = GlobalFrameSource;
    let flags = PageFlags::PRESENT
        .union(PageFlags::WRITABLE)
        .union(PageFlags::NO_CACHE)
        .union(PageFlags::NO_EXECUTE);
    aspace
        .map_4k(&mut frame_src, virt, aligned_phys, flags)
        .ok()?;
    crate::arch::cpu::invlpg(virt);
    Some(virt + page_off)
}

/// Maps a single 4 KiB page in the active kernel address space (e.g. for AP startup trampoline).
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn map_kernel_page(virt: u64, phys: u64, flags: PageFlags) -> Result<(), MapError> {
    let mut guard = KERNEL_ASPACE.lock();
    let aspace = guard.as_mut().ok_or(MapError::NotMapped)?;
    let mut frame_src = GlobalFrameSource;
    aspace.map_4k(&mut frame_src, virt, phys, flags)?;
    crate::arch::cpu::invlpg(virt);
    Ok(())
}

/// Unmaps a single 4 KiB page from the active kernel address space.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn unmap_kernel_page(virt: u64) -> Result<u64, MapError> {
    let mut guard = KERNEL_ASPACE.lock();
    let aspace = guard.as_mut().ok_or(MapError::NotMapped)?;
    let phys = aspace.unmap_4k(virt)?;
    crate::arch::cpu::invlpg(virt);
    Ok(phys)
}

/// Returns the active kernel `CR3` PML4 physical address.
#[must_use]
pub fn kernel_pml4_phys() -> u64 {
    KERNEL_ASPACE
        .lock()
        .as_ref()
        .map_or(0, KernelAddressSpace::pml4_phys)
}

/// Allocates a new isolated user PML4 sharing the kernel's higher half (`256..512`).
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[must_use]
pub fn create_user_address_space() -> Option<u64> {
    let kernel_pml4 = kernel_pml4_phys();
    if kernel_pml4 == 0 {
        return None;
    }
    let hhdm = frame::hhdm_offset();
    let mut frame_src = GlobalFrameSource;
    let mut user = KernelAddressSpace::new(&mut frame_src, hhdm).ok()?;
    // SAFETY: `kernel_pml4` is the active kernel PML4 mapped via HHDM.
    unsafe {
        user.clone_upper_half_from(kernel_pml4);
    }
    Some(user.pml4_phys())
}

/// Maps a single 4 KiB low-half user page into `user_pml4_phys` with `PageFlags::USER`.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn map_user_page(
    user_pml4_phys: u64,
    virt: u64,
    phys: u64,
    flags: PageFlags,
) -> Result<(), MapError> {
    if virt >= 0x0000_8000_0000_0000 {
        return Err(MapError::AddressOverflow);
    }
    let mut aspace = KernelAddressSpace {
        pml4_phys: user_pml4_phys,
        hhdm_offset: frame::hhdm_offset(),
    };
    let mut frame_src = GlobalFrameSource;
    aspace.map_4k(&mut frame_src, virt, phys, flags.union(PageFlags::USER))
}

/// Frees all user-half page tables and leaf frames of `user_pml4_phys` (safe no-op for kernel PML4).
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn destroy_user_address_space(user_pml4_phys: u64) {
    if user_pml4_phys == 0 || user_pml4_phys == kernel_pml4_phys() {
        return;
    }
    let mut aspace = KernelAddressSpace {
        pml4_phys: user_pml4_phys,
        hhdm_offset: frame::hhdm_offset(),
    };
    let mut frame_src = GlobalFrameSource;
    aspace.free_user_half_and_pml4(&mut frame_src);
}

/// Converts a kernel higher-half virtual address (mapped via HHDM) back to its physical address.
/// Returns `None` if the address is not in the HHDM range.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn virt_to_phys(virt: u64) -> Option<u64> {
    let hhdm = frame::hhdm_offset();
    if virt >= hhdm {
        Some(virt - hhdm)
    } else {
        None
    }
}

/// Allocates `count` physically contiguous 4 KiB frames suitable for DMA.
/// Returns the physical address of the first frame, or `None` on failure.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn alloc_dma_pages(count: usize) -> Option<u64> {
    if count == 0 {
        return None;
    }
    frame::alloc_contiguous(count)
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
const fn align_up_2m(addr: u64) -> u64 {
    let mask = PAGE_2M - 1;
    addr.saturating_add(mask) & !mask
}

#[cfg(test)]
mod tests {
    use super::*;

    extern crate alloc;
    use alloc::vec::Vec;

    #[derive(Clone)]
    #[repr(C, align(4096))]
    struct MockFrame([u8; 4096]);

    struct MockFrameSource {
        frames: Vec<MockFrame>,
        used: usize,
    }

    impl MockFrameSource {
        fn new(count: usize) -> Self {
            Self {
                frames: vec![MockFrame([0u8; 4096]); count],
                used: 0,
            }
        }
    }

    impl FrameSource for MockFrameSource {
        fn alloc_zeroed_frame(&mut self) -> Option<u64> {
            if self.used >= self.frames.len() {
                return None;
            }
            let ptr = self.frames[self.used].0.as_mut_ptr();
            // SAFETY: Zeroing an owned 4 KiB mock frame.
            unsafe { ptr.write_bytes(0, 4096) };
            self.used += 1;
            Some(ptr as u64)
        }

        fn free_frame(&mut self, _phys: u64) {}
    }

    #[test]
    fn maps_translating_wx_and_unmaps_4k_and_2m() {
        let mut src = MockFrameSource::new(16);
        let mut aspace = KernelAddressSpace::new(&mut src, 0).expect("pml4");

        let rx = PageFlags::PRESENT.union(PageFlags::GLOBAL);
        let rw_nx = PageFlags::PRESENT
            .union(PageFlags::WRITABLE)
            .union(PageFlags::NO_EXECUTE);

        aspace
            .map_4k(&mut src, 0xFFFF_FFFF_8000_0000, 0x0020_0000, rx)
            .expect("map rx");
        aspace
            .map_4k(&mut src, 0xFFFF_FFFF_8000_1000, 0x0020_1000, rw_nx)
            .expect("map rw_nx");
        aspace
            .map_range_2m(&mut src, 0xFFFF_8000_0000_0000, 0, PAGE_2M, rw_nx)
            .expect("map 2m hhdm");

        let (p_text, f_text) = aspace
            .translate(0xFFFF_FFFF_8000_0123)
            .expect("text mapped");
        assert_eq!(p_text, 0x0020_0123);
        assert!(!f_text.contains(PageFlags::WRITABLE));
        assert!(!f_text.contains(PageFlags::NO_EXECUTE));

        let (p_data, f_data) = aspace
            .translate(0xFFFF_FFFF_8000_1456)
            .expect("data mapped");
        assert_eq!(p_data, 0x0020_1456);
        assert!(f_data.contains(PageFlags::WRITABLE));
        assert!(f_data.contains(PageFlags::NO_EXECUTE));

        let (p_hhdm, f_hhdm) = aspace
            .translate(0xFFFF_8000_0010_0008)
            .expect("hhdm mapped");
        assert_eq!(p_hhdm, 0x0010_0008);
        assert!(f_hhdm.contains(PageFlags::HUGE));

        // Duplicate mapping rejected; unmap clears it.
        assert_eq!(
            aspace.map_4k(&mut src, 0xFFFF_FFFF_8000_1000, 0x0030_0000, rw_nx),
            Err(MapError::AlreadyMapped)
        );
        assert_eq!(aspace.unmap_4k(0xFFFF_FFFF_8000_1000), Ok(0x0020_1000));
        assert!(aspace.translate(0xFFFF_FFFF_8000_1000).is_none());
    }
}
