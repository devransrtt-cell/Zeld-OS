//! Stage 10 hardware compatibility discovery.
//!
//! Records detected PCI classes and known storage/network/USB/controller families.
//! This module is diagnostic-only: unsupported devices are reported and are never
//! assumed to have a working driver.

extern crate alloc;

use alloc::format;
use alloc::string::String;

use super::pci;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageKind {
    Unknown,
    AtaLegacy,
    Ahci,
    Nvme,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkKind {
    Unknown,
    Ne2k,
    E1000,
    Virtio,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbKind {
    None,
    Uhci,
    Ohci,
    Ehci,
    Xhci,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HardwareMatrix {
    pub pci_devices: usize,
    pub storage: StorageKind,
    pub network: NetworkKind,
    pub usb: UsbKind,
    pub display_devices: usize,
    pub virtio_devices: usize,
}

impl HardwareMatrix {
    #[must_use]
    pub fn serial_marker(&self) -> String {
        let storage = match self.storage {
            StorageKind::Unknown => "unknown",
            StorageKind::AtaLegacy => "ata",
            StorageKind::Ahci => "ahci",
            StorageKind::Nvme => "nvme",
        };
        let network = match self.network {
            NetworkKind::Unknown => "unknown",
            NetworkKind::Ne2k => "ne2k",
            NetworkKind::E1000 => "e1000",
            NetworkKind::Virtio => "virtio",
            NetworkKind::Other => "other",
        };
        let usb = match self.usb {
            UsbKind::None => "none",
            UsbKind::Uhci => "uhci",
            UsbKind::Ohci => "ohci",
            UsbKind::Ehci => "ehci",
            UsbKind::Xhci => "xhci",
        };
        format!(
            "ZELD_STAGE10_HW_OK pci={} storage={} network={} usb={} display={} virtio={}",
            self.pci_devices, storage, network, usb, self.display_devices, self.virtio_devices
        )
    }
}

pub fn scan_hardware_matrix() -> HardwareMatrix {
    let mut matrix = HardwareMatrix {
        pci_devices: 0,
        storage: StorageKind::Unknown,
        network: NetworkKind::Unknown,
        usb: UsbKind::None,
        display_devices: 0,
        virtio_devices: 0,
    };

    pci::for_each(|device| {
        matrix.pci_devices = matrix.pci_devices.saturating_add(1);
        if device.is_virtio() {
            matrix.virtio_devices = matrix.virtio_devices.saturating_add(1);
            if device.class == pci::CLASS_NETWORK {
                matrix.network = NetworkKind::Virtio;
            }
        }

        match device.class {
            pci::CLASS_MASS_STORAGE => {
                matrix.storage = match (device.subclass, device.prog_if) {
                    (6, 1) => StorageKind::Ahci,
                    (8, _) => StorageKind::Nvme,
                    _ => {
                        if matrix.storage == StorageKind::Unknown {
                            StorageKind::AtaLegacy
                        } else {
                            matrix.storage
                        }
                    }
                };
            }
            pci::CLASS_NETWORK => {
                matrix.network = match (device.vendor_id, device.device_id) {
                    (0x10EC, _) => NetworkKind::Other,
                    (0x8086, _) => NetworkKind::E1000,
                    (0x10ED, _) | (0x10B8, _) => NetworkKind::Ne2k,
                    _ => NetworkKind::Other,
                };
            }
            pci::CLASS_DISPLAY => {
                matrix.display_devices = matrix.display_devices.saturating_add(1);
            }
            pci::CLASS_SERIAL_BUS => {
                matrix.usb = match (device.subclass, device.prog_if) {
                    (3, 0) => UsbKind::Uhci,
                    (3, 0x10) => UsbKind::Ohci,
                    (3, 0x20) => UsbKind::Ehci,
                    (3, 0x30) => UsbKind::Xhci,
                    _ => matrix.usb,
                };
            }
            _ => {}
        }
    });

    matrix
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_matrix_marker_is_deterministic() {
        let matrix = HardwareMatrix {
            pci_devices: 6,
            storage: StorageKind::Ahci,
            network: NetworkKind::E1000,
            usb: UsbKind::Xhci,
            display_devices: 1,
            virtio_devices: 0,
        };
        assert_eq!(
            matrix.serial_marker(),
            "ZELD_STAGE10_HW_OK pci=6 storage=ahci network=e1000 usb=xhci display=1 virtio=0"
        );
    }
}
