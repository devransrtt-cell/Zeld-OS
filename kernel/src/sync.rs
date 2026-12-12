//! Interrupt-safe spinlock primitive for SMP and IRQ handlers.

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

/// Spinlock that disables local CPU interrupts while held and restores the
/// previous `RFLAGS.IF` state when dropped.
pub struct IrqSpinLock<T> {
    locked: AtomicBool,
    data: UnsafeCell<T>,
}

// SAFETY: Access to `data` is mutually excluded by `locked`.
unsafe impl<T: Send> Send for IrqSpinLock<T> {}
// SAFETY: Access to `data` is mutually excluded by `locked`.
unsafe impl<T: Send> Sync for IrqSpinLock<T> {}

impl<T> IrqSpinLock<T> {
    /// Creates a new unlocked [`IrqSpinLock`].
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self {
            locked: AtomicBool::new(false),
            data: UnsafeCell::new(value),
        }
    }

    /// Acquires the lock with local interrupts disabled.
    pub fn lock(&self) -> IrqSpinLockGuard<'_, T> {
        let saved_flags = save_and_disable_irq();
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            while self.locked.load(Ordering::Relaxed) {
                core::hint::spin_loop();
            }
        }
        IrqSpinLockGuard {
            lock: self,
            saved_flags,
        }
    }
}

/// RAII guard for [`IrqSpinLock`].
pub struct IrqSpinLockGuard<'a, T> {
    lock: &'a IrqSpinLock<T>,
    saved_flags: u64,
}

impl<T> Deref for IrqSpinLockGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        // SAFETY: `self` holds exclusive ownership of `lock.data`.
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> DerefMut for IrqSpinLockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: `self` holds exclusive ownership of `lock.data`.
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for IrqSpinLockGuard<'_, T> {
    fn drop(&mut self) {
        self.lock.locked.store(false, Ordering::Release);
        restore_irq(self.saved_flags);
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn save_and_disable_irq() -> u64 {
    let rflags: u64;
    // SAFETY: Saves `RFLAGS` and clears IF to prevent interrupt deadlock on same CPU.
    unsafe {
        core::arch::asm!(
            "pushfq",
            "pop {flags}",
            "cli",
            flags = out(reg) rflags,
            options(nomem, preserves_flags)
        );
    }
    rflags
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
fn restore_irq(rflags: u64) {
    if (rflags & (1 << 9)) != 0 {
        // SAFETY: Restores IF only if it was enabled before `lock()`.
        unsafe {
            core::arch::asm!("sti", options(nomem, nostack, preserves_flags));
        }
    }
}

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
fn save_and_disable_irq() -> u64 {
    0
}

#[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
fn restore_irq(_rflags: u64) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spinlock_protects_inner_value() {
        let lock = IrqSpinLock::new(41u32);
        {
            let mut guard = lock.lock();
            *guard += 1;
        }
        assert_eq!(*lock.lock(), 42);
    }
}
