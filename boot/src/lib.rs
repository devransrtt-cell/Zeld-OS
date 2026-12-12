//! Shared no_std rendering, font, ELF, paging, and serial primitives for `zeld-boot`.

#![cfg_attr(not(test), no_std)]

pub mod elf;
pub mod font;
pub mod graphics;
pub mod paging;
#[cfg(all(target_arch = "x86_64", not(test)))]
pub mod serial;
