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

/// Control block for a single kernel thread.
#[derive(Debug)]
pub struct Thread {
    pub id: ThreadId,
    pub name: &'static str,
    pub state: ThreadState,
    pub is_idle: bool,
    pub saved_rsp: u64,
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
            name: "idle",
            state: ThreadState::Running,
            is_idle: true,
            saved_rsp: 0,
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
            name,
            state: ThreadState::Ready,
            is_idle: false,
            saved_rsp,
            stack_phys,
            stack_pages,
            ticks_run: 0,
        }
    }
}

/// Per-CPU FIFO round-robin run queue with dedicated idle fallback and deferred retirement.
pub struct CpuRunQueue {
    current: Option<Thread>,
    idle: Option<Thread>,
    ready: VecDeque<Thread>,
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

    /// Returns the number of ready threads waiting in this CPU's queue.
    #[must_use]
    pub fn ready_len(&self) -> usize {
        self.ready.len()
    }

    /// Pops retired (exited) threads that are no longer running on any CPU stack.
    ///
    /// Note: The thread that *just* exited on this tick is excluded until the CPU
    /// switches away from its stack (`take_retired` drains previously retired threads).
    pub fn take_retired(&mut self) -> Vec<Thread> {
        core::mem::take(&mut self.retired)
    }

    /// Performs one round-robin preemption step using the interrupted `current_rsp`,
    /// returning `(next_thread_id, next_rsp_to_restore)`.
    ///
    /// Returns `None` if this CPU's run queue has not been initialized yet.
    pub fn schedule_step(&mut self, current_rsp: u64) -> Option<(ThreadId, u64)> {
        let mut curr = self.current.take()?;
        curr.saved_rsp = current_rsp;

        let next = match curr.state {
            ThreadState::Exited => {
                // Only switch off `curr`'s stack; keep `curr` in `retired` to be freed later.
                let replacement = self
                    .ready
                    .pop_front()
                    .or_else(|| self.idle.take())
                    .expect("CPU run queue missing idle fallback");
                self.retired.push(curr);
                replacement
            }
            ThreadState::Blocked => self
                .idle
                .take()
                .or_else(|| self.ready.pop_front())
                .unwrap_or(curr),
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
                    // Nothing else ready: keep running current thread without stack swap.
                    curr.state = ThreadState::Running;
                    curr.ticks_run = curr.ticks_run.saturating_add(1);
                    let id = curr.id;
                    self.current = Some(curr);
                    return Some((id, current_rsp));
                }
            }
        };

        let mut next = next;
        next.state = ThreadState::Running;
        next.ticks_run = next.ticks_run.saturating_add(1);
        let next_id = next.id;
        let next_rsp = next.saved_rsp;
        self.current = Some(next);
        Some((next_id, next_rsp))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_robin_rotates_threads_and_falls_back_to_idle() {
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

        // Mark t1 exited: switches to t2 and places t1 in retired (not re-queued).
        rq.mark_current_exited();
        assert_eq!(rq.schedule_step(0x2090), Some((ThreadId(2), 0x3080)));
        let retired = rq.take_retired();
        assert_eq!(retired.len(), 1);
        assert_eq!(retired[0].id, ThreadId(1));

        // Exit t2 and t3 -> CPU returns cleanly to idle with its last saved RSP (0x1010).
        rq.mark_current_exited();
        assert_eq!(rq.schedule_step(0x3090), Some((ThreadId(3), 0x4080)));
        rq.mark_current_exited();
        assert_eq!(rq.schedule_step(0x4090), Some((ThreadId(0), 0x1010)));
        assert_eq!(rq.take_retired().len(), 2);
    }
}
