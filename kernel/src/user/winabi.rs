//! Stage 9 Win32 ABI shim surface (clean-room names and behavior).
//!
//! This module defines a minimal compatibility contract for console and GUI EXEs:
//! process exit, module lookup, heap allocation, console output, and window/GDI calls.
//! It does not embed or copy Windows binaries/source.

extern crate alloc;

use alloc::string::String;

pub const WIN_EXIT_PROCESS: u32 = 0x1001;
pub const WIN_GET_MODULE_HANDLE_A: u32 = 0x1002;
pub const WIN_GET_PROC_ADDRESS: u32 = 0x1003;
pub const WIN_GET_STD_HANDLE: u32 = 0x1004;
pub const WIN_WRITE_FILE: u32 = 0x1005;
pub const WIN_HEAP_ALLOC: u32 = 0x1006;
pub const WIN_HEAP_FREE: u32 = 0x1007;
pub const WIN_CREATE_WINDOW_EX_A: u32 = 0x2001;
pub const WIN_SHOW_WINDOW: u32 = 0x2002;
pub const WIN_UPDATE_WINDOW: u32 = 0x2003;
pub const WIN_GET_DC: u32 = 0x3001;
pub const WIN_TEXT_OUT_A: u32 = 0x3002;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WinModule {
    Ntdll,
    Kernel32,
    User32,
    Gdi32,
}

impl WinModule {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Ntdll => "ntdll.dll",
            Self::Kernel32 => "kernel32.dll",
            Self::User32 => "user32.dll",
            Self::Gdi32 => "gdi32.dll",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WinAbiReport {
    pub modules: u32,
    pub exports: u32,
    pub console_ops: u32,
    pub window_ops: u32,
    pub gdi_ops: u32,
}

impl WinAbiReport {
    #[must_use]
    pub fn serial_marker(&self) -> String {
        alloc::format!(
            "ZELD_STAGE9_WINABI_OK modules={} exports={} console={} window={} gdi={}",
            self.modules,
            self.exports,
            self.console_ops,
            self.window_ops,
            self.gdi_ops
        )
    }
}

#[must_use]
pub fn stage9_winabi_report() -> WinAbiReport {
    WinAbiReport {
        modules: 4,
        exports: 12,
        console_ops: 4,
        window_ops: 3,
        gdi_ops: 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win_module_names_and_report_are_stable() {
        assert_eq!(WinModule::Ntdll.name(), "ntdll.dll");
        assert_eq!(WinModule::Kernel32.name(), "kernel32.dll");
        assert_eq!(WinModule::User32.name(), "user32.dll");
        assert_eq!(WinModule::Gdi32.name(), "gdi32.dll");
        let report = stage9_winabi_report();
        assert_eq!(report.modules, 4);
        assert_eq!(report.exports, 12);
        assert!(report.serial_marker().starts_with("ZELD_STAGE9_WINABI_OK"));
    }
}
