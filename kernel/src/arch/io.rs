//! Portable x86 port I/O primitives shared by drivers and power management.

/// Reads one byte from `port`.
///
/// # Safety
///
/// `port` must be a readable I/O port and the caller must accept device side effects.
#[inline]
pub unsafe fn inb(port: u16) -> u8 {
    let value: u8;
    // SAFETY: Caller guarantees `port` is readable.
    unsafe {
        core::arch::asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Writes one byte to `port`.
///
/// # Safety
///
/// `port` must be a writable I/O port and the caller must accept device side effects.
#[inline]
pub unsafe fn outb(port: u16, value: u8) {
    // SAFETY: Caller guarantees `port` is writable.
    unsafe {
        core::arch::asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack, preserves_flags));
    }
}

/// Reads one 16-bit word from `port`.
///
/// # Safety
///
/// `port` must be a readable 16-bit I/O port.
#[inline]
pub unsafe fn inw(port: u16) -> u16 {
    let value: u16;
    // SAFETY: Caller guarantees `port` is readable.
    unsafe {
        core::arch::asm!("in ax, dx", in("dx") port, out("ax") value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Writes one 16-bit word to `port`.
///
/// # Safety
///
/// `port` must be a writable 16-bit I/O port.
#[inline]
pub unsafe fn outw(port: u16, value: u16) {
    // SAFETY: Caller guarantees `port` is writable.
    unsafe {
        core::arch::asm!("out dx, ax", in("dx") port, in("ax") value, options(nomem, nostack, preserves_flags));
    }
}

/// Reads one 32-bit dword from `port`.
///
/// # Safety
///
/// `port` must be a readable 32-bit I/O port.
#[inline]
pub unsafe fn inl(port: u16) -> u32 {
    let value: u32;
    // SAFETY: Caller guarantees `port` is readable.
    unsafe {
        core::arch::asm!("in eax, dx", in("dx") port, out("eax") value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Writes one 32-bit dword to `port`.
///
/// # Safety
///
/// `port` must be a writable 32-bit I/O port.
#[inline]
pub unsafe fn outl(port: u16, value: u32) {
    // SAFETY: Caller guarantees `port` is writable.
    unsafe {
        core::arch::asm!("out dx, eax", in("dx") port, in("eax") value, options(nomem, nostack, preserves_flags));
    }
}

/// Small I/O delay through the unused port `0x80` (legacy POST register).
///
/// # Safety
///
/// Port `0x80` is a standard side-effect-safe POST port on x86 PCs.
#[inline]
pub unsafe fn io_wait() {
    // SAFETY: Port 0x80 is the conventional x86 delay port.
    unsafe {
        outb(0x80, 0);
    }
}
