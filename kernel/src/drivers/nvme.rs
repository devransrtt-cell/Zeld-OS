//! Stage 10 NVMe controller discovery and safe admin-queue bring-up.
//!
//! Configures ASQ/ACQ and enables the controller only when those queues exist.
//! Namespace I/O and IDENTIFY parsing are separate from this probe gate.

extern crate alloc;

use alloc::format;
use alloc::string::String;

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use super::pci;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NvmeReport {
    pub controllers: usize,
    pub ready: usize,
    pub version: u32,
}

impl NvmeReport {
    #[must_use]
    pub fn serial_marker(&self) -> String {
        format!(
            "ZELD_STAGE10_NVME_SCAN controllers={} ready={} version=0x{:x}",
            self.controllers, self.ready, self.version
        )
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod native {
    use super::*;
    use crate::mm::{frame, paging};

    const BAR0: u8 = 0x10;
    const BAR1: u8 = 0x14;
    const COMMAND: u8 = 0x04;
    const REG_CAP: u64 = 0x00;
    const REG_VS: u64 = 0x08;
    const REG_CC: u64 = 0x14;
    const REG_CSTS: u64 = 0x1C;
    const REG_AQA: u64 = 0x24;
    const REG_ASQ: u64 = 0x28;
    const REG_ACQ: u64 = 0x30;

    unsafe fn read32(base: u64, off: u64) -> u32 {
        unsafe { core::ptr::read_volatile((base + off) as *const u32) }
    }

    unsafe fn read64(base: u64, off: u64) -> u64 {
        unsafe { core::ptr::read_volatile((base + off) as *const u64) }
    }

    unsafe fn write32(base: u64, off: u64, value: u32) {
        unsafe { core::ptr::write_volatile((base + off) as *mut u32, value) };
    }

    unsafe fn write64(base: u64, off: u64, value: u64) {
        unsafe { core::ptr::write_volatile((base + off) as *mut u64, value) };
    }

    pub fn scan_nvme() -> NvmeReport {
        let mut report = NvmeReport {
            controllers: 0,
            ready: 0,
            version: 0,
        };

        pci::for_each(|device| {
            if device.class != pci::CLASS_MASS_STORAGE || device.subclass != 8 {
                return;
            }
            let low =
                unsafe { pci::config_read32(device.bus, device.device, device.function, BAR0) };
            let high =
                unsafe { pci::config_read32(device.bus, device.device, device.function, BAR1) };
            if low & 1 != 0 || low & 0xFFFF_FFF0 == 0 {
                return;
            }
            let phys = (u64::from(high) << 32) | u64::from(low & 0xFFFF_FFF0);
            let Some(base) = paging::map_mmio_page(phys) else {
                return;
            };
            report.controllers += 1;
            report.version = unsafe { read32(base, REG_VS) };
            let cap = unsafe { read64(base, REG_CAP) };
            let command =
                unsafe { pci::config_read32(device.bus, device.device, device.function, COMMAND) };
            unsafe {
                pci::config_write32(
                    device.bus,
                    device.device,
                    device.function,
                    COMMAND,
                    command | 0x06,
                );
            }

            let Some(asq) = frame::alloc_zeroed_frame() else {
                return;
            };
            let Some(acq) = frame::alloc_zeroed_frame() else {
                frame::free_frame(asq);
                return;
            };
            let entry_bytes = 4096u64 << ((cap >> 32) & 0xF);
            if entry_bytes < 4096 {
                frame::free_frame(asq);
                frame::free_frame(acq);
                return;
            }

            unsafe {
                write32(base, REG_AQA, 0x0001_0001);
                write64(base, REG_ASQ, asq);
                write64(base, REG_ACQ, acq);
                // EN=1, CSS=0, MPS=0, AMS=0, SHN=0, IOSQES=6, IOCQES=4.
                write32(base, REG_CC, 1 | (6 << 16) | (4 << 20));
            }

            for _ in 0..100 {
                let status = unsafe { read32(base, REG_CSTS) };
                if status & 1 != 0 {
                    report.ready += 1;
                    break;
                }
                if status & (1 << 1) != 0 {
                    break;
                }
                crate::arch::apic::pit_delay_ms(10);
            }
        });

        report
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub use native::scan_nvme;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_has_real_controller_counts() {
        let report = NvmeReport {
            controllers: 1,
            ready: 1,
            version: 0x0001_0400,
        };
        assert_eq!(
            report.serial_marker(),
            "ZELD_STAGE10_NVME_SCAN controllers=1 ready=1 version=0x10400"
        );
    }
}
