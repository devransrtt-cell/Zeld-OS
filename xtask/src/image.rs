//! Pure-Rust GPT + FAT32 EFI System Partition raw disk image generator.
//!
//! Produces a 36 MiB GPT disk image containing a single EFI System Partition
//! formatted as FAT32 with `\EFI\BOOT\BOOTX64.EFI`, `\EFI\ZELD\KERNEL.ELF`
//! and `\EFI\ZELD\INIT.ELF`.

use std::fs;
use std::path::Path;

const SECTOR_SIZE: usize = 512;
const TOTAL_SECTORS: u64 = 73_728; // 36 MiB
const PART_START_LBA: u64 = 2048; // 1 MiB aligned
const FIRST_USABLE_LBA: u64 = 34;
const LAST_USABLE_LBA: u64 = TOTAL_SECTORS - 34;
const PART_SECTORS: u32 = (LAST_USABLE_LBA - PART_START_LBA + 1) as u32;

const RESERVED_SECTORS: u32 = 32;
const NUM_FATS: u32 = 2;
const FAT_SIZE_SECTORS: u32 = 556; // 556 * 128 = 71,168 entries (> 70,503 data clusters)
const DATA_CLUSTERS: u32 = PART_SECTORS - RESERVED_SECTORS - NUM_FATS * FAT_SIZE_SECTORS;

const EOC: u32 = 0x0FFF_FFFF;

/// EFI System Partition GUID: `C12A7328-F81F-11D2-BA4B-00A0C93EC93B` (mixed-endian).
const ESP_TYPE_GUID: [u8; 16] = [
    0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B,
];

const DISK_GUID: [u8; 16] = [
    0x5A, 0x45, 0x4C, 0x44, 0x4F, 0x53, 0x44, 0x4B, 0x80, 0x01, 0x5A, 0x45, 0x4C, 0x44, 0x00, 0x01,
];

const PART_GUID: [u8; 16] = [
    0x5A, 0x45, 0x4C, 0x44, 0x45, 0x53, 0x50, 0x30, 0x80, 0x02, 0x5A, 0x45, 0x4C, 0x44, 0x00, 0x02,
];

/// Build a GPT + FAT32 raw disk image containing `BOOTX64.EFI`, `KERNEL.ELF`
/// and `INIT.ELF` and write it to `output_path`.
pub fn write_esp_disk_image(
    boot_efi_path: &Path,
    kernel_elf_path: &Path,
    init_elf_path: &Path,
    output_path: &Path,
) -> Result<(), String> {
    let boot_bytes = fs::read(boot_efi_path)
        .map_err(|err| format!("failed to read `{}`: {err}", boot_efi_path.display()))?;
    let kernel_bytes = fs::read(kernel_elf_path)
        .map_err(|err| format!("failed to read `{}`: {err}", kernel_elf_path.display()))?;
    let init_bytes = fs::read(init_elf_path)
        .map_err(|err| format!("failed to read `{}`: {err}", init_elf_path.display()))?;

    let image = build_esp_disk_image(&boot_bytes, &kernel_bytes, &init_bytes)?;
    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create `{}`: {err}", parent.display()))?;
    }
    fs::write(output_path, &image)
        .map_err(|err| format!("failed to write `{}`: {err}", output_path.display()))?;
    Ok(())
}

/// Build an in-memory GPT + FAT32 raw disk image with `\EFI\BOOT\BOOTX64.EFI`,
/// `\EFI\ZELD\KERNEL.ELF` and `\EFI\ZELD\INIT.ELF`.
pub fn build_esp_disk_image(
    boot_efi: &[u8],
    kernel_elf: &[u8],
    init_elf: &[u8],
) -> Result<Vec<u8>, String> {
    let boot_clusters = bytes_to_clusters(boot_efi.len());
    let kernel_clusters = bytes_to_clusters(kernel_elf.len());
    let init_clusters = bytes_to_clusters(init_elf.len());

    // Clusters 2..=5 are directories (root, EFI, EFI\BOOT, EFI\ZELD).
    let boot_start_cluster = 6u32;
    let kernel_start_cluster = boot_start_cluster
        .checked_add(boot_clusters)
        .ok_or_else(|| "cluster count overflow".to_owned())?;
    let init_start_cluster = kernel_start_cluster
        .checked_add(kernel_clusters)
        .ok_or_else(|| "cluster count overflow".to_owned())?;
    let next_free_cluster = init_start_cluster
        .checked_add(init_clusters)
        .ok_or_else(|| "cluster count overflow".to_owned())?;

    if next_free_cluster >= DATA_CLUSTERS + 2 {
        return Err(format!(
            "ESP payloads ({} + {} + {} bytes) exceed 36 MiB image capacity",
            boot_efi.len(),
            kernel_elf.len(),
            init_elf.len()
        ));
    }

    let mut img = vec![0u8; TOTAL_SECTORS as usize * SECTOR_SIZE];

    write_protective_mbr(&mut img);
    write_gpt(&mut img);
    write_fat32(
        &mut img,
        boot_efi,
        boot_start_cluster,
        boot_clusters,
        kernel_elf,
        kernel_start_cluster,
        kernel_clusters,
        init_elf,
        init_start_cluster,
        init_clusters,
        next_free_cluster,
    );

    Ok(img)
}

fn bytes_to_clusters(len: usize) -> u32 {
    if len == 0 {
        return 0;
    }
    len.div_ceil(SECTOR_SIZE) as u32
}

fn sector_mut(img: &mut [u8], lba: u64) -> &mut [u8] {
    let start = lba as usize * SECTOR_SIZE;
    &mut img[start..start + SECTOR_SIZE]
}

fn write_protective_mbr(img: &mut [u8]) {
    let mbr = sector_mut(img, 0);
    // Partition entry 0 at offset 446.
    let p0 = &mut mbr[446..462];
    p0[0] = 0x00; // non-bootable
    p0[1..4].copy_from_slice(&[0x00, 0x02, 0x00]); // start CHS
    p0[4] = 0xEE; // GPT protective
    p0[5..8].copy_from_slice(&[0xFF, 0xFF, 0xFF]); // end CHS
    p0[8..12].copy_from_slice(&1u32.to_le_bytes()); // start LBA
    p0[12..16].copy_from_slice(&((TOTAL_SECTORS - 1) as u32).to_le_bytes()); // sector count
    mbr[510] = 0x55;
    mbr[511] = 0xAA;
}

fn write_gpt(img: &mut [u8]) {
    let mut entries = vec![0u8; 128 * 128];
    {
        let e0 = &mut entries[0..128];
        e0[0..16].copy_from_slice(&ESP_TYPE_GUID);
        e0[16..32].copy_from_slice(&PART_GUID);
        e0[32..40].copy_from_slice(&PART_START_LBA.to_le_bytes());
        e0[40..48].copy_from_slice(&LAST_USABLE_LBA.to_le_bytes());
        e0[48..56].copy_from_slice(&0u64.to_le_bytes()); // attributes
        for (i, ch) in "ZELD ESP".encode_utf16().enumerate() {
            let off = 56 + i * 2;
            e0[off..off + 2].copy_from_slice(&ch.to_le_bytes());
        }
    }
    let entries_crc = crc32_ieee(&entries);

    // Primary partition array at LBA 2..34.
    let prim_arr_start = 2 * SECTOR_SIZE;
    img[prim_arr_start..prim_arr_start + entries.len()].copy_from_slice(&entries);

    // Backup partition array at LBA (TOTAL_SECTORS - 33)..(TOTAL_SECTORS - 1).
    let backup_arr_lba = TOTAL_SECTORS - 33;
    let backup_arr_start = backup_arr_lba as usize * SECTOR_SIZE;
    img[backup_arr_start..backup_arr_start + entries.len()].copy_from_slice(&entries);

    // Primary GPT header at LBA 1.
    write_gpt_header(sector_mut(img, 1), 1, TOTAL_SECTORS - 1, 2, entries_crc);

    // Backup GPT header at LBA TOTAL_SECTORS - 1.
    write_gpt_header(
        sector_mut(img, TOTAL_SECTORS - 1),
        TOTAL_SECTORS - 1,
        1,
        backup_arr_lba,
        entries_crc,
    );
}

fn write_gpt_header(
    sector: &mut [u8],
    my_lba: u64,
    alternate_lba: u64,
    part_entries_lba: u64,
    entries_crc: u32,
) {
    sector[0..8].copy_from_slice(b"EFI PART");
    sector[8..12].copy_from_slice(&0x0001_0000u32.to_le_bytes());
    sector[12..16].copy_from_slice(&92u32.to_le_bytes());
    sector[16..20].copy_from_slice(&0u32.to_le_bytes()); // CRC placeholder
    sector[20..24].copy_from_slice(&0u32.to_le_bytes()); // reserved
    sector[24..32].copy_from_slice(&my_lba.to_le_bytes());
    sector[32..40].copy_from_slice(&alternate_lba.to_le_bytes());
    sector[40..48].copy_from_slice(&FIRST_USABLE_LBA.to_le_bytes());
    sector[48..56].copy_from_slice(&LAST_USABLE_LBA.to_le_bytes());
    sector[56..72].copy_from_slice(&DISK_GUID);
    sector[72..80].copy_from_slice(&part_entries_lba.to_le_bytes());
    sector[80..84].copy_from_slice(&128u32.to_le_bytes());
    sector[84..88].copy_from_slice(&128u32.to_le_bytes());
    sector[88..92].copy_from_slice(&entries_crc.to_le_bytes());

    let hdr_crc = crc32_ieee(&sector[0..92]);
    sector[16..20].copy_from_slice(&hdr_crc.to_le_bytes());
}

#[allow(clippy::too_many_arguments)]
fn write_fat32(
    img: &mut [u8],
    boot_efi: &[u8],
    boot_start_cluster: u32,
    boot_clusters: u32,
    kernel_elf: &[u8],
    kernel_start_cluster: u32,
    kernel_clusters: u32,
    init_elf: &[u8],
    init_start_cluster: u32,
    init_clusters: u32,
    next_free_cluster: u32,
) {
    // BPB (Boot Sector) at partition sector 0 and backup at sector 6.
    let mut bpb = [0u8; SECTOR_SIZE];
    bpb[0..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
    bpb[3..11].copy_from_slice(b"ZELDOS  ");
    bpb[11..13].copy_from_slice(&(SECTOR_SIZE as u16).to_le_bytes());
    bpb[13] = 1; // sectors per cluster
    bpb[14..16].copy_from_slice(&(RESERVED_SECTORS as u16).to_le_bytes());
    bpb[16] = NUM_FATS as u8;
    bpb[17..19].copy_from_slice(&0u16.to_le_bytes()); // RootEntCnt = 0 for FAT32
    bpb[19..21].copy_from_slice(&0u16.to_le_bytes()); // TotSec16 = 0
    bpb[21] = 0xF8; // Media
    bpb[22..24].copy_from_slice(&0u16.to_le_bytes()); // FATSz16 = 0
    bpb[24..26].copy_from_slice(&63u16.to_le_bytes()); // SecPerTrk
    bpb[26..28].copy_from_slice(&255u16.to_le_bytes()); // NumHeads
    bpb[28..32].copy_from_slice(&(PART_START_LBA as u32).to_le_bytes()); // HiddSec
    bpb[32..36].copy_from_slice(&PART_SECTORS.to_le_bytes()); // TotSec32
    bpb[36..40].copy_from_slice(&FAT_SIZE_SECTORS.to_le_bytes()); // FATSz32
    bpb[40..42].copy_from_slice(&0u16.to_le_bytes()); // ExtFlags
    bpb[42..44].copy_from_slice(&0u16.to_le_bytes()); // FSVer
    bpb[44..48].copy_from_slice(&2u32.to_le_bytes()); // RootClus = 2
    bpb[48..50].copy_from_slice(&1u16.to_le_bytes()); // FSInfo = 1
    bpb[50..52].copy_from_slice(&6u16.to_le_bytes()); // BkBootSec = 6
    bpb[64] = 0x80; // DrvNum
    bpb[66] = 0x29; // BootSig
    bpb[67..71].copy_from_slice(&0x5A45_4C44u32.to_le_bytes()); // VolID
    bpb[71..82].copy_from_slice(b"ZELD ESP   ");
    bpb[82..90].copy_from_slice(b"FAT32   ");
    bpb[510] = 0x55;
    bpb[511] = 0xAA;

    sector_mut(img, PART_START_LBA).copy_from_slice(&bpb);
    sector_mut(img, PART_START_LBA + 6).copy_from_slice(&bpb);

    // FSInfo at partition sector 1 and backup at sector 7.
    let used_clusters = next_free_cluster - 2;
    let free_clusters = DATA_CLUSTERS.saturating_sub(used_clusters);
    let mut fsinfo = [0u8; SECTOR_SIZE];
    fsinfo[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
    fsinfo[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
    fsinfo[488..492].copy_from_slice(&free_clusters.to_le_bytes());
    fsinfo[492..496].copy_from_slice(&next_free_cluster.to_le_bytes());
    fsinfo[508..512].copy_from_slice(&0xAA55_0000u32.to_le_bytes());

    sector_mut(img, PART_START_LBA + 1).copy_from_slice(&fsinfo);
    sector_mut(img, PART_START_LBA + 7).copy_from_slice(&fsinfo);

    // Build FAT table.
    let mut fat = vec![0u8; FAT_SIZE_SECTORS as usize * SECTOR_SIZE];
    set_fat_entry(&mut fat, 0, 0x0FFF_FFF8);
    set_fat_entry(&mut fat, 1, EOC);
    set_fat_entry(&mut fat, 2, EOC); // Root
    set_fat_entry(&mut fat, 3, EOC); // \EFI
    set_fat_entry(&mut fat, 4, EOC); // \EFI\BOOT
    set_fat_entry(&mut fat, 5, EOC); // \EFI\ZELD
    write_fat_chain(&mut fat, boot_start_cluster, boot_clusters);
    write_fat_chain(&mut fat, kernel_start_cluster, kernel_clusters);
    write_fat_chain(&mut fat, init_start_cluster, init_clusters);

    let fat1_off = (PART_START_LBA + RESERVED_SECTORS as u64) as usize * SECTOR_SIZE;
    let fat2_off =
        (PART_START_LBA + (RESERVED_SECTORS + FAT_SIZE_SECTORS) as u64) as usize * SECTOR_SIZE;
    img[fat1_off..fat1_off + fat.len()].copy_from_slice(&fat);
    img[fat2_off..fat2_off + fat.len()].copy_from_slice(&fat);

    // Cluster 2: Root directory.
    {
        let root = cluster_mut(img, 2);
        write_dir_entry(&mut root[0..32], *b"ZELD ESP   ", 0x08, 0, 0);
        write_dir_entry(&mut root[32..64], *b"EFI        ", 0x10, 3, 0);
    }

    // Cluster 3: \EFI directory.
    {
        let efi = cluster_mut(img, 3);
        write_dir_entry(&mut efi[0..32], *b".          ", 0x10, 3, 0);
        write_dir_entry(&mut efi[32..64], *b"..         ", 0x10, 0, 0);
        write_dir_entry(&mut efi[64..96], *b"BOOT       ", 0x10, 4, 0);
        write_dir_entry(&mut efi[96..128], *b"ZELD       ", 0x10, 5, 0);
    }

    // Cluster 4: \EFI\BOOT directory.
    {
        let boot_dir = cluster_mut(img, 4);
        write_dir_entry(&mut boot_dir[0..32], *b".          ", 0x10, 4, 0);
        write_dir_entry(&mut boot_dir[32..64], *b"..         ", 0x10, 3, 0);
        let file_clus = if boot_clusters > 0 {
            boot_start_cluster
        } else {
            0
        };
        write_dir_entry(
            &mut boot_dir[64..96],
            *b"BOOTX64 EFI",
            0x20,
            file_clus,
            boot_efi.len() as u32,
        );
    }

    // Cluster 5: \EFI\ZELD directory.
    {
        let zeld_dir = cluster_mut(img, 5);
        write_dir_entry(&mut zeld_dir[0..32], *b".          ", 0x10, 5, 0);
        write_dir_entry(&mut zeld_dir[32..64], *b"..         ", 0x10, 3, 0);
        let file_clus = if kernel_clusters > 0 {
            kernel_start_cluster
        } else {
            0
        };
        write_dir_entry(
            &mut zeld_dir[64..96],
            *b"KERNEL  ELF",
            0x20,
            file_clus,
            kernel_elf.len() as u32,
        );
        let init_clus = if init_clusters > 0 {
            init_start_cluster
        } else {
            0
        };
        write_dir_entry(
            &mut zeld_dir[96..128],
            *b"INIT    ELF",
            0x20,
            init_clus,
            init_elf.len() as u32,
        );
    }

    // Write file payloads into contiguous cluster ranges.
    write_file_clusters(img, boot_start_cluster, boot_efi);
    write_file_clusters(img, kernel_start_cluster, kernel_elf);
    write_file_clusters(img, init_start_cluster, init_elf);
}

fn data_start_lba() -> u64 {
    PART_START_LBA + (RESERVED_SECTORS + NUM_FATS * FAT_SIZE_SECTORS) as u64
}

fn cluster_mut(img: &mut [u8], cluster: u32) -> &mut [u8] {
    let lba = data_start_lba() + (cluster - 2) as u64;
    sector_mut(img, lba)
}

fn set_fat_entry(fat: &mut [u8], cluster: u32, value: u32) {
    let off = cluster as usize * 4;
    fat[off..off + 4].copy_from_slice(&(value & 0x0FFF_FFFF).to_le_bytes());
}

fn write_fat_chain(fat: &mut [u8], start_cluster: u32, count: u32) {
    if count == 0 {
        return;
    }
    for i in 0..count {
        let cur = start_cluster + i;
        let next = if i + 1 < count { cur + 1 } else { EOC };
        set_fat_entry(fat, cur, next);
    }
}

fn write_file_clusters(img: &mut [u8], start_cluster: u32, data: &[u8]) {
    for (idx, chunk) in data.chunks(SECTOR_SIZE).enumerate() {
        let dst = cluster_mut(img, start_cluster + idx as u32);
        dst[..chunk.len()].copy_from_slice(chunk);
    }
}

fn write_dir_entry(entry: &mut [u8], name: [u8; 11], attr: u8, cluster: u32, size: u32) {
    entry[0..11].copy_from_slice(&name);
    entry[11] = attr;
    entry[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
    entry[26..28].copy_from_slice(&((cluster & 0xFFFF) as u16).to_le_bytes());
    entry[28..32].copy_from_slice(&size.to_le_bytes());
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_u32(slice: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(slice[off..off + 4].try_into().unwrap())
    }

    fn read_u16(slice: &[u8], off: usize) -> u16 {
        u16::from_le_bytes(slice[off..off + 2].try_into().unwrap())
    }

    fn read_cluster_chain(img: &[u8], start: u32, size: usize) -> Vec<u8> {
        let fat1_off = (PART_START_LBA + RESERVED_SECTORS as u64) as usize * SECTOR_SIZE;
        let mut out = Vec::with_capacity(size);
        let mut cur = start;
        while (2..0x0FFF_FFF8).contains(&cur) {
            let lba = data_start_lba() + (cur - 2) as u64;
            let off = lba as usize * SECTOR_SIZE;
            out.extend_from_slice(&img[off..off + SECTOR_SIZE]);
            cur = read_u32(img, fat1_off + cur as usize * 4) & 0x0FFF_FFFF;
        }
        out.truncate(size);
        out
    }

    #[test]
    fn generates_valid_gpt_and_fat32_esp_image() {
        let boot_payload: Vec<u8> = (0..1300).map(|i| (i % 251) as u8).collect();
        let kernel_payload: Vec<u8> = (0..2600).map(|i| ((i * 7) % 251) as u8).collect();
        let init_payload: Vec<u8> = (0..900).map(|i| ((i * 13 + 5) % 251) as u8).collect();

        let img = build_esp_disk_image(&boot_payload, &kernel_payload, &init_payload)
            .expect("image build");
        assert_eq!(img.len(), TOTAL_SECTORS as usize * SECTOR_SIZE);

        // Protective MBR.
        assert_eq!(img[446 + 4], 0xEE);
        assert_eq!(&img[510..512], &[0x55, 0xAA]);

        // Primary & backup GPT headers.
        let prim_hdr = &img[SECTOR_SIZE..2 * SECTOR_SIZE];
        assert_eq!(&prim_hdr[0..8], b"EFI PART");
        let stored_crc = read_u32(prim_hdr, 16);
        let mut hdr_copy = prim_hdr[0..92].to_vec();
        hdr_copy[16..20].fill(0);
        assert_eq!(stored_crc, crc32_ieee(&hdr_copy));

        let backup_hdr_off = (TOTAL_SECTORS - 1) as usize * SECTOR_SIZE;
        assert_eq!(&img[backup_hdr_off..backup_hdr_off + 8], b"EFI PART");

        // ESP partition entry GUID.
        let part0 = &img[2 * SECTOR_SIZE..2 * SECTOR_SIZE + 128];
        assert_eq!(&part0[0..16], &ESP_TYPE_GUID);

        // FAT32 BPB & matching FAT1/FAT2.
        let bpb_off = PART_START_LBA as usize * SECTOR_SIZE;
        assert_eq!(&img[bpb_off + 82..bpb_off + 90], b"FAT32   ");
        assert_eq!(&img[bpb_off + 510..bpb_off + 512], &[0x55, 0xAA]);
        const { assert!(DATA_CLUSTERS >= 65_525) };

        let fat1_off = (PART_START_LBA + RESERVED_SECTORS as u64) as usize * SECTOR_SIZE;
        let fat2_off =
            (PART_START_LBA + (RESERVED_SECTORS + FAT_SIZE_SECTORS) as u64) as usize * SECTOR_SIZE;
        let fat_len = FAT_SIZE_SECTORS as usize * SECTOR_SIZE;
        assert_eq!(
            &img[fat1_off..fat1_off + fat_len],
            &img[fat2_off..fat2_off + fat_len]
        );

        // Verify directory entries and round-trip file contents.
        let boot_dir_off = (data_start_lba() + 2) as usize * SECTOR_SIZE;
        let boot_entry = &img[boot_dir_off + 64..boot_dir_off + 96];
        assert_eq!(&boot_entry[0..11], b"BOOTX64 EFI");
        let boot_clus =
            ((read_u16(boot_entry, 20) as u32) << 16) | (read_u16(boot_entry, 26) as u32);
        let boot_size = read_u32(boot_entry, 28) as usize;
        assert_eq!(boot_size, boot_payload.len());
        assert_eq!(read_cluster_chain(&img, boot_clus, boot_size), boot_payload);

        let zeld_dir_off = (data_start_lba() + 3) as usize * SECTOR_SIZE;
        let kernel_entry = &img[zeld_dir_off + 64..zeld_dir_off + 96];
        assert_eq!(&kernel_entry[0..11], b"KERNEL  ELF");
        let kernel_clus =
            ((read_u16(kernel_entry, 20) as u32) << 16) | (read_u16(kernel_entry, 26) as u32);
        let kernel_size = read_u32(kernel_entry, 28) as usize;
        assert_eq!(kernel_size, kernel_payload.len());
        assert_eq!(
            read_cluster_chain(&img, kernel_clus, kernel_size),
            kernel_payload
        );

        let init_entry = &img[zeld_dir_off + 96..zeld_dir_off + 128];
        assert_eq!(&init_entry[0..11], b"INIT    ELF");
        let init_clus =
            ((read_u16(init_entry, 20) as u32) << 16) | (read_u16(init_entry, 26) as u32);
        let init_size = read_u32(init_entry, 28) as usize;
        assert_eq!(init_size, init_payload.len());
        assert_eq!(read_cluster_chain(&img, init_clus, init_size), init_payload);
    }
}
