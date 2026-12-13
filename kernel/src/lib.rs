//! Zeld OS bare-metal microkernel library modules.

#![cfg_attr(not(test), no_std)]

pub mod acpi;
pub mod arch;
pub mod drivers;
pub mod mm;
pub mod sched;
pub mod serial;
pub mod sync;
pub mod ui;

/// Re-exports core ABI capability handle type for kernel subsystems.
pub use zeld_ipc::CapId;
