//! ACPI S5 shutdown and platform reset for the Zeld desktop power menu.

use crate::acpi::fadt::FadtInfo;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, Ordering};

/// Write-only x86 `outb` helper for power-management registers.
///
/// # Safety
///
/// `port` must be a valid I/O port and the caller must accept device side effects.
unsafe fn outb(port: u16, value: u8) {
    // SAFETY: Caller guarantees a valid power-management I/O port.
    unsafe {
        core::arch::asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

/// Write-only x86 `outw` helper for ACPI PM1 control blocks.
///
/// # Safety
///
/// `port` must be a valid 16-bit I/O port and the caller must accept device side effects.
unsafe fn outw(port: u16, value: u16) {
    // SAFETY: Caller guarantees a valid power-management I/O port.
    unsafe {
        core::arch::asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack, preserves_flags));
    }
}

/// Read-only x86 `inb` helper used for the 8042 status port.
///
/// # Safety
///
/// `port` must be a readable I/O port.
unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: Caller guarantees a readable I/O port.
    unsafe {
        core::arch::asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    }
    value
}

const SLP_EN: u16 = 1 << 13;
/// S5 sleep type used by all PC firmware (`_S5` = 5).
const S5_SLEEP_TYPE: u16 = 5 << 10;

static PM1A_CONTROL: AtomicU16 = AtomicU16::new(0);
static PM1B_CONTROL: AtomicU16 = AtomicU16::new(0);
static RESET_PORT: AtomicU16 = AtomicU16::new(0xCF9);
static RESET_VALUE: AtomicU8 = AtomicU8::new(0x06);
static READY: AtomicBool = AtomicBool::new(false);

/// Records ACPI PM1 control blocks and the reset register from the FADT.
pub fn init(fadt: &FadtInfo) {
    let pm1a = fadt.pm1a_control_block as u16;
    let pm1b = fadt.pm1b_control_block as u16;
    PM1A_CONTROL.store(pm1a, Ordering::Release);
    PM1B_CONTROL.store(pm1b, Ordering::Release);
    if fadt.reset_register.is_io() {
        RESET_PORT.store(fadt.reset_register.address as u16, Ordering::Release);
        if fadt.reset_value != 0 {
            RESET_VALUE.store(fadt.reset_value, Ordering::Release);
        }
    }
    READY.store(pm1a != 0, Ordering::Release);
}

/// Returns `true` when an ACPI PM1a control block is available for S5 shutdown.
#[must_use]
pub fn is_ready() -> bool {
    READY.load(Ordering::Acquire)
}

/// Powers the machine off through ACPI S5, falling back to known VM PM ports.
pub fn shutdown() -> ! {
    let pm1a = PM1A_CONTROL.load(Ordering::Acquire);
    let pm1b = PM1B_CONTROL.load(Ordering::Acquire);
    let sleep_value = S5_SLEEP_TYPE | SLP_EN;

    // SAFETY: PM1 control blocks come from the validated ACPI FADT.
    unsafe {
        if pm1a != 0 {
            outw(pm1a, sleep_value);
        }
        if pm1b != 0 {
            outw(pm1b, sleep_value);
        }
        if !is_ready() {
            // Fallback PM1a control windows used by QEMU q35/i440fx and Bochs.
            for port in [0x0604u16, 0xB004, 0x4004] {
                outw(port, SLP_EN);
                outw(port, sleep_value);
            }
        }
    }

    loop {
        // SAFETY: Interrupts are disabled and the CPU is halted until reset/power loss.
        unsafe {
            core::arch::asm!("cli; hlt", options(nomem, nostack));
        }
    }
}

/// Resets the machine through the ACPI reset register, the 8042 controller, or a triple fault.
pub fn reboot() -> ! {
    let port = RESET_PORT.load(Ordering::Acquire);
    let value = RESET_VALUE.load(Ordering::Acquire);

    // SAFETY: ACPI reset register + legacy PCI/8042 reset ports are standard on x86_64 PCs.
    unsafe {
        outb(port, value);
        outb(0xCF9, 0x02);
        outb(0xCF9, 0x06);

        for _ in 0..100_000 {
            if (inb(0x64) & 0x02) == 0 {
                break;
            }
            core::hint::spin_loop();
        }
        outb(0x64, 0xFE);

        // Last resort: load an empty IDT and raise an interrupt to force a triple fault.
        let zero_limit: u16 = 0;
        let zero_base: u64 = 0;
        #[repr(C, packed)]
        struct Descriptor {
            limit: u16,
            base: u64,
        }
        let descriptor = Descriptor {
            limit: zero_limit,
            base: zero_base,
        };
        core::arch::asm!("lidt [{}]", in(reg) &descriptor, options(nostack));
        core::arch::asm!("int3");
    }

    loop {
        // SAFETY: Waiting for the platform reset to take effect.
        unsafe {
            core::arch::asm!("cli; hlt", options(nomem, nostack));
        }
    }
}
