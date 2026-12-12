//! Zeld OS bare-metal microkernel library modules.

#![cfg_attr(not(test), no_std)]

pub mod arch;
pub mod mm;
pub mod serial;
pub mod sync;
