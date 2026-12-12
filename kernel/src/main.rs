//! Zeld OS bare-metal microkernel entry point.

#![no_std]
#![no_main]

mod serial;

use core::fmt::Write as _;
use core::panic::PanicInfo;
use serial::{COM1_PORT, SerialPort};
use zeld_abi::{BootInfo, MemoryRegionKind};
use zeld_alloc::BumpRegion;
use zeld_ipc::CapId;

/// Kernel entry point invoked by `zeld-boot` after `ExitBootServices`.
///
/// # Safety
///
/// If non-null, `boot_info` must point to a valid, properly aligned
/// [`BootInfo`] structure mapped in the kernel address space.
#[unsafe(no_mangle)]
pub unsafe extern "sysv64" fn _start(boot_info: *const BootInfo) -> ! {
    let mut com1 = SerialPort::new(COM1_PORT);
    com1.init();
    let _ = writeln!(
        com1,
        "[zeld-kernel] Zeld OS microkernel entered higher-half"
    );

    if boot_info.is_null() {
        let _ = writeln!(com1, "[zeld-kernel] ERROR: null BootInfo pointer");
        halt_loop();
    }

    // SAFETY: Bootloader guarantees `boot_info` points to an initialized, aligned `BootInfo`.
    let info = unsafe { &*boot_info };
    if !info.has_valid_magic() {
        let _ = writeln!(
            com1,
            "[zeld-kernel] ERROR: invalid BootInfo magic=0x{:x}",
            info.magic
        );
        halt_loop();
    }

    // SAFETY: `memory_map_phys` and `memory_map_len` were populated by `zeld-boot` and
    // mapped via `hhdm_offset`.
    let regions = unsafe { info.memory_map() };
    let usable_bytes: u64 = regions
        .iter()
        .filter(|r| r.kind == MemoryRegionKind::Usable)
        .map(|r| r.len)
        .sum();

    let _ = writeln!(
        com1,
        "[zeld-kernel] BootInfo ok: regions={} usable_mib={} rsdp=0x{:x} fb={:?}",
        regions.len(),
        usable_bytes / (1024 * 1024),
        info.rsdp_phys,
        info.framebuffer().map(|fb| (fb.width, fb.height, fb.addr))
    );

    let _ = BumpRegion::new(0, 0);
    let _ = CapId(0);
    let _ = writeln!(com1, "ZELD_OK");

    halt_loop()
}

fn halt_loop() -> ! {
    loop {
        #[cfg(target_arch = "x86_64")]
        // SAFETY: `hlt` idles the CPU until the next interrupt without touching memory.
        unsafe {
            core::arch::asm!("hlt", options(nomem, nostack, preserves_flags));
        }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let mut com1 = SerialPort::new(COM1_PORT);
    let _ = writeln!(com1, "[zeld-kernel] PANIC: {info}");
    halt_loop()
}
