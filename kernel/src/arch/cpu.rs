//! Low-level x86_64 CPU control register, MSR, and I/O helpers.

/// `IA32_EFER` MSR index.
pub const MSR_IA32_EFER: u32 = 0xC000_0080;
/// `IA32_FS_BASE` MSR index.
pub const MSR_IA32_FS_BASE: u32 = 0xC000_0100;
/// `IA32_GS_BASE` MSR index.
pub const MSR_IA32_GS_BASE: u32 = 0xC000_0101;
/// `IA32_KERNEL_GS_BASE` MSR index.
pub const MSR_IA32_KERNEL_GS_BASE: u32 = 0xC000_0102;
/// `IA32_APIC_BASE` MSR index.
pub const MSR_IA32_APIC_BASE: u32 = 0x0000_001B;

/// `IA32_EFER.NXE` (No-Execute Enable) bit.
pub const EFER_NXE: u64 = 1 << 11;
/// `CR0.WP` (Write Protect) bit.
pub const CR0_WP: u64 = 1 << 16;

/// Reads a 64-bit Model-Specific Register.
///
/// # Safety
///
/// `msr` must be a valid readable MSR for the current CPU model.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[must_use]
pub unsafe fn rdmsr(msr: u32) -> u64 {
    let low: u32;
    let high: u32;
    // SAFETY: Caller guarantees `msr` is valid to read.
    unsafe {
        core::arch::asm!(
            "rdmsr",
            in("ecx") msr,
            out("eax") low,
            out("edx") high,
            options(nomem, nostack, preserves_flags)
        );
    }
    ((high as u64) << 32) | (low as u64)
}

/// Writes a 64-bit Model-Specific Register.
///
/// # Safety
///
/// `msr` and `value` must be valid for the current CPU state.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub unsafe fn wrmsr(msr: u32, value: u64) {
    let low = value as u32;
    let high = (value >> 32) as u32;
    // SAFETY: Caller guarantees `msr` and `value` are valid.
    unsafe {
        core::arch::asm!(
            "wrmsr",
            in("ecx") msr,
            in("eax") low,
            in("edx") high,
            options(nomem, nostack, preserves_flags)
        );
    }
}

/// Enables `IA32_EFER.NXE` and `CR0.WP` so kernel W^X page protections are enforced.
///
/// # Safety
///
/// Must run in ring 0 on an x86_64 CPU supporting NX.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub unsafe fn enable_nx_and_write_protect() {
    // SAFETY: Ring 0 x86_64 control register and EFER setup.
    unsafe {
        let efer = rdmsr(MSR_IA32_EFER);
        if (efer & EFER_NXE) == 0 {
            wrmsr(MSR_IA32_EFER, efer | EFER_NXE);
        }
        let mut cr0: u64;
        core::arch::asm!("mov {}, cr0", out(reg) cr0, options(nomem, nostack, preserves_flags));
        if (cr0 & CR0_WP) == 0 {
            cr0 |= CR0_WP;
            core::arch::asm!("mov cr0, {}", in(reg) cr0, options(nomem, nostack, preserves_flags));
        }
    }
}

/// Reads the current `CR2` page-fault linear address.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[must_use]
pub fn read_cr2() -> u64 {
    let val: u64;
    // SAFETY: Reading `CR2` is side-effect free in ring 0.
    unsafe {
        core::arch::asm!("mov {}, cr2", out(reg) val, options(nomem, nostack, preserves_flags));
    }
    val
}

/// Reads the current `CR3` page-table root physical address.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[must_use]
pub fn read_cr3() -> u64 {
    let val: u64;
    // SAFETY: Reading `CR3` is side-effect free in ring 0.
    unsafe {
        core::arch::asm!("mov {}, cr3", out(reg) val, options(nomem, nostack, preserves_flags));
    }
    val
}

/// Loads a new `CR3` PML4 physical address, flushing non-global TLB entries.
///
/// # Safety
///
/// `pml4_phys` must point to a valid 4-level page table mapping the current
/// instruction stream, stack, and kernel structures.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub unsafe fn write_cr3(pml4_phys: u64) {
    // SAFETY: Caller guarantees `pml4_phys` maps active execution context.
    unsafe {
        core::arch::asm!("mov cr3, {}", in(reg) pml4_phys, options(nostack, preserves_flags));
    }
}

/// Invalidates a single virtual page from the local CPU TLB (`invlpg`).
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline]
pub fn invlpg(virt: u64) {
    // SAFETY: `invlpg` is safe for any virtual address in ring 0.
    unsafe {
        core::arch::asm!("invlpg [{}]", in(reg) virt, options(nostack, preserves_flags));
    }
}

/// Enables interrupts (`sti`).
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline]
pub fn enable_interrupts() {
    // SAFETY: Caller ensures IDT and interrupt handlers are valid.
    unsafe {
        core::arch::asm!("sti", options(nomem, nostack, preserves_flags));
    }
}

/// Disables interrupts (`cli`).
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline]
pub fn disable_interrupts() {
    // SAFETY: Disabling interrupts in ring 0.
    unsafe {
        core::arch::asm!("cli", options(nomem, nostack, preserves_flags));
    }
}

/// Halts the CPU until the next interrupt (`hlt`).
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[inline]
pub fn halt() {
    // SAFETY: `hlt` idles the processor in ring 0.
    unsafe {
        core::arch::asm!("hlt", options(nomem, nostack, preserves_flags));
    }
}

/// Permanent halt loop with interrupts disabled.
pub fn halt_forever() -> ! {
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    disable_interrupts();
    loop {
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        halt();
        #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
        core::hint::spin_loop();
    }
}

/// Idle halt loop leaving interrupts enabled so timer and IPI interrupts wake the CPU.
pub fn idle_loop() -> ! {
    loop {
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        halt();
        #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
        core::hint::spin_loop();
    }
}
