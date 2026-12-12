//! Zeld OS bare-metal microkernel entry point (Phase 2 skeleton).

#![no_std]
#![no_main]

use core::panic::PanicInfo;
use zeld_abi::BootInfo;
use zeld_alloc::BumpRegion;
use zeld_ipc::CapId;

/// Kernel entry point invoked after UEFI boot services exit.
///
/// # Safety
///
/// If non-null, `boot_info` must point to a valid, properly aligned
/// [`BootInfo`] structure initialized by `zeld-boot`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _start(boot_info: *const BootInfo) -> ! {
    if !boot_info.is_null() {
        // SAFETY: Bootloader guarantees `boot_info` points to a valid `BootInfo`
        // structure when non-null.
        let info = unsafe { &*boot_info };
        let _ = info.has_valid_magic();
    }
    let _ = BumpRegion::new(0, 0);
    let _ = CapId(0);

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
fn panic(_info: &PanicInfo) -> ! {
    halt_loop()
}
