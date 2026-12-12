//! Zeld OS bare-metal microkernel entry point.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::panic::PanicInfo;
use zeld_abi::BootInfo;
use zeld_ipc::CapId;
use zeld_kernel::arch::cpu::halt_forever;
use zeld_kernel::arch::gdt::CpuGdt;
use zeld_kernel::arch::idt;
use zeld_kernel::mm::paging::{KERNEL_HEAP_BASE, KERNEL_HEAP_SIZE};
use zeld_kernel::mm::{frame, heap, paging};
use zeld_kernel::serial;
use zeld_kernel::sync::IrqSpinLock;
use zeld_kernel::{kprintln, kprintln_unlocked};

const DOUBLE_FAULT_STACK_SIZE: usize = 16 * 1024;

#[repr(C, align(16))]
struct AlignedStack([u8; DOUBLE_FAULT_STACK_SIZE]);

static BSP_GDT: IrqSpinLock<CpuGdt> = IrqSpinLock::new(CpuGdt::new());
static mut BSP_DF_STACK: AlignedStack = AlignedStack([0; DOUBLE_FAULT_STACK_SIZE]);

/// Kernel entry point invoked by `zeld-boot` after `ExitBootServices`.
///
/// # Safety
///
/// `boot_info` must point to a valid, properly aligned [`BootInfo`] structure
/// mapped in the higher-half kernel address space.
#[unsafe(no_mangle)]
pub unsafe extern "sysv64" fn _start(boot_info: *const BootInfo) -> ! {
    serial::init();
    kprintln!("[zeld-kernel] Zeld OS microkernel starting");

    if boot_info.is_null() {
        kprintln!("[zeld-kernel] FATAL: null BootInfo pointer");
        halt_forever();
    }

    // SAFETY: Bootloader guarantees `boot_info` points to an initialized, aligned `BootInfo`.
    let info = unsafe { &*boot_info };
    if !info.has_valid_magic() {
        kprintln!(
            "[zeld-kernel] FATAL: invalid BootInfo magic=0x{:x}",
            info.magic
        );
        halt_forever();
    }

    // Initialize BSP GDT + TSS (with dedicated IST1 double-fault stack) and IDT.
    let rsp_now = current_rsp();
    // SAFETY: `BSP_DF_STACK` is static, 16-byte aligned, and exclusively used for BSP IST1.
    let df_top = (&raw const BSP_DF_STACK).cast::<u8>() as u64 + DOUBLE_FAULT_STACK_SIZE as u64;
    // SAFETY: `BSP_GDT` is static and remains mapped across the kernel's lifetime.
    unsafe {
        BSP_GDT.lock().init_and_load(rsp_now, df_top);
    }
    idt::init_and_load_bsp();
    kprintln!("[zeld-kernel] GDT+TSS (IST1=0x{:x}) and IDT loaded", df_top);

    // Initialize bitmap physical frame allocator from UEFI memory map.
    // SAFETY: `info.memory_map()` and HHDM are active and valid.
    let (total_frames, free_frames) = unsafe { frame::init(info) };
    kprintln!(
        "[zeld-kernel] Frame allocator ready: total_frames={} free_frames={} ({} MiB free)",
        total_frames,
        free_frames,
        (free_frames * 4) / 1024
    );

    // Build permanent 4-level higher-half W^X page tables and switch CR3.
    let pml4_phys = paging::init_kernel_paging(info);
    kprintln!(
        "[zeld-kernel] 4-level higher-half paging active cr3=0x{:x}",
        pml4_phys
    );

    // Initialize global kernel heap (`zeld-alloc`) and verify dynamic allocations.
    // SAFETY: `KERNEL_HEAP_BASE..+KERNEL_HEAP_SIZE` was mapped by `init_kernel_paging`.
    unsafe {
        heap::init(KERNEL_HEAP_BASE as usize, KERNEL_HEAP_SIZE as usize);
    }
    let boxed = Box::new(CapId(0x42));
    let mut vec = Vec::with_capacity(16);
    for i in 0..16u64 {
        vec.push(i * i);
    }
    let (heap_total, heap_free) = heap::stats();
    kprintln!(
        "[zeld-kernel] Heap ready: total={} KiB free={} KiB test_cap={} vec_sum={}",
        heap_total / 1024,
        heap_free / 1024,
        boxed.0,
        vec.iter().sum::<u64>()
    );
    drop(vec);
    drop(boxed);

    kprintln!("ZELD_OK");
    halt_forever()
}

#[inline]
fn current_rsp() -> u64 {
    let rsp: u64;
    // SAFETY: Reading current stack pointer is side-effect free.
    unsafe {
        core::arch::asm!("mov {}, rsp", out(reg) rsp, options(nomem, nostack, preserves_flags));
    }
    rsp
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    kprintln_unlocked!("[zeld-kernel] PANIC: {info}");
    halt_forever()
}
