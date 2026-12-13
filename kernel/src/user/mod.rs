//! Ring 3 user-space syscall dispatcher, ELF/image mapper, `init`, and 100-process gate.

pub mod elf;
pub mod loader;
pub mod pe;
pub mod winabi;

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use crate::arch::idt::TrapFrame;
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use crate::ipc::{self, CapRights, Pid};
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use crate::mm::{frame, paging};
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use crate::sched;
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use core::sync::atomic::{AtomicU64, Ordering};
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use zeld_ipc::{
    CapId, IPC_PAYLOAD_MAX, IpcMessage, SYS_EXIT, SYS_GETPID, SYS_IPC_RECV, SYS_IPC_SEND, SYS_LOG,
    SYS_YIELD, SYSCALL_INT_VECTOR,
};

/// Canonical user-space low-half limit (`0x0000_8000_0000_0000`).
pub const USER_ADDR_LIMIT: u64 = 0x0000_8000_0000_0000;
/// Base virtual address where embedded Ring 3 process code is mapped.
pub const USER_CODE_VADDR: u64 = 0x0000_0000_0040_0000;
/// Base virtual address of the 4 KiB Ring 3 user stack page.
pub const USER_STACK_VADDR: u64 = 0x0000_0000_0080_0000;

/// Summary of the Stage 3 Ring 3 + capability IPC verification gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stage3Report {
    pub ring3_procs: usize,
    pub ipc_msgs: u64,
    pub endpoints: usize,
    pub total_ipc_msgs: u64,
}

/// Validates that `[ptr, ptr + len)` lies entirely within canonical non-null user memory.
#[must_use]
pub const fn is_valid_user_range(ptr: u64, len: usize) -> bool {
    if ptr < 0x1000 {
        return false;
    }
    let Some(end) = ptr.checked_add(len as u64) else {
        return false;
    };
    end <= USER_ADDR_LIMIT
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod native {
    use super::*;
    use crate::arch::{apic, idt};
    use crate::mm::paging::PageFlags;
    use crate::sync::IrqSpinLock;
    use core::sync::atomic::AtomicBool;

    const STAGE3_WORKER_COUNT: usize = 100;
    const OPCODE_WORKER_PING: u32 = 0x100;
    const OPCODE_INIT_DONE: u32 = 0xD04E;

    static NEXT_PID: AtomicU64 = AtomicU64::new(2);
    static COMPLETED_WORKERS: AtomicU64 = AtomicU64::new(0);
    static STAGE3_DONE: AtomicBool = AtomicBool::new(false);
    static STAGE6_DONE: AtomicBool = AtomicBool::new(false);
    static STAGE6_REPORT: IrqSpinLock<Option<loader::Stage6ExecReport>> = IrqSpinLock::new(None);
    static STAGE3_REPORT: IrqSpinLock<Stage3Report> = IrqSpinLock::new(Stage3Report {
        ring3_procs: 0,
        ipc_msgs: 0,
        endpoints: 0,
        total_ipc_msgs: 0,
    });

    /// Kernel-thread entry that runs the Stage 3 gate and publishes its result.
    pub fn stage3_thread_entry(online_cpus: usize) -> ! {
        let report = run_stage3_ring3_gate(online_cpus);
        *STAGE3_REPORT.lock() = report;
        STAGE3_DONE.store(true, Ordering::Release);
        sched::exit_current_thread()
    }

    /// Returns `true` once the Stage 3 kernel-thread gate has finished.
    #[must_use]
    pub fn stage3_done() -> bool {
        STAGE3_DONE.load(Ordering::Acquire)
    }

    /// Returns the published Stage 3 gate report.
    #[must_use]
    pub fn stage3_report() -> Stage3Report {
        *STAGE3_REPORT.lock()
    }

    /// Kernel-thread entry that loads `INIT.ELF` and runs it in Ring 3.
    pub fn stage6_thread_entry(_cpu: usize) -> ! {
        match loader::run_stage6_exec_gate() {
            Ok(report) => {
                crate::kprintln!("[zeld-kernel] {}", report.serial_marker());
                *STAGE6_REPORT.lock() = Some(report);
            }
            Err(err) => {
                crate::kprintln!("[zeld-kernel] ZELD_STAGE6_EXEC_UNAVAILABLE {err:?}");
            }
        }
        STAGE6_DONE.store(true, Ordering::Release);
        sched::exit_current_thread()
    }

    /// Returns `true` once the Stage 6 ELF execution gate has finished.
    #[must_use]
    pub fn stage6_done() -> bool {
        STAGE6_DONE.load(Ordering::Acquire)
    }

    /// Returns the published Stage 6 execution report, if it succeeded.
    #[must_use]
    pub fn stage6_report() -> Option<loader::Stage6ExecReport> {
        *STAGE6_REPORT.lock()
    }

    core::arch::global_asm!(
        ".section .rodata",
        ".balign 16",
        ".global zeld_user_init_start",
        ".global zeld_user_init_end",
        // Ring 3 init(rdi = init_recv_cap, rsi = done_send_cap, rdx = expected_count)
        "zeld_user_init_start:",
        "sub rsp, 128",
        "mov r12, rdi",
        "mov r13, rsi",
        "mov r14, rdx",
        "xor r15d, r15d",
        "1:", // init_recv_loop
        "cmp r15, r14",
        "jae 3f",
        "mov eax, {sys_recv}",
        "mov rdi, r12",
        "mov rsi, rsp",
        "int 0x80",
        "test rax, rax",
        "jnz 2f",
        "inc r15",
        "jmp 1b",
        "2:", // init_yield
        "mov eax, {sys_yield}",
        "int 0x80",
        "jmp 1b",
        "3:", // init_send_done
        "mov [rsp], r15",
        "4:",
        "mov eax, {sys_send}",
        "mov rdi, r13",
        "mov esi, {op_done}",
        "mov rdx, rsp",
        "mov ecx, 8",
        "int 0x80",
        "test rax, rax",
        "jz 5f",
        "mov eax, {sys_yield}",
        "int 0x80",
        "jmp 4b",
        "5:", // init_exit
        "mov eax, {sys_exit}",
        "xor edi, edi",
        "int 0x80",
        "jmp 5b",
        "zeld_user_init_end:",
        ".balign 16",
        ".global zeld_user_worker_start",
        ".global zeld_user_worker_end",
        // Ring 3 worker(rdi = send_cap, rsi = seq)
        "zeld_user_worker_start:",
        "sub rsp, 32",
        "mov r12, rdi",
        "mov eax, {sys_getpid}",
        "int 0x80",
        "mov [rsp], rax",
        "6:", // worker_send_loop
        "mov eax, {sys_send}",
        "mov rdi, r12",
        "mov esi, {op_ping}",
        "mov rdx, rsp",
        "mov ecx, 8",
        "int 0x80",
        "test rax, rax",
        "jz 7f",
        "mov eax, {sys_yield}",
        "int 0x80",
        "jmp 6b",
        "7:", // worker_exit
        "mov eax, {sys_exit}",
        "xor edi, edi",
        "int 0x80",
        "jmp 7b",
        "zeld_user_worker_end:",
        ".text",
        sys_exit = const SYS_EXIT,
        sys_yield = const SYS_YIELD,
        sys_send = const SYS_IPC_SEND,
        sys_recv = const SYS_IPC_RECV,
        sys_getpid = const SYS_GETPID,
        op_done = const OPCODE_INIT_DONE,
        op_ping = const OPCODE_WORKER_PING,
    );

    unsafe extern "C" {
        static zeld_user_init_start: u8;
        static zeld_user_init_end: u8;
        static zeld_user_worker_start: u8;
        static zeld_user_worker_end: u8;
    }

    /// Registers `int 0x80` syscall handler and runs the Stage 3 Ring 3 100-process gate.
    pub fn run_stage3_ring3_gate(online_cpus: usize) -> Stage3Report {
        idt::register_trap_handler(SYSCALL_INT_VECTOR, on_syscall_trap);
        COMPLETED_WORKERS.store(0, Ordering::Release);
        crate::kprintln!("[stage3] syscall int 0x80 handler registered");

        // Endpoint 1: owned by Ring 3 `init` (PID 1).
        let init_pid = Pid(1);
        let init_cap = ipc::create_endpoint(init_pid, CapRights::ALL);

        // Endpoint 2: kernel completion signal endpoint; `init` gets SEND-only cap.
        let kernel_pid = Pid(0);
        let done_recv_cap = ipc::create_endpoint(kernel_pid, CapRights::ALL);
        let done_send_cap = ipc::grant_cap(kernel_pid, done_recv_cap, init_pid, CapRights::SEND)
            .expect("failed to grant done_send_cap to init");
        crate::kprintln!(
            "[stage3] endpoints ready init_cap={} done_recv={} done_send={}",
            init_cap.0,
            done_recv_cap.0,
            done_send_cap.0
        );

        // Spawn Ring 3 `init` process in its own isolated PML4.
        let init_code = unsafe {
            let start = (&raw const zeld_user_init_start) as usize;
            let end = (&raw const zeld_user_init_end) as usize;
            core::slice::from_raw_parts(start as *const u8, end - start)
        };
        let init_cr3 = build_user_process_image(init_code).expect("init user address space OOM");
        let user_rsp = USER_STACK_VADDR + 4096 - 8;
        sched::spawn_user_process(
            0,
            "init",
            init_pid.0,
            init_cr3,
            USER_CODE_VADDR,
            user_rsp,
            init_cap.0,
            done_send_cap.0,
            STAGE3_WORKER_COUNT as u64,
        )
        .expect("failed to spawn Ring 3 init");
        crate::kprintln!(
            "[stage3] init spawned cr3=0x{:x} rsp=0x{:x}",
            init_cr3,
            user_rsp
        );

        // Spawn 100 isolated Ring 3 worker processes, each with its own CR3 and SEND-only cap.
        let worker_code = unsafe {
            let start = (&raw const zeld_user_worker_start) as usize;
            let end = (&raw const zeld_user_worker_end) as usize;
            core::slice::from_raw_parts(start as *const u8, end - start)
        };

        let cpu_count = online_cpus.max(1);
        for idx in 0..STAGE3_WORKER_COUNT {
            let pid_val = NEXT_PID.fetch_add(1, Ordering::Relaxed);
            let pid = Pid(pid_val);
            let send_cap = ipc::grant_cap(init_pid, init_cap, pid, CapRights::SEND)
                .expect("failed to grant send cap to worker");
            let worker_cr3 =
                build_user_process_image(worker_code).expect("worker user address space OOM");
            let cpu_idx = idx % cpu_count;
            sched::spawn_user_process(
                cpu_idx,
                "uworker",
                pid.0,
                worker_cr3,
                USER_CODE_VADDR,
                user_rsp,
                send_cap.0,
                idx as u64,
                0,
            )
            .expect("failed to spawn Ring 3 worker");
        }
        crate::kprintln!("[stage3] {} ring3 workers spawned", STAGE3_WORKER_COUNT);

        // Wait for Ring 3 `init` to confirm all 100 IPC messages were received.
        let mut init_confirmed_msgs = 0u64;
        for _ in 0..10_000 {
            if let Ok(msg) = ipc::recv(kernel_pid, done_recv_cap)
                && msg.header.opcode == OPCODE_INIT_DONE
                && msg.payload().len() >= 8
            {
                let mut bytes = [0u8; 8];
                bytes.copy_from_slice(&msg.payload()[..8]);
                init_confirmed_msgs = u64::from_le_bytes(bytes);
                break;
            }
            sched::yield_now();
            apic::pit_delay_ms(1);
        }

        // Yield briefly so remaining exited workers are reaped and their user CR3s freed.
        for _ in 0..32 {
            if sched::total_ready_threads() == 0 {
                break;
            }
            sched::yield_now();
            apic::pit_delay_ms(1);
        }

        let (endpoints, _active_caps, total_ipc_msgs) = ipc::stats();
        let report = Stage3Report {
            ring3_procs: COMPLETED_WORKERS.load(Ordering::Acquire) as usize,
            ipc_msgs: init_confirmed_msgs,
            endpoints,
            total_ipc_msgs,
        };
        crate::kprintln!(
            "[zeld-kernel] ZELD_STAGE3_OK ring3_procs={} ipc_msgs={}",
            report.ring3_procs,
            report.ipc_msgs
        );
        report
    }

    fn build_user_process_image(code: &[u8]) -> Option<u64> {
        if code.len() > 4096 {
            return None;
        }
        let hhdm = frame::hhdm_offset();
        let cr3 = paging::create_user_address_space()?;
        let code_phys = frame::alloc_zeroed_frame()?;
        let stack_phys = frame::alloc_zeroed_frame()?;

        // SAFETY: `code_phys` is a freshly allocated 4 KiB frame mapped via HHDM.
        unsafe {
            core::ptr::copy_nonoverlapping(
                code.as_ptr(),
                (hhdm + code_phys) as *mut u8,
                code.len(),
            );
        }

        let code_flags = PageFlags::PRESENT.union(PageFlags::USER);
        let stack_flags = PageFlags::PRESENT
            .union(PageFlags::WRITABLE)
            .union(PageFlags::USER)
            .union(PageFlags::NO_EXECUTE);

        if paging::map_user_page(cr3, USER_CODE_VADDR, code_phys, code_flags).is_err()
            || paging::map_user_page(cr3, USER_STACK_VADDR, stack_phys, stack_flags).is_err()
        {
            paging::destroy_user_address_space(cr3);
            return None;
        }

        Some(cr3)
    }

    /// Dispatches `int 0x80` system calls invoked from Ring 3 user processes.
    pub fn on_syscall_trap(frame: &mut TrapFrame) -> u64 {
        let pid = sched::current_pid();
        match frame.rax {
            SYS_EXIT => {
                if pid >= 2 {
                    COMPLETED_WORKERS.fetch_add(1, Ordering::AcqRel);
                }
                if pid == loader::STAGE6_PID {
                    loader::record_exit(frame.rdi);
                }
                sched::exit_user_from_trap(frame)
            }
            SYS_YIELD => sched::on_yield_trap(frame),
            SYS_GETPID => {
                frame.rax = pid;
                core::ptr::from_mut(frame) as u64
            }
            SYS_IPC_SEND => {
                let cap = CapId(frame.rdi);
                let opcode = frame.rsi as u32;
                let ptr = frame.rdx;
                let len = (frame.rcx as usize).min(IPC_PAYLOAD_MAX);
                if len > 0 && !is_valid_user_range(ptr, len) {
                    frame.rax = u64::MAX;
                    return core::ptr::from_mut(frame) as u64;
                }
                // SAFETY: `ptr..ptr+len` is validated in low-half user space under active user CR3.
                let payload = if len == 0 {
                    &[][..]
                } else {
                    unsafe { core::slice::from_raw_parts(ptr as *const u8, len) }
                };
                frame.rax = match ipc::send(Pid(pid), cap, opcode, payload) {
                    Ok(()) => 0,
                    Err(_) => u64::MAX,
                };
                core::ptr::from_mut(frame) as u64
            }
            SYS_IPC_RECV => {
                let cap = CapId(frame.rdi);
                let out_ptr = frame.rsi;
                if !is_valid_user_range(out_ptr, size_of::<IpcMessage>()) {
                    frame.rax = u64::MAX;
                    return core::ptr::from_mut(frame) as u64;
                }
                frame.rax = match ipc::recv(Pid(pid), cap) {
                    Ok(msg) => {
                        // SAFETY: `out_ptr` is validated inside canonical user space.
                        unsafe {
                            core::ptr::write_unaligned(out_ptr as *mut IpcMessage, msg);
                        }
                        0
                    }
                    Err(_) => u64::MAX,
                };
                core::ptr::from_mut(frame) as u64
            }
            SYS_LOG => {
                let ptr = frame.rdi;
                let len = (frame.rsi as usize).min(128);
                if len > 0 && is_valid_user_range(ptr, len) {
                    // SAFETY: `ptr..ptr+len` validated in user space.
                    let slice = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
                    if let Ok(text) = core::str::from_utf8(slice) {
                        crate::kprintln!("[user pid={pid}] {text}");
                    }
                    frame.rax = len as u64;
                } else {
                    frame.rax = u64::MAX;
                }
                core::ptr::from_mut(frame) as u64
            }
            _ => {
                frame.rax = u64::MAX;
                core::ptr::from_mut(frame) as u64
            }
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub use native::{
    on_syscall_trap, run_stage3_ring3_gate, stage3_done, stage3_report, stage3_thread_entry,
    stage6_done, stage6_report, stage6_thread_entry,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_pointer_validation_rejects_null_kernel_and_overflow() {
        assert!(!is_valid_user_range(0, 8));
        assert!(!is_valid_user_range(0x500, 8));
        assert!(is_valid_user_range(USER_STACK_VADDR, 64));
        assert!(!is_valid_user_range(0xFFFF_8000_0000_0000, 8));
        assert!(!is_valid_user_range(USER_ADDR_LIMIT - 4, 8));
        assert!(!is_valid_user_range(u64::MAX - 2, 8));
    }
}
