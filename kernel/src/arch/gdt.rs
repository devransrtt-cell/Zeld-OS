//! x86_64 Global Descriptor Table (GDT) and Task State Segment (TSS) with IST support.

/// Kernel 64-bit code segment selector (`GDT[1]`, RPL 0).
pub const KERNEL_CODE_SELECTOR: u16 = 0x08;
/// Kernel 64-bit data segment selector (`GDT[2]`, RPL 0).
pub const KERNEL_DATA_SELECTOR: u16 = 0x10;
/// User 64-bit data segment selector (`GDT[3]`, RPL 3).
pub const USER_DATA_SELECTOR: u16 = 0x18 | 3;
/// User 64-bit code segment selector (`GDT[4]`, RPL 3).
pub const USER_CODE_SELECTOR: u16 = 0x20 | 3;
/// 64-bit TSS segment selector (`GDT[5..6]`, RPL 0).
pub const TSS_SELECTOR: u16 = 0x28;

/// IST slot index (1-based in IDT) dedicated to `#DF` (Double Fault).
pub const DOUBLE_FAULT_IST_INDEX: u8 = 1;

const KERNEL_CODE_DESC: u64 = 0x00AF_9A00_0000_FFFF;
const KERNEL_DATA_DESC: u64 = 0x00CF_9200_0000_FFFF;
const USER_DATA_DESC: u64 = 0x00CF_F200_0000_FFFF;
const USER_CODE_DESC: u64 = 0x00AF_FA00_0000_FFFF;

/// x86_64 64-bit Task State Segment (`104` bytes).
#[derive(Debug, Clone, Copy)]
#[repr(C, packed(4))]
pub struct TaskStateSegment {
    pub _reserved1: u32,
    pub rsp: [u64; 3],
    pub _reserved2: u64,
    pub ist: [u64; 7],
    pub _reserved3: u64,
    pub _reserved4: u16,
    pub iomap_base: u16,
}

const _: () = assert!(size_of::<TaskStateSegment>() == 104);

impl TaskStateSegment {
    /// Creates a zeroed TSS with `iomap_base` set past the end of the TSS (no IOPB).
    #[must_use]
    pub const fn new() -> Self {
        Self {
            _reserved1: 0,
            rsp: [0; 3],
            _reserved2: 0,
            ist: [0; 7],
            _reserved3: 0,
            _reserved4: 0,
            iomap_base: size_of::<Self>() as u16,
        }
    }
}

impl Default for TaskStateSegment {
    fn default() -> Self {
        Self::new()
    }
}

/// GDTR pointer passed to `lgdt`.
#[derive(Debug, Clone, Copy)]
#[repr(C, packed)]
pub struct GdtDescriptor {
    pub limit: u16,
    pub base: u64,
}

/// Per-CPU GDT table containing null, kernel, user, and 16-byte TSS entries.
#[derive(Debug, Clone, Copy)]
#[repr(C, align(16))]
pub struct GdtTable {
    entries: [u64; 7],
}

impl GdtTable {
    /// Builds a GDT pointing its 16-byte TSS descriptor to `tss_addr`.
    #[must_use]
    pub const fn for_tss(tss_addr: u64) -> Self {
        let (tss_low, tss_high) = encode_tss_descriptor(tss_addr, size_of::<TaskStateSegment>());
        Self {
            entries: [
                0,
                KERNEL_CODE_DESC,
                KERNEL_DATA_DESC,
                USER_DATA_DESC,
                USER_CODE_DESC,
                tss_low,
                tss_high,
            ],
        }
    }

    /// Returns the raw GDT descriptor entries.
    #[must_use]
    pub const fn entries(&self) -> &[u64; 7] {
        &self.entries
    }

    /// Builds a [`GdtDescriptor`] pointing to this table.
    #[must_use]
    pub fn descriptor(&self) -> GdtDescriptor {
        GdtDescriptor {
            limit: (size_of::<Self>() - 1) as u16,
            base: core::ptr::from_ref(self) as u64,
        }
    }
}

/// Per-CPU combined GDT + TSS storage.
#[repr(C, align(16))]
pub struct CpuGdt {
    pub tss: TaskStateSegment,
    pub gdt: GdtTable,
}

impl CpuGdt {
    /// Creates an unlinked [`CpuGdt`]; call [`Self::init_and_load`] before enabling interrupts.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            tss: TaskStateSegment::new(),
            gdt: GdtTable::for_tss(0),
        }
    }

    /// Configures `IST1` for double faults, sets `RSP0`, encodes the TSS descriptor,
    /// and loads `GDTR`, segment registers, and `TR` on the current CPU.
    ///
    /// # Safety
    ///
    /// `self` must remain at a fixed, mapped virtual address for as long as the CPU
    /// uses this GDT/TSS, and `double_fault_stack_top` must point to a valid 16-byte
    /// aligned stack top.
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    pub unsafe fn init_and_load(&mut self, rsp0: u64, double_fault_stack_top: u64) {
        self.tss.rsp[0] = rsp0;
        self.tss.ist[(DOUBLE_FAULT_IST_INDEX - 1) as usize] = double_fault_stack_top;
        let tss_addr = core::ptr::from_ref(&self.tss) as u64;
        self.gdt = GdtTable::for_tss(tss_addr);
        let gdtr = self.gdt.descriptor();

        // SAFETY: `gdtr` points to `self.gdt` with valid 64-bit code/data/TSS descriptors.
        unsafe {
            core::arch::asm!(
                "lgdt [{gdtr}]",
                "push {kcs}",
                "lea rax, [rip + 2f]",
                "push rax",
                "retfq",
                "2:",
                "mov ds, {kds:x}",
                "mov es, {kds:x}",
                "mov ss, {kds:x}",
                "xor eax, eax",
                "mov fs, ax",
                "mov gs, ax",
                "ltr {tss_sel:x}",
                gdtr = in(reg) &gdtr,
                kcs = in(reg) u64::from(KERNEL_CODE_SELECTOR),
                kds = in(reg) KERNEL_DATA_SELECTOR,
                tss_sel = in(reg) TSS_SELECTOR,
                out("rax") _,
            );
        }
    }

    /// Updates `TSS.RSP0` for ring-3 -> ring-0 transitions on this CPU.
    pub fn set_rsp0(&mut self, rsp0: u64) {
        self.tss.rsp[0] = rsp0;
    }

    /// Returns the virtual address of `tss.rsp[0]` for fast per-CPU context switches.
    #[must_use]
    pub fn rsp0_ptr(&mut self) -> u64 {
        &raw mut self.tss.rsp[0] as u64
    }
}

impl Default for CpuGdt {
    fn default() -> Self {
        Self::new()
    }
}

/// Encodes a 16-byte 64-bit Available TSS system segment descriptor `(low, high)`.
#[must_use]
pub const fn encode_tss_descriptor(base: u64, tss_size: usize) -> (u64, u64) {
    let limit = (tss_size.saturating_sub(1)) as u64;
    let low = (limit & 0xFFFF)
        | ((base & 0x00FF_FFFF) << 16)
        | (0x89u64 << 40)
        | (((limit >> 16) & 0xF) << 48)
        | (((base >> 24) & 0xFF) << 56);
    let high = base >> 32;
    (low, high)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_tss_and_gdt_selectors_correctly() {
        let base = 0xFFFF_8000_1234_5678u64;
        let gdt = GdtTable::for_tss(base);
        let entries = gdt.entries();
        assert_eq!(entries[0], 0);
        assert_eq!(entries[1], KERNEL_CODE_DESC);
        assert_eq!(entries[2], KERNEL_DATA_DESC);
        assert_eq!(entries[3], USER_DATA_DESC);
        assert_eq!(entries[4], USER_CODE_DESC);

        // Verify 64-bit TSS descriptor low/high layout.
        let low = entries[5];
        let high = entries[6];
        let decoded_limit = low & 0xFFFF;
        let decoded_base = ((low >> 16) & 0xFF_FFFF) | (((low >> 56) & 0xFF) << 24) | (high << 32);
        let decoded_type = (low >> 40) & 0xFF;

        assert_eq!(decoded_limit, 103);
        assert_eq!(decoded_base, base);
        assert_eq!(decoded_type, 0x89);
    }
}
