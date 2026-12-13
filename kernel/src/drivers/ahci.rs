//! Stage 10 AHCI/SATA controller discovery and HBA bring-up.
//!
//! Enables the AHCI memory-mapped host bus adapter and probes implemented ports
//! for SATA/ATAPI/SEM B signatures. No disk data read is claimed here.

extern crate alloc;

use alloc::format;
use alloc::string::String;

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use super::pci;

pub const SIG_ATA: u32 = 0x0000_0101;
pub const SIG_ATAPI: u32 = 0xEB14_0101;
pub const SIG_SEMB: u32 = 0xC33C_0101;
pub const SIG_PM: u32 = 0x9669_0101;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AhciReport {
    pub controllers: usize,
    pub enabled: usize,
    pub ports: usize,
    pub first_signature: u32,
}

impl AhciReport {
    #[must_use]
    pub fn serial_marker(&self) -> String {
        format!(
            "ZELD_STAGE10_AHCI_SCAN controllers={} enabled={} ports={} first_sig=0x{:x}",
            self.controllers, self.enabled, self.ports, self.first_signature
        )
    }
}

#[must_use]
pub const fn device_name(signature: u32) -> &'static str {
    match signature {
        SIG_ATA => "sata",
        SIG_ATAPI => "atapi",
        SIG_SEMB => "semb",
        SIG_PM => "port-multiplier",
        0 => "empty",
        _ => "unknown",
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod native {
    use super::*;
    use crate::mm::paging;

    const GHC_AE: u32 = 1 << 31;
    const PCI_BAR5: u8 = 0x24;
    const PCI_BAR6: u8 = 0x28;
    const PCI_COMMAND: u8 = 0x04;

    unsafe fn read32(base: u64, offset: u64) -> u32 {
        // SAFETY: Caller mapped the AHCI BAR before reading.
        unsafe { core::ptr::read_volatile((base + offset) as *const u32) }
    }

    unsafe fn write32(base: u64, offset: u64, value: u32) {
        // SAFETY: Caller mapped the AHCI BAR before writing.
        unsafe { core::ptr::write_volatile((base + offset) as *mut u32, value) };
    }

    pub fn scan_ahci() -> AhciReport {
        let mut report = AhciReport {
            controllers: 0,
            enabled: 0,
            ports: 0,
            first_signature: 0,
        };

        pci::for_each(|device| {
            if device.class != pci::CLASS_MASS_STORAGE
                || device.subclass != 6
                || device.prog_if != 1
            {
                return;
            }

            let low =
                unsafe { pci::config_read32(device.bus, device.device, device.function, PCI_BAR5) };
            let high =
                unsafe { pci::config_read32(device.bus, device.device, device.function, PCI_BAR6) };
            if low & 1 != 0 || low & 0xFFFF_FFF0 == 0 {
                return;
            }
            let phys = ((u64::from(high)) << 32) | u64::from(low & 0xFFFF_FFF0);
            let Some(base) = paging::map_mmio_page(phys) else {
                return;
            };

            report.controllers += 1;
            let command = unsafe {
                pci::config_read32(device.bus, device.device, device.function, PCI_COMMAND)
            };
            unsafe {
                pci::config_write32(
                    device.bus,
                    device.device,
                    device.function,
                    PCI_COMMAND,
                    command | 0x06,
                );
                let ghc = read32(base, 0x04);
                write32(base, 0x04, ghc | GHC_AE);
                let cap = read32(base, 0x00);
                let port_impl = read32(base, 0x0C);
                let port_count = ((cap & 0x1F) + 1).min(32);
                report.enabled += 1;

                for index in 0..port_count {
                    if port_impl & (1 << index) == 0 {
                        continue;
                    }
                    let port_base = base + 0x100 + u64::from(index) * 0x80;
                    let signature = read32(port_base, 0x24);
                    if signature == 0 || signature == u32::MAX {
                        continue;
                    }
                    if report.first_signature == 0 {
                        report.first_signature = signature;
                    }
                    if matches!(signature, SIG_ATA | SIG_ATAPI | SIG_SEMB | SIG_PM) {
                        report.ports += 1;
                    }
                }
            }
        });

        report
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub use native::scan_ahci;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ahci_signatures_are_named() {
        assert_eq!(device_name(SIG_ATA), "sata");
        assert_eq!(device_name(SIG_ATAPI), "atapi");
        assert_eq!(device_name(0), "empty");
    }

    #[test]
    fn report_marker_includes_controller_counts() {
        let report = AhciReport {
            controllers: 1,
            enabled: 1,
            ports: 2,
            first_signature: SIG_ATA,
        };
        assert_eq!(
            report.serial_marker(),
            "ZELD_STAGE10_AHCI_SCAN controllers=1 enabled=1 ports=2 first_sig=0x101"
        );
    }
}
