//! Local APIC, I/O APIC, 8259 PIC masking, and PIT-calibrated APIC timer.

/// IDT vector assigned to the periodic Local APIC timer interrupt.
pub const APIC_TIMER_VECTOR: u8 = 32;
/// IDT vector assigned to inter-processor reschedule IPIs.
pub const IPI_RESCHED_VECTOR: u8 = 240;
/// IDT vector assigned to the Local APIC spurious interrupt handler.
pub const APIC_SPURIOUS_VECTOR: u8 = 255;

/// Encodes `(icr_high, icr_low)` for an INIT assert IPI to `target_apic_id`.
#[must_use]
pub const fn encode_icr_init(target_apic_id: u32) -> (u32, u32) {
    (target_apic_id << 24, 0x0000_4500)
}

/// Encodes `(icr_high, icr_low)` for a Start-Up IPI (SIPI) targeting real-mode page `vector_page`
/// (`phys_addr >> 12`, e.g. `0x08` for `0x8000`).
#[must_use]
pub const fn encode_icr_sipi(target_apic_id: u32, vector_page: u8) -> (u32, u32) {
    (target_apic_id << 24, 0x0000_4600 | (vector_page as u32))
}

/// Encodes `(icr_high, icr_low)` for a fixed-delivery IPI to `target_apic_id` on `vector`.
#[must_use]
pub const fn encode_icr_fixed(target_apic_id: u32, vector: u8) -> (u32, u32) {
    (target_apic_id << 24, 0x0000_4000 | (vector as u32))
}

/// Encodes a 64-bit I/O APIC redirection table entry as `(low_u32, high_u32)`.
#[must_use]
pub const fn encode_ioapic_redir(
    vector: u8,
    dest_apic_id: u8,
    active_low: bool,
    level_triggered: bool,
    masked: bool,
) -> (u32, u32) {
    let mut low = vector as u32;
    if active_low {
        low |= 1 << 13;
    }
    if level_triggered {
        low |= 1 << 15;
    }
    if masked {
        low |= 1 << 16;
    }
    let high = (dest_apic_id as u32) << 24;
    (low, high)
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod native {
    use super::*;
    use crate::acpi::madt::MadtInfo;
    use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

    const LAPIC_REG_ID: u32 = 0x020;
    const LAPIC_REG_TPR: u32 = 0x080;
    const LAPIC_REG_EOI: u32 = 0x0B0;
    const LAPIC_REG_DFR: u32 = 0x0E0;
    const LAPIC_REG_SVR: u32 = 0x0F0;
    const LAPIC_REG_ESR: u32 = 0x280;
    const LAPIC_REG_ICR_LOW: u32 = 0x300;
    const LAPIC_REG_ICR_HIGH: u32 = 0x310;
    const LAPIC_REG_LVT_TIMER: u32 = 0x320;
    const LAPIC_REG_TIMER_INIT: u32 = 0x380;
    const LAPIC_REG_TIMER_CURR: u32 = 0x390;
    const LAPIC_REG_TIMER_DIV: u32 = 0x3E0;

    const APIC_GLOBAL_ENABLE: u64 = 1 << 11;
    const ICR_DELIVERY_STATUS: u32 = 1 << 12;
    const SVR_ENABLE_APIC: u32 = 1 << 8;

    const IOAPIC_REG_SEL: usize = 0x00;
    const IOAPIC_REG_WIN: usize = 0x10;
    const IOAPIC_VER: u32 = 0x01;
    const IOAPIC_REDTBL_BASE: u32 = 0x10;

    static LAPIC_VIRT_BASE: AtomicU64 = AtomicU64::new(0);
    static IOAPIC_VIRT_BASE: AtomicU64 = AtomicU64::new(0);
    static IOAPIC_GSI_BASE: AtomicU32 = AtomicU32::new(0);
    static IOAPIC_MAX_REDIRS: AtomicU32 = AtomicU32::new(0);
    static CALIBRATED_TICKS_10MS: AtomicU32 = AtomicU32::new(1_000_000);

    /// Masks all legacy 8259A PIC interrupts after remapping them out of CPU exception vectors.
    pub fn disable_legacy_pic() {
        // SAFETY: Standard PC 8259A PIC I/O ports (`0x20/0x21` and `0xA0/0xA1`).
        unsafe {
            outb(0x20, 0x11);
            outb(0xA0, 0x11);
            outb(0x21, 0x20);
            outb(0xA1, 0x28);
            outb(0x21, 0x04);
            outb(0xA1, 0x02);
            outb(0x21, 0x01);
            outb(0xA1, 0x01);
            outb(0x21, 0xFF);
            outb(0xA1, 0xFF);
        }
    }

    /// Maps Local APIC and I/O APIC MMIO windows from `madt`, initializes BSP LAPIC,
    /// masks all I/O APIC redirection entries, and calibrates the APIC timer.
    pub fn init_bsp(madt: &MadtInfo) -> (u32, usize) {
        disable_legacy_pic();

        let lapic_virt = crate::mm::paging::map_mmio_page(madt.local_apic_addr)
            .expect("failed to map Local APIC MMIO");
        LAPIC_VIRT_BASE.store(lapic_virt, Ordering::Release);

        init_local_apic_on_cpu();

        let mut ioapic_max_redirs = 0usize;
        if let Some(first_ioapic) = madt.io_apics.first() {
            let ioapic_virt = crate::mm::paging::map_mmio_page(u64::from(first_ioapic.address))
                .expect("failed to map I/O APIC MMIO");
            IOAPIC_GSI_BASE.store(first_ioapic.gsi_base, Ordering::Release);
            ioapic_max_redirs = mask_all_ioapic_entries(ioapic_virt);
            IOAPIC_MAX_REDIRS.store(ioapic_max_redirs as u32, Ordering::Release);
            IOAPIC_VIRT_BASE.store(ioapic_virt, Ordering::Release);
        }

        let ticks_10ms = calibrate_lapic_timer_10ms();
        CALIBRATED_TICKS_10MS.store(ticks_10ms, Ordering::Release);

        (current_lapic_id(), ioapic_max_redirs)
    }

    /// Enables the Local APIC on the calling CPU (used by both BSP and APs).
    pub fn init_local_apic_on_cpu() {
        // SAFETY: `IA32_APIC_BASE` MSR is architectural on x86_64 CPUs with APIC.
        unsafe {
            let base_msr = crate::arch::cpu::rdmsr(crate::arch::cpu::MSR_IA32_APIC_BASE);
            if (base_msr & APIC_GLOBAL_ENABLE) == 0 {
                crate::arch::cpu::wrmsr(
                    crate::arch::cpu::MSR_IA32_APIC_BASE,
                    base_msr | APIC_GLOBAL_ENABLE,
                );
            }
        }

        lapic_write(LAPIC_REG_DFR, 0xFFFF_FFFF);
        lapic_write(LAPIC_REG_TPR, 0);
        lapic_write(
            LAPIC_REG_SVR,
            SVR_ENABLE_APIC | u32::from(APIC_SPURIOUS_VECTOR),
        );
        lapic_write(LAPIC_REG_ESR, 0);
    }

    /// Starts the periodic Local APIC timer on the calling CPU using calibrated 10ms ticks.
    pub fn start_local_timer(vector: u8) {
        let ticks = CALIBRATED_TICKS_10MS.load(Ordering::Acquire).max(10_000);
        lapic_write(LAPIC_REG_TIMER_DIV, 0x3);
        lapic_write(LAPIC_REG_LVT_TIMER, 0x0002_0000 | u32::from(vector));
        lapic_write(LAPIC_REG_TIMER_INIT, ticks);
    }

    /// Reads the Local APIC ID of the calling CPU.
    #[must_use]
    pub fn current_lapic_id() -> u32 {
        lapic_read(LAPIC_REG_ID) >> 24
    }

    /// Signals End-of-Interrupt (`EOI`) to the Local APIC.
    #[inline]
    pub fn send_eoi() {
        lapic_write(LAPIC_REG_EOI, 0);
    }

    /// Sends an INIT assert IPI to `target_apic_id`.
    pub fn send_init_ipi(target_apic_id: u32) {
        let (hi, lo) = encode_icr_init(target_apic_id);
        write_icr(hi, lo);
    }

    /// Sends a SIPI targeting real-mode page `vector_page` to `target_apic_id`.
    pub fn send_sipi(target_apic_id: u32, vector_page: u8) {
        let (hi, lo) = encode_icr_sipi(target_apic_id, vector_page);
        write_icr(hi, lo);
    }

    /// Sends a fixed-delivery IPI on `vector` to `target_apic_id`.
    pub fn send_fixed_ipi(target_apic_id: u32, vector: u8) {
        let (hi, lo) = encode_icr_fixed(target_apic_id, vector);
        write_icr(hi, lo);
    }

    /// Routes a Global System Interrupt (`gsi`) on the primary I/O APIC if `gsi` falls
    /// within `[gsi_base, gsi_base + max_redirs)`.
    pub fn route_ioapic_irq(
        gsi: u32,
        vector: u8,
        dest_apic_id: u8,
        active_low: bool,
        level_triggered: bool,
    ) -> bool {
        let base = IOAPIC_VIRT_BASE.load(Ordering::Acquire);
        if base == 0 {
            return false;
        }
        let gsi_base = IOAPIC_GSI_BASE.load(Ordering::Acquire);
        let max_redirs = IOAPIC_MAX_REDIRS.load(Ordering::Acquire);
        let Some(pin) = gsi.checked_sub(gsi_base) else {
            return false;
        };
        if pin >= max_redirs {
            return false;
        }
        let (low, high) =
            encode_ioapic_redir(vector, dest_apic_id, active_low, level_triggered, false);
        let reg_low = IOAPIC_REDTBL_BASE + pin * 2;
        ioapic_write(base, reg_low + 1, high);
        ioapic_write(base, reg_low, low);
        true
    }

    /// Busy-waits approximately `ms` milliseconds using PIT Channel 2.
    pub fn pit_delay_ms(ms: u32) {
        for _ in 0..ms {
            pit_wait_ticks(1193);
        }
    }

    /// Busy-waits approximately `us` microseconds using PIT Channel 2.
    pub fn pit_delay_us(us: u32) {
        let ticks = ((u64::from(us) * 1_193_182) / 1_000_000).clamp(1, 65_535) as u16;
        pit_wait_ticks(ticks);
    }

    fn calibrate_lapic_timer_10ms() -> u32 {
        lapic_write(LAPIC_REG_TIMER_DIV, 0x3);
        lapic_write(LAPIC_REG_LVT_TIMER, 0x0001_0000);
        lapic_write(LAPIC_REG_TIMER_INIT, u32::MAX);

        pit_wait_ticks(11_932);

        let current = lapic_read(LAPIC_REG_TIMER_CURR);
        lapic_write(LAPIC_REG_TIMER_INIT, 0);

        let elapsed = u32::MAX.saturating_sub(current);
        if elapsed < 1_000 { 1_000_000 } else { elapsed }
    }

    fn pit_wait_ticks(reload: u16) {
        // SAFETY: Standard PC PIT Channel 2 ports (`0x42`, `0x43`, `0x61`).
        unsafe {
            // Ensure GATE2 and speaker are disabled before programming mode/reload,
            // then raise GATE2 so OUT2 starts low and rises on terminal count.
            let port61 = inb(0x61) & 0xFC;
            outb(0x61, port61);
            outb(0x43, 0xB0);
            outb(0x42, (reload & 0xFF) as u8);
            outb(0x42, (reload >> 8) as u8);
            outb(0x61, port61 | 0x01);

            for _ in 0..10_000_000u32 {
                if (inb(0x61) & 0x20) != 0 {
                    break;
                }
                core::hint::spin_loop();
            }
        }
    }

    fn write_icr(hi: u32, lo: u32) {
        wait_icr_idle();
        lapic_write(LAPIC_REG_ICR_HIGH, hi);
        lapic_write(LAPIC_REG_ICR_LOW, lo);
        wait_icr_idle();
    }

    fn wait_icr_idle() {
        for _ in 0..100_000 {
            if (lapic_read(LAPIC_REG_ICR_LOW) & ICR_DELIVERY_STATUS) == 0 {
                return;
            }
            core::hint::spin_loop();
        }
    }

    fn mask_all_ioapic_entries(base: u64) -> usize {
        let ver = ioapic_read(base, IOAPIC_VER);
        let count = (((ver >> 16) & 0xFF) + 1) as usize;
        let (low, high) = encode_ioapic_redir(0xFE, 0, false, false, true);
        for idx in 0..count {
            let reg = IOAPIC_REDTBL_BASE + (idx as u32) * 2;
            ioapic_write(base, reg + 1, high);
            ioapic_write(base, reg, low);
        }
        count
    }

    #[inline]
    fn lapic_read(offset: u32) -> u32 {
        let base = LAPIC_VIRT_BASE.load(Ordering::Acquire);
        let ptr = (base + u64::from(offset)) as *const u32;
        // SAFETY: `LAPIC_VIRT_BASE` points to the mapped 4 KiB uncacheable LAPIC MMIO page.
        unsafe { ptr.read_volatile() }
    }

    #[inline]
    fn lapic_write(offset: u32, val: u32) {
        let base = LAPIC_VIRT_BASE.load(Ordering::Acquire);
        let ptr = (base + u64::from(offset)) as *mut u32;
        // SAFETY: `LAPIC_VIRT_BASE` points to the mapped 4 KiB uncacheable LAPIC MMIO page.
        unsafe { ptr.write_volatile(val) }
    }

    fn ioapic_read(base: u64, reg: u32) -> u32 {
        let sel = (base + IOAPIC_REG_SEL as u64) as *mut u32;
        let win = (base + IOAPIC_REG_WIN as u64) as *const u32;
        // SAFETY: `base` points to the mapped I/O APIC MMIO page.
        unsafe {
            sel.write_volatile(reg);
            win.read_volatile()
        }
    }

    fn ioapic_write(base: u64, reg: u32, val: u32) {
        let sel = (base + IOAPIC_REG_SEL as u64) as *mut u32;
        let win = (base + IOAPIC_REG_WIN as u64) as *mut u32;
        // SAFETY: `base` points to the mapped I/O APIC MMIO page.
        unsafe {
            sel.write_volatile(reg);
            win.write_volatile(val);
        }
    }

    #[inline]
    unsafe fn outb(port: u16, val: u8) {
        // SAFETY: Caller owns the PC legacy I/O port.
        unsafe {
            core::arch::asm!(
                "out dx, al",
                in("dx") port,
                in("al") val,
                options(nomem, nostack, preserves_flags)
            );
        }
    }

    #[inline]
    unsafe fn inb(port: u16) -> u8 {
        let val: u8;
        // SAFETY: Caller owns the PC legacy I/O port.
        unsafe {
            core::arch::asm!(
                "in al, dx",
                out("al") val,
                in("dx") port,
                options(nomem, nostack, preserves_flags)
            );
        }
        val
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub use native::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_lapic_init_sipi_and_fixed_icr() {
        assert_eq!(encode_icr_init(3), (3 << 24, 0x0000_4500));
        assert_eq!(encode_icr_sipi(2, 0x08), (2 << 24, 0x0000_4608));
        assert_eq!(encode_icr_fixed(1, 240), (1 << 24, 0x0000_40F0));
    }

    #[test]
    fn encodes_ioapic_redirection_entries() {
        let (lo, hi) = encode_ioapic_redir(33, 2, true, true, false);
        assert_eq!(hi, 2 << 24);
        assert_eq!(lo & 0xFF, 33);
        assert_ne!(lo & (1 << 13), 0);
        assert_ne!(lo & (1 << 15), 0);
        assert_eq!(lo & (1 << 16), 0);

        let (masked_lo, _) = encode_ioapic_redir(34, 0, false, false, true);
        assert_ne!(masked_lo & (1 << 16), 0);
    }
}
