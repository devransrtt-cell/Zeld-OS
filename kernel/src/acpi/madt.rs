//! Clean-room ACPI RSDP/RSDT/XSDT and MADT (`APIC`) parser.

extern crate alloc;

use alloc::vec::Vec;

const RSDP_SIGNATURE: &[u8; 8] = b"RSD PTR ";
const MADT_SIGNATURE: &[u8; 4] = b"APIC";

const RSDP_V1_LEN: usize = 20;
const SDT_HEADER_LEN: usize = 36;
const MADT_HEADER_LEN: usize = 44;

/// Parsed Local APIC descriptor from MADT Type 0 (or Type 9 x2APIC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalApicEntry {
    pub acpi_uid: u32,
    pub apic_id: u32,
    pub enabled: bool,
}

/// Parsed I/O APIC descriptor from MADT Type 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IoApicEntry {
    pub id: u8,
    pub address: u32,
    pub gsi_base: u32,
}

/// Parsed Interrupt Source Override descriptor from MADT Type 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InterruptOverride {
    pub bus: u8,
    pub source_irq: u8,
    pub gsi: u32,
    pub active_low: bool,
    pub level_triggered: bool,
}

/// Aggregated interrupt controller and SMP topology parsed from ACPI MADT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MadtInfo {
    pub local_apic_addr: u64,
    pub pcat_compat: bool,
    pub local_apics: Vec<LocalApicEntry>,
    pub io_apics: Vec<IoApicEntry>,
    pub overrides: Vec<InterruptOverride>,
}

impl MadtInfo {
    /// Resolves a legacy ISA IRQ (`0..=15`) to `(gsi, active_low, level_triggered)`
    /// honoring MADT Interrupt Source Overrides.
    #[must_use]
    pub fn resolve_isa_irq(&self, irq: u8) -> (u32, bool, bool) {
        for iso in &self.overrides {
            if iso.bus == 0 && iso.source_irq == irq {
                return (iso.gsi, iso.active_low, iso.level_triggered);
            }
        }
        (u32::from(irq), false, false)
    }

    /// Returns the number of enabled Local APIC entries.
    #[must_use]
    pub fn enabled_cpu_count(&self) -> usize {
        self.local_apics.iter().filter(|a| a.enabled).count()
    }
}

/// Errors returned while locating or parsing ACPI MADT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpiError {
    MissingRsdp,
    InvalidRsdpSignature,
    InvalidChecksum,
    MissingRootTable,
    TableNotFound,
    MalformedTable,
}

/// Abstract physical-memory reader allowing host unit tests with synthetic ACPI tables.
pub trait PhysMemReader {
    /// Reads `len` bytes starting at physical address `phys` into a newly owned slice/vec.
    fn read_bytes(&self, phys: u64, len: usize) -> Option<Vec<u8>>;
}

/// Physical memory reader backed by the kernel HHDM mapping.
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub struct HhdmReader {
    pub hhdm_offset: u64,
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
impl PhysMemReader for HhdmReader {
    fn read_bytes(&self, phys: u64, len: usize) -> Option<Vec<u8>> {
        if phys == 0 || len == 0 {
            return None;
        }
        let virt = self.hhdm_offset.checked_add(phys)?;
        let ptr = virt as *const u8;
        // SAFETY: ACPI tables reported by firmware are mapped via HHDM.
        let slice = unsafe { core::slice::from_raw_parts(ptr, len) };
        Some(slice.to_vec())
    }
}

/// Locates and parses the ACPI MADT starting from `rsdp_phys`.
pub fn parse_madt_from_rsdp<R: PhysMemReader>(
    reader: &R,
    rsdp_phys: u64,
) -> Result<MadtInfo, AcpiError> {
    let bytes = find_acpi_table(reader, rsdp_phys, MADT_SIGNATURE)?;
    parse_madt_table(&bytes)
}

/// Locates the ACPI root table and returns the validated bytes of `signature` (`e.g. b"FACP"`).
pub fn find_acpi_table<R: PhysMemReader>(
    reader: &R,
    rsdp_phys: u64,
    signature: &[u8; 4],
) -> Result<Vec<u8>, AcpiError> {
    if rsdp_phys == 0 {
        return Err(AcpiError::MissingRsdp);
    }
    let rsdp_v1 = reader
        .read_bytes(rsdp_phys, RSDP_V1_LEN)
        .ok_or(AcpiError::MissingRsdp)?;
    if &rsdp_v1[0..8] != RSDP_SIGNATURE {
        return Err(AcpiError::InvalidRsdpSignature);
    }
    if !checksum_valid(&rsdp_v1) {
        return Err(AcpiError::InvalidChecksum);
    }

    let revision = rsdp_v1[15];
    let (use_xsdt, root_phys) = if revision >= 2 {
        let rsdp_v2 = reader
            .read_bytes(rsdp_phys, 36)
            .ok_or(AcpiError::MalformedTable)?;
        let length = read_u32(&rsdp_v2, 20)? as usize;
        if !(36..=4096).contains(&length) {
            return Err(AcpiError::MalformedTable);
        }
        let full = reader
            .read_bytes(rsdp_phys, length)
            .ok_or(AcpiError::MalformedTable)?;
        if !checksum_valid(&full) {
            return Err(AcpiError::InvalidChecksum);
        }
        let xsdt = read_u64(&full, 24)?;
        if xsdt != 0 {
            (true, xsdt)
        } else {
            (false, u64::from(read_u32(&rsdp_v1, 16)?))
        }
    } else {
        (false, u64::from(read_u32(&rsdp_v1, 16)?))
    };

    if root_phys == 0 {
        return Err(AcpiError::MissingRootTable);
    }
    let root_bytes = read_validated_sdt(reader, root_phys)?;
    if root_bytes.len() < SDT_HEADER_LEN {
        return Err(AcpiError::MalformedTable);
    }

    let entry_size = if use_xsdt { 8 } else { 4 };
    let payload = &root_bytes[SDT_HEADER_LEN..];
    for chunk in payload.chunks_exact(entry_size) {
        let table_phys = if use_xsdt {
            u64::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
            ])
        } else {
            u64::from(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        };
        if table_phys == 0 {
            continue;
        }
        let hdr = reader
            .read_bytes(table_phys, SDT_HEADER_LEN)
            .ok_or(AcpiError::MalformedTable)?;
        if &hdr[0..4] == signature {
            return read_validated_sdt(reader, table_phys);
        }
    }

    Err(AcpiError::TableNotFound)
}

fn read_validated_sdt<R: PhysMemReader>(reader: &R, phys: u64) -> Result<Vec<u8>, AcpiError> {
    let hdr = reader
        .read_bytes(phys, SDT_HEADER_LEN)
        .ok_or(AcpiError::MalformedTable)?;
    let length = read_u32(&hdr, 4)? as usize;
    if !(SDT_HEADER_LEN..=1024 * 1024).contains(&length) {
        return Err(AcpiError::MalformedTable);
    }
    let table = reader
        .read_bytes(phys, length)
        .ok_or(AcpiError::MalformedTable)?;
    if !checksum_valid(&table) {
        return Err(AcpiError::InvalidChecksum);
    }
    Ok(table)
}

/// Parses raw validated MADT bytes (`"APIC"` table).
pub fn parse_madt_table(bytes: &[u8]) -> Result<MadtInfo, AcpiError> {
    if bytes.len() < MADT_HEADER_LEN || &bytes[0..4] != MADT_SIGNATURE {
        return Err(AcpiError::MalformedTable);
    }
    if !checksum_valid(bytes) {
        return Err(AcpiError::InvalidChecksum);
    }

    let mut local_apic_addr = u64::from(read_u32(bytes, 36)?);
    let flags = read_u32(bytes, 40)?;
    let pcat_compat = (flags & 1) != 0;

    let mut local_apics = Vec::new();
    let mut io_apics = Vec::new();
    let mut overrides = Vec::new();

    let mut offset = MADT_HEADER_LEN;
    while offset < bytes.len() {
        if offset + 2 > bytes.len() {
            return Err(AcpiError::MalformedTable);
        }
        let entry_type = bytes[offset];
        let entry_len = usize::from(bytes[offset + 1]);
        if entry_len < 2 || offset + entry_len > bytes.len() {
            return Err(AcpiError::MalformedTable);
        }
        let rec = &bytes[offset..offset + entry_len];

        match entry_type {
            // Type 0: Processor Local APIC
            0 if rec.len() >= 8 => {
                let acpi_uid = u32::from(rec[2]);
                let apic_id = u32::from(rec[3]);
                let apic_flags = read_u32(rec, 4)?;
                let enabled = (apic_flags & 0x3) != 0;
                local_apics.push(LocalApicEntry {
                    acpi_uid,
                    apic_id,
                    enabled,
                });
            }
            // Type 1: I/O APIC
            1 if rec.len() >= 12 => {
                io_apics.push(IoApicEntry {
                    id: rec[2],
                    address: read_u32(rec, 4)?,
                    gsi_base: read_u32(rec, 8)?,
                });
            }
            // Type 2: Interrupt Source Override
            2 if rec.len() >= 10 => {
                let bus = rec[2];
                let source_irq = rec[3];
                let gsi = read_u32(rec, 4)?;
                let iso_flags = read_u16(rec, 8)?;
                let polarity = iso_flags & 0x3;
                let trigger = (iso_flags >> 2) & 0x3;
                overrides.push(InterruptOverride {
                    bus,
                    source_irq,
                    gsi,
                    active_low: polarity == 3,
                    level_triggered: trigger == 3,
                });
            }
            // Type 5: Local APIC Address Override
            5 if rec.len() >= 12 => {
                local_apic_addr = read_u64(rec, 4)?;
            }
            // Type 9: Processor Local x2APIC
            9 if rec.len() >= 16 => {
                let x2apic_id = read_u32(rec, 4)?;
                let apic_flags = read_u32(rec, 8)?;
                let acpi_uid = read_u32(rec, 12)?;
                let enabled = (apic_flags & 0x3) != 0;
                if x2apic_id <= 0xFF && !local_apics.iter().any(|a| a.apic_id == x2apic_id) {
                    local_apics.push(LocalApicEntry {
                        acpi_uid,
                        apic_id: x2apic_id,
                        enabled,
                    });
                }
            }
            _ => {}
        }

        offset += entry_len;
    }

    Ok(MadtInfo {
        local_apic_addr,
        pcat_compat,
        local_apics,
        io_apics,
        overrides,
    })
}

fn checksum_valid(bytes: &[u8]) -> bool {
    bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b)) == 0
}

fn read_u16(bytes: &[u8], off: usize) -> Result<u16, AcpiError> {
    let s = bytes.get(off..off + 2).ok_or(AcpiError::MalformedTable)?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn read_u32(bytes: &[u8], off: usize) -> Result<u32, AcpiError> {
    let s = bytes.get(off..off + 4).ok_or(AcpiError::MalformedTable)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_u64(bytes: &[u8], off: usize) -> Result<u64, AcpiError> {
    let s = bytes.get(off..off + 8).ok_or(AcpiError::MalformedTable)?;
    Ok(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;

    struct MockAcpiMem {
        pages: BTreeMap<u64, Vec<u8>>,
    }

    impl PhysMemReader for MockAcpiMem {
        fn read_bytes(&self, phys: u64, len: usize) -> Option<Vec<u8>> {
            for (&base, data) in &self.pages {
                if phys >= base && phys + (len as u64) <= base + (data.len() as u64) {
                    let off = (phys - base) as usize;
                    return Some(data[off..off + len].to_vec());
                }
            }
            None
        }
    }

    fn fix_checksum(buf: &mut [u8], idx: usize) {
        buf[idx] = 0;
        let sum = buf.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        buf[idx] = 0u8.wrapping_sub(sum);
    }

    #[test]
    fn parses_xsdt_and_madt_entries_and_overrides() {
        let mut madt = vec![0u8; 44 + 8 + 8 + 12 + 10 + 12];
        madt[0..4].copy_from_slice(b"APIC");
        let madt_len = madt.len() as u32;
        madt[4..8].copy_from_slice(&madt_len.to_le_bytes());
        madt[36..40].copy_from_slice(&0xFEE0_0000u32.to_le_bytes());
        madt[40..44].copy_from_slice(&1u32.to_le_bytes()); // PCAT_COMPAT

        let mut p = 44;
        // Type 0: CPU 0 (enabled)
        madt[p..p + 8].copy_from_slice(&[0, 8, 0, 0, 1, 0, 0, 0]);
        p += 8;
        // Type 0: CPU 1 (online-capable bit 1)
        madt[p..p + 8].copy_from_slice(&[0, 8, 1, 1, 2, 0, 0, 0]);
        p += 8;
        // Type 1: IOAPIC 0 at 0xFEC0_0000
        madt[p] = 1;
        madt[p + 1] = 12;
        madt[p + 2] = 0;
        madt[p + 4..p + 8].copy_from_slice(&0xFEC0_0000u32.to_le_bytes());
        madt[p + 8..p + 12].copy_from_slice(&0u32.to_le_bytes());
        p += 12;
        // Type 2: IRQ 0 -> GSI 2 (active high, edge)
        madt[p] = 2;
        madt[p + 1] = 10;
        madt[p + 2] = 0;
        madt[p + 3] = 0;
        madt[p + 4..p + 8].copy_from_slice(&2u32.to_le_bytes());
        madt[p + 8..p + 10].copy_from_slice(&0u16.to_le_bytes());
        p += 10;
        // Type 5: 64-bit LAPIC override
        madt[p] = 5;
        madt[p + 1] = 12;
        madt[p + 4..p + 12].copy_from_slice(&0x0000_0000_FEE0_1000u64.to_le_bytes());
        fix_checksum(&mut madt, 9);

        let mut xsdt = vec![0u8; SDT_HEADER_LEN + 8];
        xsdt[0..4].copy_from_slice(b"XSDT");
        let xsdt_len = xsdt.len() as u32;
        xsdt[4..8].copy_from_slice(&xsdt_len.to_le_bytes());
        xsdt[36..44].copy_from_slice(&0x2000_0000u64.to_le_bytes());
        fix_checksum(&mut xsdt, 9);

        let mut rsdp = vec![0u8; 36];
        rsdp[0..8].copy_from_slice(RSDP_SIGNATURE);
        rsdp[15] = 2; // ACPI 2.0+
        rsdp[20..24].copy_from_slice(&36u32.to_le_bytes());
        rsdp[24..32].copy_from_slice(&0x1000_0000u64.to_le_bytes());
        // Fix v1 checksum over bytes 0..20, then extended checksum over 0..36.
        let v1_sum = rsdp[..20].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        rsdp[8] = 0u8.wrapping_sub(v1_sum);
        let ext_sum = rsdp.iter().fold(0u8, |a, &b| a.wrapping_add(b));
        rsdp[32] = 0u8.wrapping_sub(ext_sum);

        let mut pages = BTreeMap::new();
        pages.insert(0x000E_0000, rsdp);
        pages.insert(0x1000_0000, xsdt);
        pages.insert(0x2000_0000, madt);

        let reader = MockAcpiMem { pages };
        let info = parse_madt_from_rsdp(&reader, 0x000E_0000).expect("valid MADT");

        assert_eq!(info.local_apic_addr, 0xFEE0_1000);
        assert!(info.pcat_compat);
        assert_eq!(info.enabled_cpu_count(), 2);
        assert_eq!(info.io_apics.len(), 1);
        assert_eq!(info.io_apics[0].address, 0xFEC0_0000);
        assert_eq!(info.resolve_isa_irq(0), (2, false, false));
        assert_eq!(info.resolve_isa_irq(1), (1, false, false));
    }

    #[test]
    fn rejects_bad_rsdp_checksum_and_missing_madt() {
        let mut pages = BTreeMap::new();
        pages.insert(0x1000, vec![0u8; 36]);
        let bad_sig = MockAcpiMem {
            pages: pages.clone(),
        };
        assert_eq!(
            parse_madt_from_rsdp(&bad_sig, 0x1000).err(),
            Some(AcpiError::InvalidRsdpSignature)
        );
        assert_eq!(
            parse_madt_from_rsdp(&bad_sig, 0).err(),
            Some(AcpiError::MissingRsdp)
        );

        // Valid signature but bad RSDP v1 checksum.
        let mut bad_rsdp = vec![0u8; 36];
        bad_rsdp[0..8].copy_from_slice(RSDP_SIGNATURE);
        bad_rsdp[8] = 0x55;
        pages.insert(0x2000, bad_rsdp);
        assert_eq!(
            parse_madt_from_rsdp(
                &MockAcpiMem {
                    pages: pages.clone()
                },
                0x2000
            )
            .err(),
            Some(AcpiError::InvalidChecksum)
        );

        // Valid RSDP + XSDT containing a non-APIC table ("HPET") -> MadtNotFound.
        let mut hpet = vec![0u8; SDT_HEADER_LEN];
        hpet[0..4].copy_from_slice(b"HPET");
        let hpet_len = hpet.len() as u32;
        hpet[4..8].copy_from_slice(&hpet_len.to_le_bytes());
        fix_checksum(&mut hpet, 9);

        let mut xsdt = vec![0u8; SDT_HEADER_LEN + 8];
        xsdt[0..4].copy_from_slice(b"XSDT");
        let xsdt_len = xsdt.len() as u32;
        xsdt[4..8].copy_from_slice(&xsdt_len.to_le_bytes());
        xsdt[36..44].copy_from_slice(&0x3000_0000u64.to_le_bytes());
        fix_checksum(&mut xsdt, 9);

        let mut rsdp = vec![0u8; 36];
        rsdp[0..8].copy_from_slice(RSDP_SIGNATURE);
        rsdp[15] = 2;
        rsdp[20..24].copy_from_slice(&36u32.to_le_bytes());
        rsdp[24..32].copy_from_slice(&0x1000_0000u64.to_le_bytes());
        let v1_sum = rsdp[..20].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        rsdp[8] = 0u8.wrapping_sub(v1_sum);
        let ext_sum = rsdp.iter().fold(0u8, |a, &b| a.wrapping_add(b));
        rsdp[32] = 0u8.wrapping_sub(ext_sum);

        pages.insert(0x000E_0000, rsdp);
        pages.insert(0x1000_0000, xsdt);
        pages.insert(0x3000_0000, hpet);
        assert_eq!(
            parse_madt_from_rsdp(&MockAcpiMem { pages }, 0x000E_0000).err(),
            Some(AcpiError::TableNotFound)
        );

        // Corrupted MADT checksum.
        let mut bad_madt = vec![0u8; MADT_HEADER_LEN];
        bad_madt[0..4].copy_from_slice(MADT_SIGNATURE);
        let madt_len = bad_madt.len() as u32;
        bad_madt[4..8].copy_from_slice(&madt_len.to_le_bytes());
        bad_madt[9] = 0x77;
        assert_eq!(
            parse_madt_table(&bad_madt).err(),
            Some(AcpiError::InvalidChecksum)
        );
    }
}
