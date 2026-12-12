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
    use crate::arch::gdt::{KERNEL_CODE_SELECTOR, KERNEL_DATA_SELECTOR};
    use crate::arch::idt::TrapFrame;
    use crate::mm::frame;
    use alloc::vec::Vec;
    use core::sync::atomic::AtomicU64;
    use queue::Thread;

    const THREAD_STACK_PAGES: usize = 8; // 32 KiB per kernel thread
    static NEXT_THREAD_ID: AtomicU64 = AtomicU64::new(1);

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
            core::arch::asm!("int 48", options(nostack, preserves_flags));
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

        // Reap threads that exited on *earlier* switches (already off their stacks).
        let (retired, next_rsp) = {
            let mut rq = RUN_QUEUES[cpu_idx].lock();
            let retired = rq.take_retired();
            let Some((next_id, next_rsp)) = rq.schedule_step(curr_rsp) else {
                drop(rq);
                free_retired_threads(retired);
                return curr_rsp;
            };
            if let Some(cpu) = percpu::current() {
                cpu.current_thread
                    .store(next_id.0 as usize, Ordering::Relaxed);
            }
            (retired, next_rsp)
        };
        free_retired_threads(retired);
        next_rsp
    }

    fn free_retired_threads(threads: Vec<Thread>) {
        for t in threads {
            if t.stack_phys != 0 {
                for page in 0..t.stack_pages {
                    let _ = frame::free_frame(t.stack_phys + (page as u64) * 4096);
                }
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
