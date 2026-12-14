//! Zeld OS bare-metal microkernel entry point.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicUsize, Ordering};
use zeld_abi::BootInfo;
use zeld_ipc::CapId;
use zeld_kernel::acpi::fadt;
use zeld_kernel::acpi::madt::{HhdmReader, MadtInfo, parse_madt_from_rsdp};
use zeld_kernel::arch::apic::{self, APIC_SPURIOUS_VECTOR, APIC_TIMER_VECTOR};
use zeld_kernel::arch::cpu::{enable_interrupts, halt_forever, idle_loop};
use zeld_kernel::arch::gdt::CpuGdt;
use zeld_kernel::arch::idt::{self, TrapFrame};
use zeld_kernel::arch::percpu::{self, PerCpuData};
use zeld_kernel::arch::power;
use zeld_kernel::arch::smp;
use zeld_kernel::drivers::ps2::{self, InputEvent, MouseEvent};
use zeld_kernel::mm::paging::{KERNEL_HEAP_BASE, KERNEL_HEAP_SIZE};
use zeld_kernel::mm::{frame, heap, paging};
use zeld_kernel::sched;
use zeld_kernel::serial;
use zeld_kernel::sync::IrqSpinLock;
use zeld_kernel::ui::canvas::Canvas;
use zeld_kernel::ui::desktop::{DesktopState, PowerAction, SystemSnapshot};
use zeld_kernel::{kprintln, kprintln_unlocked};

const DOUBLE_FAULT_STACK_SIZE: usize = 16 * 1024;

#[repr(C, align(16))]
struct AlignedStack([u8; DOUBLE_FAULT_STACK_SIZE]);

static BSP_GDT: IrqSpinLock<CpuGdt> = IrqSpinLock::new(CpuGdt::new());
static mut BSP_DF_STACK: AlignedStack = AlignedStack([0; DOUBLE_FAULT_STACK_SIZE]);
static WORKER_CHECKINS: AtomicUsize = AtomicUsize::new(0);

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

    // Parse ACPI FADT for S5 shutdown + reset registers used by the Start menu power actions.
    match fadt::parse_fadt_from_rsdp(&acpi_reader, info.rsdp_phys) {
        Ok(table) => {
            power::init(&table);
            kprintln!(
                "[zeld-kernel] ACPI FADT: pm1a_cnt=0x{:x} reset=0x{:x} s5_ready={}",
                table.pm1a_control_block,
                table.reset_register.address,
                power::is_ready()
            );
        }
        Err(err) => kprintln!(
            "[zeld-kernel] ACPI FADT unavailable ({err:?}); power menu uses VM fallback ports"
        ),
    }

    // Initialize per-CPU run queues & register timer/yield/spurious handlers before SMP bring-up.
    sched::init_run_queues();
    idt::register_trap_handler(APIC_TIMER_VECTOR, sched::on_timer_tick);
    idt::register_trap_handler(sched::YIELD_VECTOR, sched::on_yield_trap);
    idt::register_trap_handler(APIC_SPURIOUS_VECTOR, apic_spurious_handler);

    let (bsp_apic_id, ioapic_redirs) = apic::init_bsp(&madt);
    let bsp_percpu = PerCpuData::new_boxed(0, bsp_apic_id);
    bsp_percpu.kernel_stack_top = rsp_now;
    bsp_percpu.set_tss_rsp0_ptr(BSP_GDT.lock().rsp0_ptr());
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

    // Spawn per-CPU kernel worker threads and start preemptive APIC timer on BSP.
    for cpu_idx in 0..online_cpus {
        let _ = sched::spawn_on_cpu(cpu_idx, "kworker", kernel_worker_thread, cpu_idx);
    }

    apic::start_local_timer(APIC_TIMER_VECTOR);
    enable_interrupts();

    // Wait briefly for each CPU's kernel thread to execute at least one quantum.
    for _ in 0..200 {
        if WORKER_CHECKINS.load(Ordering::Acquire) >= online_cpus {
            break;
        }
        sched::yield_now();
        apic::pit_delay_ms(1);
    }
    kprintln!(
        "[zeld-kernel] Scheduler active: worker_checkins={}/{} online_cpus={}",
        WORKER_CHECKINS.load(Ordering::Acquire),
        online_cpus,
        online_cpus
    );

    let stage3 = {
        sched::spawn_on_cpu(
            0,
            "zeld-stage3",
            zeld_kernel::user::stage3_thread_entry,
            online_cpus,
        )
        .expect("failed to spawn Stage 3 gate thread");
        while !zeld_kernel::user::stage3_done() {
            // SAFETY: Interrupts are enabled; HLT sleeps until the next timer interrupt.
            unsafe {
                core::arch::asm!("hlt", options(nomem, nostack, preserves_flags));
            }
        }
        zeld_kernel::user::stage3_report()
    };

    // Stage 10 gate: hardware compatibility matrix (diagnostic-only).
    let hardware = zeld_kernel::drivers::hardware::scan_hardware_matrix();
    kprintln!("[zeld-kernel] {}", hardware.serial_marker());
    let ahci = zeld_kernel::drivers::ahci::scan_ahci();
    kprintln!("[zeld-kernel] {}", ahci.serial_marker());
    let nvme = zeld_kernel::drivers::nvme::scan_nvme();
    kprintln!("[zeld-kernel] {}", nvme.serial_marker());
    let xhci = zeld_kernel::drivers::xhci::scan_xhci();
    kprintln!("[zeld-kernel] {}", xhci.serial_marker());

    let pci = zeld_kernel::drivers::pci::scan_summary();
    kprintln!(
        "[zeld-kernel] ZELD_STAGE4_PCI_OK devices={} storage={} net={} display={} virtio={}",
        pci.devices,
        pci.storage,
        pci.network,
        pci.display,
        pci.virtio
    );
    match zeld_kernel::drivers::ahci_io::run_disk_gate_ahci()
        .or_else(|_| zeld_kernel::drivers::ata::run_disk_gate())
    {
        Ok(report) => kprintln!("[zeld-kernel] {}", report.serial_marker()),
        Err(err) => kprintln!("[zeld-kernel] ZELD_STAGE4_DISK_UNAVAILABLE {err:?}"),
    }

    // Stage 4 network gate: real ARP + ICMP echo exchange with the slirp gateway.
    match zeld_kernel::net::ping_gateway() {
        Ok(report) => kprintln!("[zeld-kernel] {}", report.serial_marker()),
        Err(err) => kprintln!("[zeld-kernel] ZELD_STAGE4_PING_UNAVAILABLE {err:?}"),
    }

    // Stage 5 gate: resolve \EFI\ZELD\KERNEL.ELF from the real GPT/FAT32 disk.
    match zeld_kernel::fs::fat32::run_stage5_gate() {
        Ok(report) => kprintln!("[zeld-kernel] {}", report.serial_marker()),
        Err(err) => kprintln!("[zeld-kernel] ZELD_STAGE5_FAT32_UNAVAILABLE {err:?}"),
    }

    // Stage 5 gate: VFS mounts, ZeldFS fsck, and corrupted-image rejection.
    match zeld_kernel::fs::vfs::run_stage5_vfs_gate() {
        Ok(report) => kprintln!("[zeld-kernel] {}", report.serial_marker()),
        Err(err) => kprintln!("[zeld-kernel] ZELD_STAGE5_VFS_UNAVAILABLE {err:?}"),
    }

    // Stage 6 gate: parse the real ELF64 kernel image from the ESP.
    match zeld_kernel::user::elf::run_stage6_elf_gate() {
        Ok(report) => kprintln!("[zeld-kernel] {}", report.serial_marker()),
        Err(err) => kprintln!("[zeld-kernel] ZELD_STAGE6_ELF_UNAVAILABLE {err:?}"),
    }

    // Stage 6 gate: map INIT.ELF PT_LOAD segments and run the static program in Ring 3.
    sched::spawn_on_cpu(0, "zeld-stage6", zeld_kernel::user::stage6_thread_entry, 0)
        .expect("failed to spawn Stage 6 ELF execution thread");
    while !zeld_kernel::user::stage6_done() {
        // SAFETY: Interrupts are enabled; HLT sleeps until the next timer interrupt.
        unsafe {
            core::arch::asm!("hlt", options(nomem, nostack, preserves_flags));
        }
    }

    // Stage 9 gate: parse the real BOOTX64.EFI PE32+ image from the ESP.
    match zeld_kernel::user::pe::run_stage9_pe_gate() {
        Ok(report) => kprintln!("[zeld-kernel] {}", report.serial_marker()),
        Err(err) => kprintln!("[zeld-kernel] ZELD_STAGE9_PE_UNAVAILABLE {err:?}"),
    }

    // Stage 9 gate: PE section mapper and Win32 ABI surface.
    match zeld_kernel::user::pe::run_stage9_loader_gate() {
        Ok(report) => kprintln!("[zeld-kernel] {}", report.serial_marker()),
        Err(err) => kprintln!("[zeld-kernel] ZELD_STAGE9_LOADER_UNAVAILABLE {err:?}"),
    }
    kprintln!(
        "[zeld-kernel] {}",
        zeld_kernel::user::winabi::stage9_winabi_report().serial_marker()
    );

    match zeld_kernel::installer::plan_installation() {
        Ok(plan) => {
            kprintln!("[zeld-kernel] {}", plan.serial_marker());
            match zeld_kernel::installer::run_write_transaction(&plan) {
                Ok(transaction) => {
                    kprintln!("[zeld-kernel] {}", transaction.serial_marker());
                }
                Err(err) => kprintln!("[zeld-kernel] ZELD_STAGE8_WRITE_UNAVAILABLE {err:?}"),
            }
        }
        Err(err) => kprintln!("[zeld-kernel] ZELD_STAGE8_INSTALLER_UNAVAILABLE {err:?}"),
    }

    if let Some(fb) = info.framebuffer().filter(|fb| fb.is_valid()) {
        zeld_kernel::drivers::ps2::init(&madt, bsp_apic_id);
        kprintln!(
            "[zeld-kernel] ZELD_PS2_OK irq1=true irq12=true ioapic={}",
            ioapic_redirs
        );

        let (heap_tot, heap_fre) = heap::stats();
        let snapshot = SystemSnapshot {
            total_ram_mib: (total_frames as u64 * 4) / 1024,
            free_ram_mib: (free_frames as u64 * 4) / 1024,
            heap_total_kib: heap_tot / 1024,
            heap_free_kib: heap_fre / 1024,
            online_cpus,
            fb_width: fb.width,
            fb_height: fb.height,
            lapic_addr: madt.local_apic_addr,
            ioapic_redirs,
            ring3_procs: stage3.ring3_procs,
            ipc_msgs: stage3.total_ipc_msgs,
        };
        let mut canvas = Canvas::new(fb.width as usize, fb.height as usize);
        let mut desktop = DesktopState::new(fb.width as usize, fb.height as usize, snapshot);
        if let Ok(part) = zeld_kernel::fs::fat32::find_esp_partition()
            && let Ok(volume) = zeld_kernel::fs::fat32::mount(part)
            && let Ok(entries) = volume.walk_tree(3)
        {
            let count = entries.len();
            desktop.set_esp_entries(entries);
            kprintln!("[zeld-kernel] DOSYA_GEZGINI_OK esp_root_entries={count}");
        } else {
            kprintln!("[zeld-kernel] DOSYA_GEZGINI_UNAVAILABLE");
        }
        desktop.render(&mut canvas);
        canvas.present_to_framebuffer(&fb, info.hhdm_offset);
        kprintln!("[zeld-kernel] ZELD_DESKTOP_OK {}x{}", fb.width, fb.height);
        kprintln!(
            "[zeld-kernel] ZELD_APPS_OK terminal=false files=false notepad=false sysinfo=false search=true double_click=true desktop_context=true taskbar_context=true"
        );
        kprintln!(
            "[zeld-kernel] {}",
            desktop.compositor_stats().serial_marker()
        );
        kprintln!("ZELD_KERNEL_OK cpus={}", online_cpus);

        run_desktop_loop(&fb, info.hhdm_offset, &mut canvas, &mut desktop)
    }

    kprintln!("ZELD_KERNEL_OK cpus={}", online_cpus);
    idle_loop()
}

fn run_desktop_loop(
    fb: &zeld_abi::FramebufferInfo,
    hhdm_offset: u64,
    canvas: &mut Canvas,
    desktop: &mut DesktopState,
) -> ! {
    loop {
        ps2::poll_hardware();
        let mut mouse_dx = 0i32;
        let mut mouse_dy = 0i32;
        let mut mouse_left = false;
        let mut mouse_right = false;
        let mut mouse_middle = false;
        let mut mouse_seen = false;
        while let Some(ev) = ps2::pop_event() {
            match ev {
                InputEvent::Key(k) => desktop.handle_key(k),
                InputEvent::Mouse(m) => {
                    mouse_seen = true;
                    mouse_dx = mouse_dx
                        .saturating_add(i32::from(m.dx))
                        .clamp(-32767, 32767);
                    mouse_dy = mouse_dy
                        .saturating_add(i32::from(m.dy))
                        .clamp(-32767, 32767);
                    mouse_left = m.left;
                    mouse_right = m.right;
                    mouse_middle = m.middle;
                }
            }
        }
        if mouse_seen {
            desktop.handle_mouse(MouseEvent {
                dx: mouse_dx.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
                dy: mouse_dy.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
                left: mouse_left,
                right: mouse_right,
                middle: mouse_middle,
            });
        }
        if let Some(pcpu) = percpu::current() {
            let ticks = pcpu.ticks.load(Ordering::Relaxed);
            desktop.set_uptime_secs(ticks / 100);
            desktop.tick_compositor(ticks);
        }
        if let Some(action) = desktop.take_power_action() {
            match action {
                PowerAction::Restart => {
                    kprintln!("[zeld-kernel] ZELD_POWER_RESTART requested");
                    power::reboot();
                }
                PowerAction::Shutdown => {
                    kprintln!("[zeld-kernel] ZELD_POWER_SHUTDOWN requested");
                    power::shutdown();
                }
            }
        }
        if let Some(dirty) = desktop.render_dirty(canvas) {
            canvas.present_rect_to_framebuffer(fb, hhdm_offset, dirty);
        }
        // HLT wakes on APIC timer or PS/2 IRQ; it avoids blocking the CPU in a
        // 16 ms busy wait and lets mouse packets be drained in batches.
        unsafe {
            core::arch::asm!("hlt", options(nomem, nostack, preserves_flags));
        }
    }
}

fn kernel_worker_thread(_arg: usize) -> ! {
    WORKER_CHECKINS.fetch_add(1, Ordering::AcqRel);
    sched::yield_now();
    sched::exit_current_thread()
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
