//! Device drivers for Zeld OS.

pub mod ahci;
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub mod ahci_io;
pub mod ata;
pub mod hardware;
pub mod ne2k;
pub mod nvme;
pub mod pci;
pub mod ps2;
pub mod xhci;
