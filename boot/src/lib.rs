//! Shared no_std rendering, font, and serial primitives for `zeld-boot`.

#![cfg_attr(not(test), no_std)]

pub mod font;
pub mod graphics;
#[cfg(all(target_arch = "x86_64", not(test)))]
pub mod serial;
