//! Zeld Ring 3 init program: static ELF64 payload loaded by the kernel.
//!
//! It exercises the Stage 6 loader: the kernel maps each `PT_LOAD` segment into
//! an isolated address space, jumps to `_start`, and the program talks back
//! through `int 0x80` (`SYS_LOG`, then `SYS_EXIT`).

#![no_std]
#![no_main]

use core::arch::asm;

const SYS_EXIT: u64 = 0;
const SYS_LOG: u64 = 5;
const EXIT_OK: u64 = 0x6006;

const BANNER: &[u8] = b"ZELD_STAGE6_USER_OK ring3-elf says hello\n";
const SECOND: &[u8] = b"zeld-elf: PT_LOAD mapped, .rodata readable\n";

/// Wraps a `int 0x80` call and returns the kernel-provided `rax`.
///
/// # Safety
/// `arg0..arg2` must point at memory valid in the current user address space.
unsafe fn syscall(num: u64, arg0: u64, arg1: u64, arg2: u64) -> u64 {
    let mut ret = num;
    unsafe {
        asm!(
            "int 0x80",
            inout("rax") ret,
            in("rdi") arg0,
            in("rsi") arg1,
            in("rdx") arg2,
            options(nostack, preserves_flags)
        );
    }
    ret
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    unsafe {
        syscall(SYS_LOG, BANNER.as_ptr() as u64, BANNER.len() as u64, 0);
        syscall(SYS_LOG, SECOND.as_ptr() as u64, SECOND.len() as u64, 0);
        syscall(SYS_EXIT, EXIT_OK, 0, 0);
    }
    loop {
        core::hint::spin_loop();
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
