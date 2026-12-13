//! Pure round-robin per-CPU run-queue state machine (unit-testable on host).

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::vec::Vec;

/// Unique identifier for a kernel thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ThreadId(pub u64);

/// Lifecycle state of a scheduled thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadState {
    Ready,
    Running,
    Blocked,
    Exited,
}

/// Control block for a scheduled kernel thread or Ring 3 user process.
#[derive(Debug)]
pub struct Thread {
    pub id: ThreadId,
    pub pid: u64,
    pub name: &'static str,
    pub state: ThreadState,
    pub is_idle: bool,
    pub is_user: bool,
    pub saved_rsp: u64,
    pub kernel_stack_top: u64,
    pub cr3_phys: u64,
    pub stack_phys: u64,
    pub stack_pages: usize,
    pub ticks_run: u64,
}

impl Thread {
    /// Creates the per-CPU idle thread representing the CPU's boot/idle context.
    #[must_use]
    pub const fn new_idle(id: ThreadId) -> Self {
        Self {
            id,
            pid: 0,
            name: "idle",
            state: ThreadState::Running,
            is_idle: true,
            is_user: false,
            saved_rsp: 0,
            kernel_stack_top: 0,
            cr3_phys: 0,
            stack_phys: 0,
            stack_pages: 0,
            ticks_run: 0,
        }
    }

    /// Creates a newly spawned runnable kernel thread with an initialized stack frame.
    #[must_use]
    pub const fn new_kernel(
        id: ThreadId,
        name: &'static str,
        saved_rsp: u64,
        stack_phys: u64,
        stack_pages: usize,
    ) -> Self {
        Self {
            id,
            pid: 0,
            name,
            state: ThreadState::Ready,
            is_idle: false,
            is_user: false,
            saved_rsp,
            kernel_stack_top: 0,
            cr3_phys: 0,
            stack_phys,
            stack_pages,
            ticks_run: 0,
        }
    }

    /// Creates a newly spawned Ring 3 user process thread with isolated `cr3_phys`.
    #[must_use]
    #[allow(clippy::too_many_arguments)]
    pub const fn new_user(
        id: ThreadId,
        pid: u64,
        name: &'static str,
        saved_rsp: u64,
        kernel_stack_top: u64,
        cr3_phys: u64,
        stack_phys: u64,
        stack_pages: usize,
    ) -> Self {
        Self {
            id,
            pid,
            name,
            state: ThreadState::Ready,
            is_idle: false,
            is_user: true,
            saved_rsp,
            kernel_stack_top,
            cr3_phys,
            stack_phys,
            stack_pages,
            ticks_run: 0,
        }
    }
}

/// Execution target metadata returned on context switches (`id`, `rsp`, `cr3_phys`, `kernel_stack_top`, `pid`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwitchTarget {
    pub id: ThreadId,
    pub rsp: u64,
    pub cr3_phys: u64,
    pub kernel_stack_top: u64,
    pub pid: u64,
}

/// Per-CPU FIFO round-robin run queue with dedicated idle fallback, blocking, and deferred retirement.
pub struct CpuRunQueue {
    current: Option<Thread>,
    idle: Option<Thread>,
    ready: VecDeque<Thread>,
    blocked: Vec<Thread>,
    retired: Vec<Thread>,
}

impl CpuRunQueue {
    /// Creates an empty uninitialized run queue.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            current: None,
            idle: None,
            ready: VecDeque::new(),
            blocked: Vec::new(),
            retired: Vec::new(),
        }
    }

    /// Initializes this CPU's run queue with its idle thread as `current`.
    pub fn init_idle(&mut self, idle_id: ThreadId) {
        if self.current.is_none() && self.idle.is_none() {
            self.current = Some(Thread::new_idle(idle_id));
        }
    }

    /// Enqueues a runnable thread onto the tail of this CPU's ready queue.
    pub fn push_ready(&mut self, mut thread: Thread) {
        thread.state = ThreadState::Ready;
        self.ready.push_back(thread);
    }

    /// Marks the currently running non-idle thread as [`ThreadState::Blocked`].
    pub fn mark_current_blocked(&mut self) {
        if let Some(curr) = self.current.as_mut()
            && !curr.is_idle
        {
            curr.state = ThreadState::Blocked;
        }
    }

    /// Wakes a blocked thread by `id`, moving it back to the ready queue.
    pub fn wake_thread(&mut self, id: ThreadId) -> bool {
        if let Some(pos) = self.blocked.iter().position(|t| t.id == id) {
            let mut t = self.blocked.swap_remove(pos);
            t.state = ThreadState::Ready;
            self.ready.push_back(t);
            return true;
        }
        false
    }

    /// Marks the currently running non-idle thread as [`ThreadState::Exited`].
    pub fn mark_current_exited(&mut self) {
        if let Some(curr) = self.current.as_mut()
            && !curr.is_idle
        {
            curr.state = ThreadState::Exited;
        }
    }

    /// Returns the ID of the currently running thread, if initialized.
    #[must_use]
    pub fn current_id(&self) -> Option<ThreadId> {
        self.current.as_ref().map(|t| t.id)
    }

    /// Returns the PID of the currently running thread (`0` if kernel/idle).
    #[must_use]
    pub fn current_pid(&self) -> u64 {
        self.current.as_ref().map_or(0, |t| t.pid)
    }

    /// Returns the number of ready threads waiting in this CPU's queue.
    #[must_use]
    pub fn ready_len(&self) -> usize {
        self.ready.len()
    }

    /// Returns the number of blocked threads owned by this CPU's queue.
    #[must_use]
    pub fn blocked_len(&self) -> usize {
        self.blocked.len()
    }

    /// Pops retired (exited) threads that are no longer running on any CPU stack.
    pub fn take_retired(&mut self) -> Vec<Thread> {
        core::mem::take(&mut self.retired)
    }

    /// Performs one round-robin preemption step returning full [`SwitchTarget`] metadata.
    pub fn schedule_step_target(&mut self, current_rsp: u64) -> Option<SwitchTarget> {
        let mut curr = self.current.take()?;
        curr.saved_rsp = current_rsp;

        let next = match curr.state {
            ThreadState::Exited => {
                let replacement = self
                    .ready
                    .pop_front()
                    .or_else(|| self.idle.take())
                    .expect("CPU run queue missing idle fallback");
                self.retired.push(curr);
                replacement
            }
            ThreadState::Blocked => {
                let replacement = self
                    .ready
                    .pop_front()
                    .or_else(|| self.idle.take())
                    .expect("CPU run queue missing idle fallback");
                self.blocked.push(curr);
                replacement
            }
            ThreadState::Running | ThreadState::Ready => {
                if let Some(next_ready) = self.ready.pop_front() {
                    if curr.is_idle {
                        curr.state = ThreadState::Ready;
                        self.idle = Some(curr);
                    } else {
                        curr.state = ThreadState::Ready;
                        self.ready.push_back(curr);
                    }
                    next_ready
                } else {
                    curr.state = ThreadState::Running;
                    curr.ticks_run = curr.ticks_run.saturating_add(1);
                    let target = SwitchTarget {
                        id: curr.id,
                        rsp: current_rsp,
                        cr3_phys: curr.cr3_phys,
                        kernel_stack_top: curr.kernel_stack_top,
                        pid: curr.pid,
                    };
                    self.current = Some(curr);
                    return Some(target);
                }
            }
        };

        let mut next = next;
        next.state = ThreadState::Running;
        next.ticks_run = next.ticks_run.saturating_add(1);
        let target = SwitchTarget {
            id: next.id,
            rsp: next.saved_rsp,
            cr3_phys: next.cr3_phys,
            kernel_stack_top: next.kernel_stack_top,
            pid: next.pid,
        };
        self.current = Some(next);
        Some(target)
    }

    /// Performs one round-robin preemption step using the interrupted `current_rsp`,
    /// returning `(next_thread_id, next_rsp_to_restore)`.
    ///
    /// Returns `None` if this CPU's run queue has not been initialized yet.
    pub fn schedule_step(&mut self, current_rsp: u64) -> Option<(ThreadId, u64)> {
        self.schedule_step_target(current_rsp)
            .map(|t| (t.id, t.rsp))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_robin_rotates_blocks_wakes_and_falls_back_to_idle() {
        let mut rq = CpuRunQueue::empty();
        rq.init_idle(ThreadId(0));

        // With empty ready queue, stays on idle.
        assert_eq!(rq.schedule_step(0x1000), Some((ThreadId(0), 0x1000)));
        assert_eq!(rq.ready_len(), 0);

        // Push 3 threads: 1, 2, 3.
        rq.push_ready(Thread::new_kernel(ThreadId(1), "t1", 0x2000, 0x20_0000, 8));
        rq.push_ready(Thread::new_kernel(ThreadId(2), "t2", 0x3000, 0x30_0000, 8));
        rq.push_ready(Thread::new_kernel(ThreadId(3), "t3", 0x4000, 0x40_0000, 8));

        // Idle yields to t1, then rotates t1 -> t2 -> t3 -> t1.
        assert_eq!(rq.schedule_step(0x1010), Some((ThreadId(1), 0x2000)));
        assert_eq!(rq.schedule_step(0x2080), Some((ThreadId(2), 0x3000)));
        assert_eq!(rq.schedule_step(0x3080), Some((ThreadId(3), 0x4000)));
        assert_eq!(rq.schedule_step(0x4080), Some((ThreadId(1), 0x2080)));

        // Block t1: prioritizes ready t2 (not idle) and keeps t1 in blocked list.
        rq.mark_current_blocked();
        assert_eq!(rq.schedule_step(0x2088), Some((ThreadId(2), 0x3080)));
        assert_eq!(rq.blocked_len(), 1);
        assert!(rq.wake_thread(ThreadId(1)));
        assert_eq!(rq.blocked_len(), 0);

        // Rotate t2 -> t3 -> woken t1 -> t2.
        assert_eq!(rq.schedule_step(0x3088), Some((ThreadId(3), 0x4080)));
        assert_eq!(rq.schedule_step(0x4088), Some((ThreadId(1), 0x2088)));
        assert_eq!(rq.schedule_step(0x2090), Some((ThreadId(2), 0x3088)));

        // Exit all 3 threads -> retired properly and CPU returns to idle.
        rq.mark_current_exited();
        assert_eq!(rq.schedule_step(0x3090), Some((ThreadId(3), 0x4088)));
        rq.mark_current_exited();
        assert_eq!(rq.schedule_step(0x4090), Some((ThreadId(1), 0x2090)));
        rq.mark_current_exited();
        assert_eq!(rq.schedule_step(0x2098), Some((ThreadId(0), 0x1010)));
        assert_eq!(rq.take_retired().len(), 3);
    }
}
