//! SMP Application Processor (AP) bring-up via INIT-SIPI-SIPI and 16->32->64-bit trampoline.

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod native {
    extern crate alloc;

    use crate::acpi::madt::MadtInfo;
    use crate::arch::apic;
    use crate::arch::gdt::CpuGdt;
    use crate::arch::idt;
    use crate::arch::percpu::{self, MAX_CPUS, PerCpuData};
    use crate::mm::{frame, paging};
    use alloc::boxed::Box;
    use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    const TRAMPOLINE_PHYS: u64 = 0x8000;
    const TRAMPOLINE_PAGE_NUM: u8 = (TRAMPOLINE_PHYS >> 12) as u8;
    const MAILBOX_CR3_ADDR: u64 = 0x8F00;
    const MAILBOX_ENTRY_ADDR: u64 = 0x8F08;
    const MAILBOX_STACK_ADDR: u64 = 0x8F10;
    const MAILBOX_CPU_IDX_ADDR: u64 = 0x8F18;

    const AP_STACK_PAGES: usize = 8; // 32 KiB per-AP kernel stack
    const AP_DF_STACK_PAGES: usize = 4; // 16 KiB per-AP IST1 double-fault stack

    static AP_ONLINE_ACK: AtomicU64 = AtomicU64::new(0);
    static AP_PERCPU_PTR: AtomicU64 = AtomicU64::new(0);
    static AP_GO_SIGNAL: AtomicBool = AtomicBool::new(false);

    core::arch::global_asm!(
        ".section .rodata",
        ".balign 16",
        ".global ap_trampoline_start",
        ".global ap_trampoline_end",
        "ap_trampoline_start:",
        ".code16",
        "cli",
        "cld",
        "xor ax, ax",
        "mov ds, ax",
        "mov es, ax",
        "mov ss, ax",
        "lgdt [0x8000 + ap_gdt_ptr_off]",
        "mov eax, cr0",
        "or eax, 1",
        "mov cr0, eax",
        // Far jump ptr16:32 into 32-bit protected mode (`0x08 : ap_pm32`).
        ".byte 0x66, 0xEA",
        ".long 0x8000 + ap_pm32_off",
        ".word 0x08",
        ".code32",
        "ap_pm32:",
        "mov ax, 0x10",
        "mov ds, ax",
        "mov es, ax",
        "mov ss, ax",
        "mov eax, cr4",
        "or eax, 0x20", // CR4.PAE
        "mov cr4, eax",
        "mov eax, 0x8F00",
        "mov eax, [eax]",
        "mov cr3, eax",
        "mov ecx, 0xC0000080", // IA32_EFER
        "rdmsr",
        "or eax, 0x900", // LME (bit 8) | NXE (bit 11)
        "wrmsr",
        "mov eax, cr0",
        "or eax, 0x80010001", // PG | WP | PE
        "mov cr0, eax",
        // Far jump ptr16:32 into 64-bit long mode (`0x18 : ap_lm64`).
        ".byte 0xEA",
        ".long 0x8000 + ap_lm64_off",
        ".word 0x18",
        ".code64",
        "ap_lm64:",
        "mov ax, 0x20",
        "mov ds, ax",
        "mov es, ax",
        "mov ss, ax",
        "xor ax, ax",
        "mov fs, ax",
        "mov gs, ax",
        "mov eax, 0x8F10",
        "mov rsp, [rax]",
        "mov eax, 0x8F18",
        "mov rdi, [rax]",
        "xor rbp, rbp",
        "push 0",
        "mov eax, 0x8F08",
        "mov rax, [rax]",
        "jmp rax",
        ".balign 8",
        "ap_gdt:",
        ".quad 0x0000000000000000",
        ".quad 0x00CF9A000000FFFF",
        ".quad 0x00CF92000000FFFF",
        ".quad 0x00AF9A000000FFFF",
        ".quad 0x00CF92000000FFFF",
        "ap_gdt_ptr:",
        ".word 5 * 8 - 1",
        ".long 0x8000 + ap_gdt_off",
        "ap_trampoline_end:",
        ".set ap_pm32_off, ap_pm32 - ap_trampoline_start",
        ".set ap_lm64_off, ap_lm64 - ap_trampoline_start",
        ".set ap_gdt_off, ap_gdt - ap_trampoline_start",
        ".set ap_gdt_ptr_off, ap_gdt_ptr - ap_trampoline_start",
        ".text",
    );

    unsafe extern "C" {
        static ap_trampoline_start: u8;
        static ap_trampoline_end: u8;
    }

    /// Starts all enabled Application Processors listed in `madt` via INIT-SIPI-SIPI.
    ///
    /// Returns the total number of online CPUs (BSP + APs).
    pub fn bring_up_aps(madt: &MadtInfo, bsp_apic_id: u32, hhdm_offset: u64) -> usize {
        let pml4_phys = paging::kernel_pml4_phys();
        if pml4_phys == 0 || pml4_phys >= 0x1_0000_0000 {
            crate::kprintln!(
                "[zeld-kernel] SMP: skipping AP bring-up (invalid/high CR3=0x{:x})",
                pml4_phys
            );
            return percpu::online_cpu_count();
        }

        let tramp_start = (&raw const ap_trampoline_start) as usize;
        let tramp_end = (&raw const ap_trampoline_end) as usize;
        let tramp_len = tramp_end.saturating_sub(tramp_start);
        assert!(
            tramp_len > 0 && tramp_len <= 0xF00,
            "AP trampoline must fit before mailbox at 0x8F00"
        );

        let tramp_flags = paging::PageFlags::PRESENT.union(paging::PageFlags::WRITABLE);
        paging::map_kernel_page(TRAMPOLINE_PHYS, TRAMPOLINE_PHYS, tramp_flags)
            .expect("failed to map AP trampoline page");

        let tramp_hhdm = (hhdm_offset + TRAMPOLINE_PHYS) as *mut u8;
        // SAFETY: `TRAMPOLINE_PHYS` is reserved below 1 MiB and mapped via HHDM.
        unsafe {
            tramp_hhdm.write_bytes(0, 4096);
            core::ptr::copy_nonoverlapping(tramp_start as *const u8, tramp_hhdm, tramp_len);
            write_mailbox(hhdm_offset, MAILBOX_CR3_ADDR, pml4_phys);
            write_mailbox(
                hhdm_offset,
                MAILBOX_ENTRY_ADDR,
                ap_rust_entry as *const () as usize as u64,
            );
        }

        let mut next_cpu_idx = 1usize;
        for lapic in &madt.local_apics {
            if !lapic.enabled || lapic.apic_id == bsp_apic_id {
                continue;
            }
            if next_cpu_idx >= MAX_CPUS {
                break;
            }

            let Some(stack_phys) = frame::alloc_contiguous(AP_STACK_PAGES) else {
                break;
            };
            let stack_top = hhdm_offset + stack_phys + (AP_STACK_PAGES as u64) * 4096;

            let cpu_idx = next_cpu_idx;
            let percpu = PerCpuData::new_boxed(cpu_idx, lapic.apic_id);
            percpu.kernel_stack_top = stack_top;
            let percpu_addr = core::ptr::from_ref(percpu) as u64;

            AP_ONLINE_ACK.store(0, Ordering::Release);
            AP_PERCPU_PTR.store(percpu_addr, Ordering::Release);
            // SAFETY: Mailbox addresses reside inside the zeroed `0x8000` trampoline page.
            unsafe {
                write_mailbox(hhdm_offset, MAILBOX_STACK_ADDR, stack_top);
                write_mailbox(hhdm_offset, MAILBOX_CPU_IDX_ADDR, cpu_idx as u64);
            }

            apic::send_init_ipi(lapic.apic_id);
            apic::pit_delay_ms(10);

            for attempt in 0..2 {
                apic::send_sipi(lapic.apic_id, TRAMPOLINE_PAGE_NUM);
                apic::pit_delay_us(200);
                let timeout_us = if attempt == 0 { 10_000 } else { 150_000 };
                if wait_ap_ack(cpu_idx as u64, timeout_us) {
                    break;
                }
                if attempt == 1 {
                    crate::kprintln!(
                        "[zeld-kernel] SMP: AP apic_id={} timed out after 150ms",
                        lapic.apic_id
                    );
                }
            }

            if AP_ONLINE_ACK.load(Ordering::Acquire) == cpu_idx as u64 {
                next_cpu_idx += 1;
            } else {
                // Intentionally retain `stack_phys`/`percpu` on timeout so a late-waking AP
                // cannot trigger a use-after-free on its boot stack or PerCpuData.
                let _ = percpu_addr;
            }
        }

        AP_GO_SIGNAL.store(true, Ordering::Release);
        let _ = paging::unmap_kernel_page(TRAMPOLINE_PHYS);
        percpu::online_cpu_count()
    }

    fn wait_ap_ack(expected_cpu: u64, max_us: u32) -> bool {
        let mut waited = 0u32;
        while waited < max_us {
            if AP_ONLINE_ACK.load(Ordering::Acquire) == expected_cpu {
                return true;
            }
            apic::pit_delay_us(100);
            waited += 100;
        }
        AP_ONLINE_ACK.load(Ordering::Acquire) == expected_cpu
    }

    unsafe fn write_mailbox(hhdm_offset: u64, phys_addr: u64, val: u64) {
        let ptr = (hhdm_offset + phys_addr) as *mut u64;
        // SAFETY: Caller guarantees `phys_addr` is inside the mapped `0x8000` page.
        unsafe {
            ptr.write_volatile(val);
        }
    }

    extern "sysv64" fn ap_rust_entry(cpu_index: u64) -> ! {
        let idx = cpu_index as usize;
        let hhdm = frame::hhdm_offset();

        let df_phys = frame::alloc_contiguous(AP_DF_STACK_PAGES).expect("AP DF stack OOM");
        let df_top = hhdm + df_phys + (AP_DF_STACK_PAGES as u64) * 4096;
        let gdt = Box::leak(Box::new(CpuGdt::new()));

        let rsp_now = {
            let r: u64;
            // SAFETY: Reading current stack pointer in ring 0.
            unsafe {
                core::arch::asm!("mov {}, rsp", out(reg) r, options(nomem, nostack, preserves_flags));
            }
            r
        };

        // SAFETY: `gdt` is leaked `'static` and `df_top` points to an allocated 16 KiB stack.
        unsafe {
            gdt.init_and_load(rsp_now, df_top);
        }
        idt::load_on_current_cpu();
        apic::init_local_apic_on_cpu();

        // Install `IA32_GS_BASE` and register CPU BEFORE signaling `AP_ONLINE_ACK`
        // so `bring_up_aps` returns with every AP's `PerCpuData` already live.
        let percpu_addr = AP_PERCPU_PTR.load(Ordering::Acquire);
        if percpu_addr != 0 {
            // SAFETY: `percpu_addr` points to a `'static` `PerCpuData` boxed by BSP for this AP.
            let percpu = unsafe { &*(percpu_addr as *const PerCpuData) };
            percpu.set_tss_rsp0_ptr(gdt.rsp0_ptr());
            // SAFETY: `percpu` is unique for `idx` and remains `'static`.
            unsafe {
                percpu::install_on_current_cpu(percpu);
                percpu::register_cpu(percpu);
            }
        }

        AP_ONLINE_ACK.store(idx as u64, Ordering::Release);

        while !AP_GO_SIGNAL.load(Ordering::Acquire) {
            core::hint::spin_loop();
        }

        apic::start_local_timer(apic::APIC_TIMER_VECTOR);
        crate::arch::cpu::enable_interrupts();

        crate::arch::cpu::idle_loop()
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub use native::bring_up_aps;
