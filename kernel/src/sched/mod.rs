//! Preemptive round-robin SMP scheduler and kernel threads.

pub mod queue;

extern crate alloc;

use crate::arch::percpu::{self, MAX_CPUS};
use crate::sync::IrqSpinLock;
use core::sync::atomic::{AtomicUsize, Ordering};
use queue::{CpuRunQueue, ThreadId};

/// Software trap vector used for voluntary `yield_now()` and thread exit switches.
pub const YIELD_VECTOR: u8 = 48;

static RUN_QUEUES: [IrqSpinLock<CpuRunQueue>; MAX_CPUS] =
    [const { IrqSpinLock::new(CpuRunQueue::empty()) }; MAX_CPUS];

static NEXT_SPAWN_CPU: AtomicUsize = AtomicUsize::new(0);

/// Initializes per-CPU run queues and idle thread slots for up to `MAX_CPUS` CPUs.
pub fn init_run_queues() {
    for (cpu_idx, rq_lock) in RUN_QUEUES.iter().enumerate() {
        let idle_id = ThreadId(0x8000_0000 + cpu_idx as u64);
        rq_lock.lock().init_idle(idle_id);
    }
}

/// Returns total ready-queue depth across all online CPUs.
#[must_use]
pub fn total_ready_threads() -> usize {
    let cpus = percpu::online_cpu_count().clamp(1, MAX_CPUS);
    (0..cpus).map(|c| RUN_QUEUES[c].lock().ready_len()).sum()
}

/// Selects the target CPU index for balanced thread placement across `online_cpus`.
#[must_use]
pub fn pick_target_cpu(online_cpus: usize) -> usize {
    let count = online_cpus.clamp(1, MAX_CPUS);
    NEXT_SPAWN_CPU.fetch_add(1, Ordering::Relaxed) % count
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod native {
    use super::*;
    use crate::arch::apic;
    use crate::arch::cpu::{read_cr3, write_cr3};
    use crate::arch::gdt::{
        KERNEL_CODE_SELECTOR, KERNEL_DATA_SELECTOR, USER_CODE_SELECTOR, USER_DATA_SELECTOR,
    };
    use crate::arch::idt::TrapFrame;
    use crate::mm::{frame, paging};
    use alloc::vec::Vec;
    use core::sync::atomic::AtomicU64;
    use queue::Thread;

    const THREAD_STACK_PAGES: usize = 8; // 32 KiB per kernel thread
    const USER_KSTACK_PAGES: usize = 4; // 16 KiB per-user kernel trap stack
    static NEXT_THREAD_ID: AtomicU64 = AtomicU64::new(1);

    /// Returns the PID of the thread currently running on this CPU (`0` if kernel/idle).
    #[must_use]
    pub fn current_pid() -> u64 {
        let cpu_idx = percpu::current_cpu_index().min(MAX_CPUS - 1);
        RUN_QUEUES[cpu_idx].lock().current_pid()
    }

    /// Spawns a Ring 3 user process thread pinned to `cpu_idx` with isolated `cr3_phys`.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_user_process(
        cpu_idx: usize,
        name: &'static str,
        pid: u64,
        cr3_phys: u64,
        user_rip: u64,
        user_rsp: u64,
        arg0: u64,
        arg1: u64,
        arg2: u64,
    ) -> Option<ThreadId> {
        if cpu_idx >= MAX_CPUS {
            return None;
        }
        let hhdm = frame::hhdm_offset();
        let stack_phys = frame::alloc_contiguous(USER_KSTACK_PAGES)?;
        let stack_bytes = (USER_KSTACK_PAGES * 4096) as u64;
        let kstack_top = hhdm + stack_phys + stack_bytes;

        // SAFETY: Newly allocated contiguous kernel trap stack frames mapped via HHDM.
        unsafe {
            ((hhdm + stack_phys) as *mut u8).write_bytes(0, stack_bytes as usize);
        }

        let frame_addr = kstack_top - (size_of::<TrapFrame>() as u64);
        let frame = TrapFrame {
            r15: 0,
            r14: 0,
            r13: 0,
            r12: 0,
            r11: 0,
            r10: 0,
            r9: 0,
            r8: 0,
            rbp: 0,
            rdi: arg0,
            rsi: arg1,
            rdx: arg2,
            rcx: 0,
            rbx: 0,
            rax: 0,
            vector: 0,
            error_code: 0,
            rip: user_rip,
            cs: u64::from(USER_CODE_SELECTOR),
            rflags: 0x202,
            rsp: user_rsp,
            ss: u64::from(USER_DATA_SELECTOR),
        };

        // SAFETY: `frame_addr` lies inside the freshly allocated kernel stack and is aligned.
        unsafe {
            (frame_addr as *mut TrapFrame).write(frame);
        }

        let id = ThreadId(NEXT_THREAD_ID.fetch_add(1, Ordering::Relaxed));
        let thread = Thread::new_user(
            id,
            pid,
            name,
            frame_addr,
            kstack_top,
            cr3_phys,
            stack_phys,
            USER_KSTACK_PAGES,
        );
        RUN_QUEUES[cpu_idx].lock().push_ready(thread);
        Some(id)
    }

    /// Terminates the currently running Ring 3 process from a trap handler, revoking its caps.
    pub fn exit_user_from_trap(frame: &mut TrapFrame) -> u64 {
        let cpu_idx = percpu::current_cpu_index().min(MAX_CPUS - 1);
        let pid = {
            let mut rq = RUN_QUEUES[cpu_idx].lock();
            let pid = rq.current_pid();
            rq.mark_current_exited();
            pid
        };
        if pid != 0 {
            crate::ipc::revoke_pid_caps(crate::ipc::Pid(pid));
        }
        schedule_from_trap(frame)
    }

    /// Spawns a new preemptible kernel thread distributed across online CPUs.
    pub fn spawn(name: &'static str, entry: fn(usize) -> !, arg: usize) -> Option<ThreadId> {
        let online = percpu::online_cpu_count().max(1);
        let target_cpu = pick_target_cpu(online);
        spawn_on_cpu(target_cpu, name, entry, arg)
    }

    /// Spawns a new preemptible kernel thread pinned to `cpu_idx`'s run queue.
    pub fn spawn_on_cpu(
        cpu_idx: usize,
        name: &'static str,
        entry: fn(usize) -> !,
        arg: usize,
    ) -> Option<ThreadId> {
        if cpu_idx >= MAX_CPUS {
            return None;
        }
        let hhdm = frame::hhdm_offset();
        let stack_phys = frame::alloc_contiguous(THREAD_STACK_PAGES)?;
        let stack_bytes = (THREAD_STACK_PAGES * 4096) as u64;
        let stack_top = hhdm + stack_phys + stack_bytes;

        // Zero stack and reserve 8 bytes for SysV return alignment (`RSP % 16 == 8`).
        // SAFETY: Newly allocated contiguous stack frames mapped via HHDM.
        unsafe {
            ((hhdm + stack_phys) as *mut u8).write_bytes(0, stack_bytes as usize);
        }

        let entry_rsp = stack_top - 8;
        let frame_addr = entry_rsp - (size_of::<TrapFrame>() as u64);
        let frame = TrapFrame {
            r15: 0,
            r14: 0,
            r13: 0,
            r12: 0,
            r11: 0,
            r10: 0,
            r9: 0,
            r8: 0,
            rbp: 0,
            rdi: entry as *const () as usize as u64,
            rsi: arg as u64,
            rdx: 0,
            rcx: 0,
            rbx: 0,
            rax: 0,
            vector: 0,
            error_code: 0,
            rip: kernel_thread_trampoline as *const () as usize as u64,
            cs: u64::from(KERNEL_CODE_SELECTOR),
            rflags: 0x202, // IF=1
            rsp: entry_rsp,
            ss: u64::from(KERNEL_DATA_SELECTOR),
        };

        // SAFETY: `frame_addr` lies inside the freshly allocated stack and is 8-byte aligned.
        unsafe {
            (frame_addr as *mut TrapFrame).write(frame);
        }

        let id = ThreadId(NEXT_THREAD_ID.fetch_add(1, Ordering::Relaxed));
        let thread = Thread::new_kernel(id, name, frame_addr, stack_phys, THREAD_STACK_PAGES);
        RUN_QUEUES[cpu_idx].lock().push_ready(thread);
        Some(id)
    }

    extern "sysv64" fn kernel_thread_trampoline(entry_raw: u64, arg: u64) -> ! {
        // SAFETY: `entry_raw` is a `fn(usize) -> !` function pointer placed by `spawn_on_cpu`.
        let entry: fn(usize) -> ! = unsafe { core::mem::transmute(entry_raw as usize) };
        entry(arg as usize)
    }

    /// Yields the current thread voluntarily via software interrupt [`YIELD_VECTOR`].
    #[inline]
    pub fn yield_now() {
        // SAFETY: `YIELD_VECTOR` (48) is registered in the global IDT.
        unsafe {
            core::arch::asm!("int 48", options(preserves_flags));
        }
    }

    /// Marks the current kernel thread as exited and yields until the scheduler switches away.
    pub fn exit_current_thread() -> ! {
        let cpu_idx = percpu::current_cpu_index().min(MAX_CPUS - 1);
        RUN_QUEUES[cpu_idx].lock().mark_current_exited();
        crate::arch::cpu::enable_interrupts();
        loop {
            yield_now();
            crate::arch::cpu::halt();
        }
    }

    /// Preemptive APIC timer interrupt handler (`APIC_TIMER_VECTOR`).
    pub fn on_timer_tick(frame: &mut TrapFrame) -> u64 {
        if let Some(cpu) = percpu::current() {
            let _ = cpu.record_tick();
        }
        apic::send_eoi();
        schedule_from_trap(frame)
    }

    /// Voluntary yield/exit software trap handler (`YIELD_VECTOR`).
    pub fn on_yield_trap(frame: &mut TrapFrame) -> u64 {
        schedule_from_trap(frame)
    }

    fn schedule_from_trap(frame: &mut TrapFrame) -> u64 {
        let cpu_idx = percpu::current_cpu_index().min(MAX_CPUS - 1);
        let curr_rsp = core::ptr::from_mut(frame) as u64;

        // Reap threads that exited on *earlier* switches (already off their stacks & CR3).
        let (retired, target) = {
            let mut rq = RUN_QUEUES[cpu_idx].lock();
            let retired = rq.take_retired();
            let Some(target) = rq.schedule_step_target(curr_rsp) else {
                drop(rq);
                free_retired_threads(retired);
                return curr_rsp;
            };
            if let Some(cpu) = percpu::current() {
                cpu.current_thread
                    .store(target.id.0 as usize, Ordering::Relaxed);
            }
            (retired, target)
        };

        percpu::set_current_tss_rsp0(target.kernel_stack_top);
        let desired_cr3 = if target.cr3_phys != 0 {
            target.cr3_phys
        } else {
            paging::kernel_pml4_phys()
        };
        if desired_cr3 != 0 && read_cr3() != desired_cr3 {
            // SAFETY: `desired_cr3` shares the kernel higher-half and maps the active trap frame.
            unsafe {
                write_cr3(desired_cr3);
            }
        }

        free_retired_threads(retired);
        target.rsp
    }

    fn free_retired_threads(threads: Vec<Thread>) {
        for t in threads {
            if t.stack_phys != 0 {
                for page in 0..t.stack_pages {
                    let _ = frame::free_frame(t.stack_phys + (page as u64) * 4096);
                }
            }
            if t.is_user && t.cr3_phys != 0 {
                paging::destroy_user_address_space(t.cr3_phys);
            }
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub use native::*;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pick_target_cpu_distributes_round_robin() {
        let a = pick_target_cpu(4);
        let b = pick_target_cpu(4);
        let c = pick_target_cpu(4);
        let d = pick_target_cpu(4);
        assert_eq!((a + 1) % 4, b);
        assert_eq!((b + 1) % 4, c);
        assert_eq!((c + 1) % 4, d);
    }
}
