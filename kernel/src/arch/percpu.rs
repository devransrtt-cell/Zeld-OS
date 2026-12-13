//! Per-CPU metadata stored via `IA32_GS_BASE` on each online x86_64 processor.

extern crate alloc;

use alloc::boxed::Box;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

/// Maximum number of logical CPUs tracked by Zeld OS.
pub const MAX_CPUS: usize = 64;

/// Per-CPU state block pointed to by `IA32_GS_BASE`.
#[repr(C)]
pub struct PerCpuData {
    /// Self-referential virtual pointer (`gs:[0]` fast lookup).
    pub self_ptr: u64,
    /// Dense logical CPU index (`0` = BSP, `1..N-1` = APs).
    pub cpu_index: usize,
    /// Hardware Local APIC ID of this CPU.
    pub apic_id: u32,
    /// Top of this CPU's dedicated kernel stack.
    pub kernel_stack_top: u64,
    /// Virtual address of this CPU's `TSS.rsp[0]` slot for fast ring-3->ring-0 updates.
    pub tss_rsp0_ptr: AtomicU64,
    /// Whether this CPU has completed initialization and is online.
    pub online: AtomicBool,
    /// Total timer ticks observed on this CPU.
    pub ticks: AtomicU64,
    /// Currently running thread ID on this CPU (`usize::MAX` if idle/none).
    pub current_thread: AtomicUsize,
}

impl PerCpuData {
    /// Allocates and initializes a boxed [`PerCpuData`] with `self_ptr` wired up.
    #[must_use]
    pub fn new_boxed(cpu_index: usize, apic_id: u32) -> &'static mut Self {
        let boxed = Box::new(Self {
            self_ptr: 0,
            cpu_index,
            apic_id,
            kernel_stack_top: 0,
            tss_rsp0_ptr: AtomicU64::new(0),
            online: AtomicBool::new(false),
            ticks: AtomicU64::new(0),
            current_thread: AtomicUsize::new(usize::MAX),
        });
        let ptr = Box::into_raw(boxed);
        // SAFETY: `ptr` is freshly allocated and exclusively owned.
        unsafe {
            (*ptr).self_ptr = ptr as u64;
            &mut *ptr
        }
    }

    /// Increments and returns this CPU's timer tick counter.
    pub fn record_tick(&self) -> u64 {
        self.ticks.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Registers the virtual pointer to this CPU's `TSS.rsp[0]` field.
    pub fn set_tss_rsp0_ptr(&self, ptr: u64) {
        self.tss_rsp0_ptr.store(ptr, Ordering::Release);
    }
}

/// Updates `TSS.RSP0` on the calling CPU for ring-3 to ring-0 transitions.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub fn set_current_tss_rsp0(rsp0: u64) {
    if rsp0 == 0 {
        return;
    }
    if let Some(cpu) = current() {
        let ptr = cpu.tss_rsp0_ptr.load(Ordering::Acquire);
        if ptr != 0 {
            // SAFETY: `ptr` points to this CPU's `'static` `TaskStateSegment::rsp[0]` (`packed(4)`).
            unsafe {
                core::ptr::write_unaligned(ptr as *mut u64, rsp0);
            }
        }
    }
}

static CPU_PTRS: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(0) }; MAX_CPUS];
static ONLINE_CPU_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Registers `percpu` in the global CPU table and marks it online.
///
/// # Safety
///
/// `percpu` must be unique for `percpu.cpu_index` and remain valid for `'static`.
pub unsafe fn register_cpu(percpu: &'static PerCpuData) {
    assert!(percpu.cpu_index < MAX_CPUS, "cpu_index exceeds MAX_CPUS");
    percpu.online.store(true, Ordering::Release);
    CPU_PTRS[percpu.cpu_index].store(core::ptr::from_ref(percpu) as u64, Ordering::Release);
    ONLINE_CPU_COUNT.fetch_add(1, Ordering::AcqRel);
}

/// Installs `percpu` into `IA32_GS_BASE` on the calling CPU.
///
/// # Safety
///
/// Must execute in ring 0 on the CPU owning `percpu` after GDT reload.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub unsafe fn install_on_current_cpu(percpu: &'static PerCpuData) {
    let addr = core::ptr::from_ref(percpu) as u64;
    // SAFETY: `addr` points to a `'static` `PerCpuData` whose first field is `self_ptr`.
    unsafe {
        crate::arch::cpu::wrmsr(crate::arch::cpu::MSR_IA32_GS_BASE, addr);
        crate::arch::cpu::wrmsr(crate::arch::cpu::MSR_IA32_KERNEL_GS_BASE, addr);
    }
}

/// Returns the current CPU's [`PerCpuData`] reference via `gs:[0]`.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
#[must_use]
pub fn current() -> Option<&'static PerCpuData> {
    let ptr: u64;
    // SAFETY: `MSR_IA32_GS_BASE` is 0 until `install_on_current_cpu`, or points to `PerCpuData`.
    // Reading `rdmsr` avoids faulting if called very early before GS_BASE is set.
    let gs_base = unsafe { crate::arch::cpu::rdmsr(crate::arch::cpu::MSR_IA32_GS_BASE) };
    if gs_base == 0 {
        return None;
    }
    // SAFETY: `gs:[0]` holds `PerCpuData::self_ptr`.
    unsafe {
        core::arch::asm!("mov {}, gs:[0]", out(reg) ptr, options(nostack, readonly, preserves_flags));
    }
    if ptr == 0 {
        None
    } else {
        // SAFETY: `ptr` was registered via `PerCpuData::new_boxed` with `'static` lifetime.
        Some(unsafe { &*(ptr as *const PerCpuData) })
    }
}

/// Returns the current logical CPU index (`0` fallback if per-CPU data is not yet installed).
#[must_use]
pub fn current_cpu_index() -> usize {
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    if let Some(cpu) = current() {
        return cpu.cpu_index;
    }
    0
}

/// Looks up a registered CPU's [`PerCpuData`] by dense logical index.
#[must_use]
pub fn get_cpu(cpu_index: usize) -> Option<&'static PerCpuData> {
    if cpu_index >= MAX_CPUS {
        return None;
    }
    let ptr = CPU_PTRS[cpu_index].load(Ordering::Acquire);
    if ptr == 0 {
        None
    } else {
        // SAFETY: Non-zero entries were stored by `register_cpu` with `'static` lifetime.
        Some(unsafe { &*(ptr as *const PerCpuData) })
    }
}

/// Returns the number of online logical CPUs.
#[must_use]
pub fn online_cpu_count() -> usize {
    ONLINE_CPU_COUNT.load(Ordering::Acquire)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percpu_self_ptr_is_at_offset_zero_and_records_ticks() {
        let cpu = PerCpuData::new_boxed(0, 7);
        let addr = core::ptr::from_ref(cpu) as u64;
        assert_eq!(cpu.self_ptr, addr);
        assert_eq!(cpu.apic_id, 7);
        assert_eq!(cpu.record_tick(), 1);
        assert_eq!(cpu.record_tick(), 2);
    }
}
