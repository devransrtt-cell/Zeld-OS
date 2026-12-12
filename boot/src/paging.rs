//! Early 4-level x86_64 page-table builder used by `zeld-boot` before jumping to the kernel.

/// Standard 4 KiB page size.
pub const PAGE_4K: u64 = 4096;
/// Large 2 MiB page size.
pub const PAGE_2M: u64 = 2 * 1024 * 1024;
/// 1 GiB boundary.
pub const GIB: u64 = 1024 * 1024 * 1024;

const PTE_PRESENT: u64 = 1 << 0;
const PTE_WRITABLE: u64 = 1 << 1;
const PTE_HUGE: u64 = 1 << 7;
const PTE_ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

/// Errors returned by [`BootPageTables`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PagingError {
    OutOfPoolPages,
    UnalignedAddress,
    ConflictingMapping,
}

/// Allocates zeroed 4 KiB page-table frames from a pre-allocated physical buffer.
pub struct PageTablePool {
    base_phys: u64,
    base_ptr: *mut u8,
    total_pages: usize,
    next_page: usize,
}

impl PageTablePool {
    /// Wraps a contiguous, zero-initialized, 4 KiB-aligned page pool.
    ///
    /// # Safety
    ///
    /// `base_ptr` must be valid for `total_pages * 4096` bytes, aligned to 4096 bytes,
    /// and located at physical address `base_phys` (identity-mapped while building tables).
    #[must_use]
    pub unsafe fn new(base_phys: u64, base_ptr: *mut u8, total_pages: usize) -> Option<Self> {
        if !base_phys.is_multiple_of(PAGE_4K) || !(base_ptr as usize).is_multiple_of(4096) {
            return None;
        }
        Some(Self {
            base_phys,
            base_ptr,
            total_pages,
            next_page: 0,
        })
    }

    fn alloc_table(&mut self) -> Result<(u64, &mut [u64; 512]), PagingError> {
        if self.next_page >= self.total_pages {
            return Err(PagingError::OutOfPoolPages);
        }
        let idx = self.next_page;
        self.next_page += 1;
        let offset = idx * 4096;
        let phys = self.base_phys + offset as u64;
        // SAFETY: `idx < total_pages` and buffer is 4096-byte aligned and uniquely owned by `self`.
        let table = unsafe {
            let ptr = self.base_ptr.add(offset).cast::<[u64; 512]>();
            (*ptr).fill(0);
            &mut *ptr
        };
        Ok((phys, table))
    }

    unsafe fn table_at(&mut self, phys: u64) -> &mut [u64; 512] {
        let offset = (phys - self.base_phys) as usize;
        // SAFETY: `phys` was previously returned by `alloc_table` from this pool.
        unsafe { &mut *self.base_ptr.add(offset).cast::<[u64; 512]>() }
    }
}

/// 4-level x86_64 page-table builder supporting 2 MiB and 4 KiB mappings.
pub struct BootPageTables {
    pool: PageTablePool,
    pml4_phys: u64,
}

impl BootPageTables {
    /// Initializes a new root PML4 table from `pool`.
    pub fn new(mut pool: PageTablePool) -> Result<Self, PagingError> {
        let (pml4_phys, _) = pool.alloc_table()?;
        Ok(Self { pool, pml4_phys })
    }

    /// Physical address of the root PML4 table to load into `CR3`.
    #[must_use]
    pub const fn pml4_phys(&self) -> u64 {
        self.pml4_phys
    }

    /// Maps `[virt_start, virt_start + len)` -> `[phys_start, phys_start + len)` with 2 MiB pages.
    pub fn map_range_2m(
        &mut self,
        virt_start: u64,
        phys_start: u64,
        len: u64,
    ) -> Result<(), PagingError> {
        if !virt_start.is_multiple_of(PAGE_2M) || !phys_start.is_multiple_of(PAGE_2M) {
            return Err(PagingError::UnalignedAddress);
        }
        let mut offset = 0u64;
        while offset < len {
            let v = virt_start + offset;
            let p = phys_start + offset;
            let pml4_idx = ((v >> 39) & 0x1FF) as usize;
            let pdpt_idx = ((v >> 30) & 0x1FF) as usize;
            let pd_idx = ((v >> 21) & 0x1FF) as usize;

            let pdpt_phys = self.ensure_child(self.pml4_phys, pml4_idx)?;
            let pd_phys = self.ensure_child(pdpt_phys, pdpt_idx)?;
            // SAFETY: `pd_phys` was created inside `self.pool`.
            let pd = unsafe { self.pool.table_at(pd_phys) };
            let entry = (p & PTE_ADDR_MASK) | PTE_PRESENT | PTE_WRITABLE | PTE_HUGE;
            pd[pd_idx] = entry;
            offset += PAGE_2M;
        }
        Ok(())
    }

    /// Maps `[virt_start, virt_start + len)` -> `[phys_start, phys_start + len)` with 4 KiB pages.
    pub fn map_range_4k(
        &mut self,
        virt_start: u64,
        phys_start: u64,
        len: u64,
    ) -> Result<(), PagingError> {
        if !virt_start.is_multiple_of(PAGE_4K)
            || !phys_start.is_multiple_of(PAGE_4K)
            || !len.is_multiple_of(PAGE_4K)
        {
            return Err(PagingError::UnalignedAddress);
        }
        let mut offset = 0u64;
        while offset < len {
            let v = virt_start + offset;
            let p = phys_start + offset;
            let pml4_idx = ((v >> 39) & 0x1FF) as usize;
            let pdpt_idx = ((v >> 30) & 0x1FF) as usize;
            let pd_idx = ((v >> 21) & 0x1FF) as usize;
            let pt_idx = ((v >> 12) & 0x1FF) as usize;

            let pdpt_phys = self.ensure_child(self.pml4_phys, pml4_idx)?;
            let pd_phys = self.ensure_child(pdpt_phys, pdpt_idx)?;
            let pt_phys = self.ensure_child(pd_phys, pd_idx)?;
            // SAFETY: `pt_phys` was created inside `self.pool`.
            let pt = unsafe { self.pool.table_at(pt_phys) };
            pt[pt_idx] = (p & PTE_ADDR_MASK) | PTE_PRESENT | PTE_WRITABLE;
            offset += PAGE_4K;
        }
        Ok(())
    }

    fn ensure_child(&mut self, parent_phys: u64, idx: usize) -> Result<u64, PagingError> {
        // SAFETY: `parent_phys` was allocated inside `self.pool`.
        let existing = unsafe { self.pool.table_at(parent_phys)[idx] };
        if (existing & PTE_PRESENT) != 0 {
            if (existing & PTE_HUGE) != 0 {
                return Err(PagingError::ConflictingMapping);
            }
            return Ok(existing & PTE_ADDR_MASK);
        }
        let (child_phys, _) = self.pool.alloc_table()?;
        // SAFETY: `parent_phys` was allocated inside `self.pool`.
        unsafe {
            self.pool.table_at(parent_phys)[idx] =
                (child_phys & PTE_ADDR_MASK) | PTE_PRESENT | PTE_WRITABLE;
        }
        Ok(child_phys)
    }

    /// Resolves a virtual address in the constructed page tables (useful for verification/tests).
    #[must_use]
    pub fn translate(&self, virt: u64) -> Option<u64> {
        let pml4_idx = ((virt >> 39) & 0x1FF) as usize;
        let pdpt_idx = ((virt >> 30) & 0x1FF) as usize;
        let pd_idx = ((virt >> 21) & 0x1FF) as usize;
        let pt_idx = ((virt >> 12) & 0x1FF) as usize;

        let pml4 = self.read_table(self.pml4_phys);
        let pml4e = pml4[pml4_idx];
        if (pml4e & PTE_PRESENT) == 0 {
            return None;
        }
        let pdpt = self.read_table(pml4e & PTE_ADDR_MASK);
        let pdpte = pdpt[pdpt_idx];
        if (pdpte & PTE_PRESENT) == 0 {
            return None;
        }
        let pd = self.read_table(pdpte & PTE_ADDR_MASK);
        let pde = pd[pd_idx];
        if (pde & PTE_PRESENT) == 0 {
            return None;
        }
        if (pde & PTE_HUGE) != 0 {
            return Some((pde & PTE_ADDR_MASK) + (virt & (PAGE_2M - 1)));
        }
        let pt = self.read_table(pde & PTE_ADDR_MASK);
        let pte = pt[pt_idx];
        if (pte & PTE_PRESENT) == 0 {
            return None;
        }
        Some((pte & PTE_ADDR_MASK) + (virt & (PAGE_4K - 1)))
    }

    fn read_table(&self, phys: u64) -> &[u64; 512] {
        let offset = (phys - self.pool.base_phys) as usize;
        // SAFETY: `phys` points to a table inside `self.pool`.
        unsafe { &*self.pool.base_ptr.add(offset).cast::<[u64; 512]>() }
    }
}

/// Aligns `addr` down to a 2 MiB boundary.
#[must_use]
pub const fn align_down_2m(addr: u64) -> u64 {
    addr & !(PAGE_2M - 1)
}

/// Aligns `addr` up to a 2 MiB boundary.
#[must_use]
pub const fn align_up_2m(addr: u64) -> Option<u64> {
    let mask = PAGE_2M - 1;
    match addr.checked_add(mask) {
        Some(v) => Some(v & !mask),
        None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zeld_abi::{HHDM_OFFSET, KERNEL_VIRT_BASE};

    #[derive(Clone)]
    #[repr(C, align(4096))]
    struct AlignedPage([u8; 4096]);

    #[test]
    fn maps_identity_hhdm_and_higher_half_kernel() {
        let mut backing = vec![AlignedPage([0u8; 4096]); 32];
        let base_ptr = backing.as_mut_ptr().cast::<u8>();
        let base_phys = 0x1000_0000u64;
        // Simulate identity-like offset translation using local buffer offset.
        // SAFETY: `backing` is 4096-byte aligned and uniquely owned for this test.
        let pool = unsafe { PageTablePool::new(base_phys, base_ptr, 32) }.expect("aligned pool");
        let mut pt = BootPageTables::new(pool).expect("pml4");

        pt.map_range_2m(0, 0, 4 * PAGE_2M).expect("identity 8M");
        pt.map_range_2m(HHDM_OFFSET, 0, 4 * PAGE_2M)
            .expect("hhdm 8M");
        pt.map_range_4k(KERNEL_VIRT_BASE, 0x0040_0000, 3 * PAGE_4K)
            .expect("kernel 12K");

        assert_eq!(pt.translate(0x1234), Some(0x1234));
        assert_eq!(pt.translate(HHDM_OFFSET + 0x20_1234), Some(0x20_1234));
        assert_eq!(pt.translate(KERNEL_VIRT_BASE + 0x1050), Some(0x0040_1050));
        assert_eq!(pt.translate(KERNEL_VIRT_BASE + 0x4000), None);
    }
}
