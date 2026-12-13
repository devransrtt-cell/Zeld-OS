//! Stage 10 xHCI controller capability/reset probe.
//!
//! Reads host capability registers, resets the controller, and reports the
//! number of USB ports. USB HID enumeration/transfer rings are a separate step.

extern crate alloc;

use alloc::format;
use alloc::string::String;

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use super::pci;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XhciReport {
    pub controllers: usize,
    pub ports: u8,
    pub version: u16,
    pub reset_ok: usize,
}

impl XhciReport {
    #[must_use]
    pub fn serial_marker(&self) -> String {
        format!(
            "ZELD_STAGE10_XHCI_SCAN controllers={} ports={} version=0x{:x} reset_ok={}",
            self.controllers, self.ports, self.version, self.reset_ok
        )
    }
}

#[must_use]
pub const fn port_count(hcsparams1: u32) -> u8 {
    (hcsparams1 >> 24) as u8
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod native {
    use super::*;
    use crate::mm::paging;

    const BAR0: u8 = 0x10;
    const BAR1: u8 = 0x14;
    const COMMAND: u8 = 0x04;
    const USBCMD_RUN: u32 = 1;
    const USBCMD_HCRST: u32 = 1 << 1;

    unsafe fn read32(base: u64, off: u64) -> u32 {
        unsafe { core::ptr::read_volatile((base + off) as *const u32) }
    }

    unsafe fn read16(base: u64, off: u64) -> u16 {
        unsafe { core::ptr::read_volatile((base + off) as *const u16) }
    }

    unsafe fn read8(base: u64, off: u64) -> u8 {
        unsafe { core::ptr::read_volatile((base + off) as *const u8) }
    }

    unsafe fn write32(base: u64, off: u64, value: u32) {
        unsafe { core::ptr::write_volatile((base + off) as *mut u32, value) };
    }

    pub fn scan_xhci() -> XhciReport {
        let mut report = XhciReport {
            controllers: 0,
            ports: 0,
            version: 0,
            reset_ok: 0,
        };

        pci::for_each(|device| {
            if device.class != pci::CLASS_SERIAL_BUS
                || device.subclass != 3
                || device.prog_if != 0x30
            {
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
            let cap_len = unsafe { read8(base, 0) } as u64;
            let version = unsafe { read16(base, 2) };
            let hcsparams1 = unsafe { read32(base, 4) };
            report.version = version;
            report.ports = port_count(hcsparams1);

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

            let op = base + cap_len;
            unsafe {
                write32(op, 0, USBCMD_HCRST);
            }
            for _ in 0..100 {
                let cmd = unsafe { read32(op, 0) };
                if cmd & USBCMD_HCRST == 0 {
                    report.reset_ok += 1;
                    break;
                }
                crate::arch::apic::pit_delay_ms(10);
            }
            // The controller is intentionally left halted after reset. RUN is
            // set only once command/event rings and the device context exist.
            let _ = USBCMD_RUN;
        });

        report
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub use native::scan_xhci;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hcsparams_port_count_is_decoded() {
        assert_eq!(port_count(0x0400_0001), 4);
        assert_eq!(port_count(0x0C00_0008), 12);
    }

    #[test]
    fn marker_contains_capability_values() {
        let report = XhciReport {
            controllers: 1,
            ports: 4,
            version: 0x0110,
            reset_ok: 1,
        };
        assert_eq!(
            report.serial_marker(),
            "ZELD_STAGE10_XHCI_SCAN controllers=1 ports=4 version=0x110 reset_ok=1"
        );
    }
}
