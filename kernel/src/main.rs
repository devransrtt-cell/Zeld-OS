//! Zeld OS bare-metal microkernel entry point.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::panic::PanicInfo;
use zeld_abi::BootInfo;
use zeld_ipc::CapId;
use zeld_kernel::acpi::madt::{HhdmReader, MadtInfo, parse_madt_from_rsdp};
use zeld_kernel::arch::apic::{self, APIC_SPURIOUS_VECTOR, APIC_TIMER_VECTOR};
use zeld_kernel::arch::cpu::{enable_interrupts, halt_forever, idle_loop};
use zeld_kernel::arch::gdt::CpuGdt;
use zeld_kernel::arch::idt::{self, TrapFrame};
use zeld_kernel::arch::percpu::{self, PerCpuData};
use zeld_kernel::arch::smp;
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

    // Parse ACPI MADT for Local APIC, I/O APIC, and SMP topology.
    let acpi_reader = HhdmReader {
        hhdm_offset: info.hhdm_offset,
    };
    let madt = match parse_madt_from_rsdp(&acpi_reader, info.rsdp_phys) {
        Ok(m) => {
            kprintln!(
                "[zeld-kernel] ACPI MADT: lapic=0x{:x} cpus={} ioapics={} isos={}",
                m.local_apic_addr,
                m.enabled_cpu_count(),
                m.io_apics.len(),
                m.overrides.len()
            );
            m
        }
        Err(err) => {
            kprintln!("[zeld-kernel] ACPI MADT fallback ({err:?}): single LAPIC at 0xFEE00000");
            MadtInfo {
                local_apic_addr: 0xFEE0_0000,
                pcat_compat: true,
                local_apics: Vec::new(),
                io_apics: Vec::new(),
                overrides: Vec::new(),
            }
        }
    };

    // Register APIC timer & spurious handlers before enabling APIC/interrupts.
    idt::register_trap_handler(APIC_TIMER_VECTOR, apic_timer_handler);
    idt::register_trap_handler(APIC_SPURIOUS_VECTOR, apic_spurious_handler);

    let (bsp_apic_id, ioapic_redirs) = apic::init_bsp(&madt);
    let bsp_percpu = PerCpuData::new_boxed(0, bsp_apic_id);
    bsp_percpu.kernel_stack_top = rsp_now;
    // SAFETY: `bsp_percpu` is `'static` and unique for BSP (`cpu_index = 0`).
    unsafe {
        percpu::install_on_current_cpu(bsp_percpu);
        percpu::register_cpu(bsp_percpu);
    }

    let online_cpus = smp::bring_up_aps(&madt, bsp_apic_id, info.hhdm_offset);
    kprintln!(
        "[zeld-kernel] APIC+SMP ready: bsp_apic={} ioapic_redirs={} online_cpus={}",
        bsp_apic_id,
        ioapic_redirs,
        online_cpus
    );

    apic::start_local_timer(APIC_TIMER_VECTOR);
    enable_interrupts();

    kprintln!("ZELD_OK");
    idle_loop()
}

fn apic_timer_handler(frame: &mut TrapFrame) -> u64 {
    if let Some(cpu) = percpu::current() {
        let _ = cpu.record_tick();
    }
    apic::send_eoi();
    core::ptr::from_mut(frame) as u64
}

fn apic_spurious_handler(frame: &mut TrapFrame) -> u64 {
    core::ptr::from_mut(frame) as u64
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
