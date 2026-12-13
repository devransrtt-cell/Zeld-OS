//! Clean-room ACPI FADT (`FACP`) parser for S5 shutdown and reset registers.

use super::madt::{AcpiError, PhysMemReader, find_acpi_table};

const FADT_SIGNATURE: &[u8; 4] = b"FACP";
const FADT_MIN_LEN: usize = 130;

/// ACPI Generic Address Structure (`GAS`) pointing at a register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GenericAddress {
    pub address_space: u8,
    pub bit_width: u8,
    pub bit_offset: u8,
    pub access_width: u8,
    pub address: u64,
}

impl GenericAddress {
    /// Returns `true` when this is a valid System I/O space register.
    #[must_use]
    pub const fn is_io(&self) -> bool {
        self.address_space == 1 && self.address != 0
    }
}

/// Fixed ACPI Description Table subset needed by the power manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FadtInfo {
    pub revision: u8,
    pub pm1a_event_block: u32,
    pub pm1b_event_block: u32,
    pub pm1a_control_block: u32,
    pub pm1b_control_block: u32,
    pub pm_timer_block: u32,
    pub flags: u32,
    pub reset_register: GenericAddress,
    pub reset_value: u8,
    pub sleep_control: Option<GenericAddress>,
    pub sleep_status: Option<GenericAddress>,
}

/// Locates and parses the ACPI FADT starting from the RSDP physical address.
pub fn parse_fadt_from_rsdp<R: PhysMemReader>(
    reader: &R,
    rsdp_phys: u64,
) -> Result<FadtInfo, AcpiError> {
    let bytes = find_acpi_table(reader, rsdp_phys, FADT_SIGNATURE)?;
    parse_fadt_table(&bytes)
}

/// Parses validated FADT bytes (`"FACP"` table).
pub fn parse_fadt_table(bytes: &[u8]) -> Result<FadtInfo, AcpiError> {
    if bytes.len() < FADT_MIN_LEN || &bytes[0..4] != FADT_SIGNATURE {
        return Err(AcpiError::MalformedTable);
    }
    if !checksum_valid(bytes) {
        return Err(AcpiError::InvalidChecksum);
    }

    let revision = bytes[8];
    let pm1a_event_block = read_u32(bytes, 56)?;
    let pm1b_event_block = read_u32(bytes, 60)?;
    let pm1a_control_block = read_u32(bytes, 64)?;
    let pm1b_control_block = read_u32(bytes, 68)?;
    let pm_timer_block = read_u32(bytes, 76)?;
    let flags = read_u32(bytes, 114)?;
    let reset_register = parse_gas(bytes, 118)?;
    let reset_value = bytes[130];

    // Extended (ACPI 2.0+) 64-bit register blocks override the legacy 32-bit fields.
    let sleep_control = parse_gas_opt(bytes, 246);
    let sleep_status = parse_gas_opt(bytes, 258);
    let x_pm1a_control = parse_gas_opt(bytes, 174);
    let x_pm1b_control = parse_gas_opt(bytes, 186);

    let pm1a_control_block = x_pm1a_control
        .filter(GenericAddress::is_io)
        .map_or(pm1a_control_block, |g| g.address as u32);
    let pm1b_control_block = x_pm1b_control
        .filter(GenericAddress::is_io)
        .map_or(pm1b_control_block, |g| g.address as u32);

    Ok(FadtInfo {
        revision,
        pm1a_event_block,
        pm1b_event_block,
        pm1a_control_block,
        pm1b_control_block,
        pm_timer_block,
        flags,
        reset_register,
        reset_value,
        sleep_control,
        sleep_status,
    })
}

fn parse_gas(bytes: &[u8], off: usize) -> Result<GenericAddress, AcpiError> {
    parse_gas_opt(bytes, off).ok_or(AcpiError::MalformedTable)
}

fn parse_gas_opt(bytes: &[u8], off: usize) -> Option<GenericAddress> {
    let s = bytes.get(off..off + 12)?;
    Some(GenericAddress {
        address_space: s[0],
        bit_width: s[1],
        bit_offset: s[2],
        access_width: s[3],
        address: u64::from_le_bytes([s[4], s[5], s[6], s[7], s[8], s[9], s[10], s[11]]),
    })
}

fn checksum_valid(bytes: &[u8]) -> bool {
    bytes.iter().fold(0u8, |acc, &b| acc.wrapping_add(b)) == 0
}

fn read_u32(bytes: &[u8], off: usize) -> Result<u32, AcpiError> {
    let s = bytes.get(off..off + 4).ok_or(AcpiError::MalformedTable)?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fix_checksum(buf: &mut [u8], idx: usize) {
        buf[idx] = 0;
        let sum = buf.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
        buf[idx] = 0u8.wrapping_sub(sum);
    }

    fn sample_fadt() -> Vec<u8> {
        let mut fadt = vec![0u8; 276];
        fadt[0..4].copy_from_slice(FADT_SIGNATURE);
        let len = fadt.len() as u32;
        fadt[4..8].copy_from_slice(&len.to_le_bytes());
        fadt[8] = 6;
        // Legacy PM1a control at 0x604, PM timer at 0x608.
        fadt[64..68].copy_from_slice(&0x604u32.to_le_bytes());
        fadt[76..80].copy_from_slice(&0x608u32.to_le_bytes());
        // Reset register: System I/O space, byte access, address 0xCF9, value 0x06.
        fadt[118] = 1;
        fadt[119] = 8;
        fadt[122..126].copy_from_slice(&0xCF9u32.to_le_bytes());
        fadt[130] = 0x06;
        // x_pm1a_cnt_blk: System I/O space, address 0x604.
        fadt[174] = 1;
        fadt[175] = 16;
        fadt[178..182].copy_from_slice(&0x604u32.to_le_bytes());
        // SLEEP_CONTROL_REG: System I/O space at 0x600.
        fadt[246] = 1;
        fadt[247] = 8;
        fadt[250..254].copy_from_slice(&0x600u32.to_le_bytes());
        fix_checksum(&mut fadt, 9);
        fadt
    }

    #[test]
    fn parses_fadt_power_and_reset_registers() {
        let info = parse_fadt_table(&sample_fadt()).expect("valid FADT");
        assert_eq!(info.revision, 6);
        assert_eq!(info.pm1a_control_block, 0x604);
        assert_eq!(info.pm_timer_block, 0x608);
        assert!(info.reset_register.is_io());
        assert_eq!(info.reset_register.address, 0xCF9);
        assert_eq!(info.reset_value, 0x06);
        assert_eq!(info.sleep_control.expect("sleep control").address, 0x600);
    }

    #[test]
    fn rejects_bad_signature_and_checksum() {
        let mut bad = sample_fadt();
        bad[0] = b'X';
        assert_eq!(
            parse_fadt_table(&bad).err(),
            Some(AcpiError::MalformedTable)
        );

        let mut bad_sum = sample_fadt();
        bad_sum[9] = bad_sum[9].wrapping_add(1);
        assert_eq!(
            parse_fadt_table(&bad_sum).err(),
            Some(AcpiError::InvalidChecksum)
        );
    }
}
