//! Clean-room legacy PCI configuration-space enumeration (mechanism #1).
//!
//! The enumerator is intentionally allocation-light at scan time: callers pass a
//! callback, and the Stage 4 gate aggregates class counts without heap churn.

use crate::arch::io::{inl, outl};

const CONFIG_ADDRESS: u16 = 0xCF8;
const CONFIG_DATA: u16 = 0xCFC;

/// PCI class codes relevant to Stage 4 driver discovery.
pub const CLASS_MASS_STORAGE: u8 = 0x01;
pub const CLASS_NETWORK: u8 = 0x02;
pub const CLASS_DISPLAY: u8 = 0x03;
pub const CLASS_SERIAL_BUS: u8 = 0x0C;

/// One decoded PCI function header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PciDevice {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub vendor_id: u16,
    pub device_id: u16,
    pub class: u8,
    pub subclass: u8,
    pub prog_if: u8,
    pub header_type: u8,
}

impl PciDevice {
    /// Builds the 32-bit CONFIG_ADDRESS value for `offset` (aligned to 4 bytes).
    #[must_use]
    pub const fn config_address(&self, offset: u8) -> u32 {
        0x8000_0000
            | ((self.bus as u32) << 16)
            | ((self.device as u32) << 11)
            | ((self.function as u32) << 8)
            | ((offset as u32) & 0xFC)
    }

    /// Returns `true` for virtio devices (legacy or modern vendor ID).
    #[must_use]
    pub const fn is_virtio(&self) -> bool {
        self.vendor_id == 0x1AF4
    }
}

/// Writes a 32-bit dword to PCI configuration space.
///
/// # Safety
///
/// Performs port I/O through the legacy configuration mechanism.
pub unsafe fn config_write32(bus: u8, device: u8, function: u8, offset: u8, value: u32) {
    let address = 0x8000_0000
        | ((bus as u32) << 16)
        | ((device as u32) << 11)
        | ((function as u32) << 8)
        | ((offset as u32) & 0xFC);
    // SAFETY: Caller accepts legacy PCI configuration port side effects.
    unsafe {
        outl(CONFIG_ADDRESS, address);
        outl(CONFIG_DATA, value);
    }
}

/// Reads a 32-bit dword from PCI configuration space.
///
/// # Safety
///
/// Performs port I/O through the legacy configuration mechanism.
pub unsafe fn config_read32(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    let address = 0x8000_0000
        | ((bus as u32) << 16)
        | ((device as u32) << 11)
        | ((function as u32) << 8)
        | ((offset as u32) & 0xFC);
    // SAFETY: Caller accepts legacy PCI configuration port side effects.
    unsafe {
        outl(CONFIG_ADDRESS, address);
        inl(CONFIG_DATA)
    }
}

fn read_header(bus: u8, device: u8, function: u8) -> Option<PciDevice> {
    // SAFETY: PCI configuration mechanism #1 is present on all supported x86_64 PCs/VMs.
    let id = unsafe { config_read32(bus, device, function, 0x00) };
    let vendor_id = (id & 0xFFFF) as u16;
    if vendor_id == 0xFFFF {
        return None;
    }
    // SAFETY: Same configuration mechanism, class/header dword.
    let class = unsafe { config_read32(bus, device, function, 0x08) };
    // SAFETY: Same configuration mechanism, header-type dword.
    let header = unsafe { config_read32(bus, device, function, 0x0C) };
    Some(PciDevice {
        bus,
        device,
        function,
        vendor_id,
        device_id: (id >> 16) as u16,
        class: ((class >> 24) & 0xFF) as u8,
        subclass: ((class >> 16) & 0xFF) as u8,
        prog_if: ((class >> 8) & 0xFF) as u8,
        header_type: ((header >> 16) & 0xFF) as u8,
    })
}

/// Enumerates every PCI function and invokes `f` for each present device.
pub fn for_each<F: FnMut(PciDevice)>(mut f: F) {
    for bus in 0u16..=255 {
        for device in 0u8..32 {
            let function0 = read_header(bus as u8, device, 0);
            let Some(first) = function0 else {
                continue;
            };
            f(first);
            let multi_function = first.header_type & 0x80 != 0;
            if !multi_function {
                continue;
            }
            for function in 1u8..8 {
                if let Some(dev) = read_header(bus as u8, device, function) {
                    f(dev);
                }
            }
        }
    }
}

/// Aggregated PCI scan counters used by the Stage 4 boot gate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PciSummary {
    pub devices: usize,
    pub storage: usize,
    pub network: usize,
    pub display: usize,
    pub virtio: usize,
}

/// Scans the PCI bus tree and counts device classes.
#[must_use]
pub fn scan_summary() -> PciSummary {
    let mut summary = PciSummary::default();
    for_each(|dev| {
        summary.devices += 1;
        if dev.class == CLASS_MASS_STORAGE {
            summary.storage += 1;
        }
        if dev.class == CLASS_NETWORK {
            summary.network += 1;
        }
        if dev.class == CLASS_DISPLAY {
            summary.display += 1;
        }
        if dev.is_virtio() {
            summary.virtio += 1;
        }
    });
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_address_encodes_bus_device_function_and_offset() {
        let dev = PciDevice {
            bus: 0x03,
            device: 0x1F,
            function: 0x05,
            vendor_id: 0x8086,
            device_id: 0x1234,
            class: CLASS_MASS_STORAGE,
            subclass: 0x06,
            prog_if: 0x01,
            header_type: 0x00,
        };
        assert_eq!(dev.config_address(0x10), 0x8003_FD10);
        assert_eq!(dev.config_address(0x13), 0x8003_FD10);
        assert!(!dev.is_virtio());
    }
}
