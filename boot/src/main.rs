//! Zeld OS UEFI bootloader (`zeld-boot`).

#![no_std]
#![no_main]

use core::fmt::Write as _;
use core::panic::PanicInfo;
use uefi::boot::{AllocateType, MemoryType};
use uefi::cstr16;
use uefi::mem::memory_map::MemoryDescriptor;
use uefi::prelude::*;
use uefi::proto::console::gop::{BltOp, BltPixel, GraphicsOutput, PixelFormat as GopPixelFormat};
use uefi::proto::media::file::{File, FileAttribute, FileInfo, FileMode};
use uefi::table::cfg::ConfigTableEntry;
use uefi::{boot, system};
use zeld_abi::{
    BootInfo, FramebufferInfo, HHDM_OFFSET, MemoryRegion, MemoryRegionKind, PixelBitmask,
    PixelFormat,
};
use zeld_boot::elf::Elf64Image;
use zeld_boot::graphics::{LinearFramebuffer, PixelSink, RgbColor, render_boot_screen};
use zeld_boot::paging::{BootPageTables, GIB, PageTablePool, align_down_2m, align_up_2m};
use zeld_boot::serial::{COM1_PORT, SerialPort};

const KERNEL_ELF_PATH: &uefi::CStr16 = cstr16!("\\EFI\\ZELD\\KERNEL.ELF");
const PAGE_SIZE: usize = 4096;
const STACK_PAGES: usize = 16; // 64 KiB kernel boot stack
const MMAP_PAGES: usize = 8; // 32 KiB (~1365 MemoryRegion entries)
const PT_POOL_PAGES: usize = 256; // 1 MiB page-table pool
const MAX_HHDM_MAP_PHYS: u64 = 64 * GIB;

#[repr(C, align(8))]
struct FileInfoBuffer([u8; 512]);

struct LoadedKernel {
    entry_virt: u64,
    min_vaddr: u64,
    image_size: u64,
    phys_base: u64,
}

struct BltFramebuffer<'a> {
    gop: &'a mut GraphicsOutput,
    width: usize,
    height: usize,
}

impl PixelSink for BltFramebuffer<'_> {
    fn dimensions(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    fn fill_rect(&mut self, x: usize, y: usize, width: usize, height: usize, color: RgbColor) {
        let x_end = x.saturating_add(width).min(self.width);
        let y_end = y.saturating_add(height).min(self.height);
        if x >= x_end || y >= y_end {
            return;
        }
        let _ = self.gop.blt(BltOp::VideoFill {
            color: BltPixel::new(color.r, color.g, color.b),
            dest: (x, y),
            dims: (x_end - x, y_end - y),
        });
    }
}

#[entry]
fn main() -> Status {
    let mut serial = SerialPort::new(COM1_PORT);
    serial.init();
    let _ = writeln!(serial, "[zeld-boot] Zeld OS UEFI bootloader starting");

    let framebuffer = match init_gop_and_render(&mut serial) {
        Ok(fb) => fb,
        Err(err) => {
            let _ = writeln!(serial, "[zeld-boot] GOP warning: {err:?}");
            None
        }
    };

    let rsdp_phys = find_rsdp_phys();
    let _ = writeln!(serial, "[zeld-boot] ACPI RSDP phys=0x{rsdp_phys:x}");

    let kernel = match load_kernel_elf(&mut serial) {
        Ok(k) => k,
        Err(err) => {
            let _ = writeln!(serial, "[zeld-boot] kernel load failed: {err:?}");
            return Status::LOAD_ERROR;
        }
    };
    let _ = writeln!(
        serial,
        "[zeld-boot] loaded kernel phys=0x{:x} virt=0x{:x} size=0x{:x} entry=0x{:x}",
        kernel.phys_base, kernel.min_vaddr, kernel.image_size, kernel.entry_virt
    );

    let boot_info_ptr = match alloc_low_pages(1) {
        Ok(p) => p,
        Err(err) => {
            let _ = writeln!(serial, "[zeld-boot] alloc boot_info failed: {err:?}");
            return Status::OUT_OF_RESOURCES;
        }
    };
    let mmap_buf_ptr = match alloc_low_pages(MMAP_PAGES) {
        Ok(p) => p,
        Err(err) => {
            let _ = writeln!(serial, "[zeld-boot] alloc mmap failed: {err:?}");
            return Status::OUT_OF_RESOURCES;
        }
    };
    let stack_ptr = match alloc_low_pages(STACK_PAGES) {
        Ok(p) => p,
        Err(err) => {
            let _ = writeln!(serial, "[zeld-boot] alloc stack failed: {err:?}");
            return Status::OUT_OF_RESOURCES;
        }
    };
    let pt_pool_ptr = match alloc_low_pages(PT_POOL_PAGES) {
        Ok(p) => p,
        Err(err) => {
            let _ = writeln!(serial, "[zeld-boot] alloc page tables failed: {err:?}");
            return Status::OUT_OF_RESOURCES;
        }
    };

    let _ = writeln!(serial, "[zeld-boot] before exit_boot_services");
    let bs = unsafe {
        uefi::table::system_table_raw()
            .expect("UEFI system table")
            .as_ref()
            .boot_services
            .as_ref()
            .expect("UEFI boot services")
    };
    let mut map_size = MMAP_PAGES * PAGE_SIZE;
    let mut map_key = 0usize;
    let mut desc_size = 0usize;
    let mut desc_version = 0u32;
    let status = unsafe {
        (bs.get_memory_map)(
            &mut map_size,
            mmap_buf_ptr.cast::<MemoryDescriptor>(),
            &mut map_key,
            &mut desc_size,
            &mut desc_version,
        )
    };
    if status.is_error() || desc_size == 0 {
        let _ = writeln!(serial, "[zeld-boot] get_memory_map failed: {status:?}");
        return if status.is_error() {
            status
        } else {
            Status::INVALID_PARAMETER
        };
    }
    let _ = writeln!(
        serial,
        "[zeld-boot] memory map acquired bytes={map_size} desc={desc_size}"
    );

    // No allocation or firmware call may occur between GetMemoryMap and
    // ExitBootServices: the map key must match exactly on VirtualBox.
    let status = unsafe { (bs.exit_boot_services)(boot::image_handle().as_ptr(), map_key) };
    if status.is_error() {
        let _ = writeln!(serial, "[zeld-boot] exit_boot_services failed: {status:?}");
        return status;
    }
    let _ = writeln!(serial, "[zeld-boot] after exit_boot_services");

    let max_regions = (MMAP_PAGES * PAGE_SIZE) / size_of::<MemoryRegion>();
    let mmap_phys = mmap_buf_ptr as u64;
    // SAFETY: `mmap_buf_ptr` is 4 KiB-aligned and sized for `max_regions` `MemoryRegion`s.
    let regions = unsafe {
        core::slice::from_raw_parts_mut(mmap_buf_ptr.cast::<MemoryRegion>(), max_regions)
    };

    let mut region_count = 0usize;
    let mut max_phys = 4 * GIB;

    for index in 0..(map_size / desc_size) {
        if region_count >= max_regions {
            break;
        }
        // SAFETY: `map_size` covers this descriptor in the raw map returned by UEFI.
        let desc = unsafe {
            mmap_buf_ptr
                .cast::<u8>()
                .add(index * desc_size)
                .cast::<MemoryDescriptor>()
                .read()
        };
        let len = desc.page_count.saturating_mul(PAGE_SIZE as u64);
        if len == 0 {
            continue;
        }
        let kind = classify_uefi_memory(desc.ty);
        if matches!(
            kind,
            MemoryRegionKind::Usable
                | MemoryRegionKind::BootloaderReclaimable
                | MemoryRegionKind::AcpiReclaimable
                | MemoryRegionKind::AcpiNvs
                | MemoryRegionKind::KernelAndModules
        ) && let Some(end) = desc.phys_start.checked_add(len)
        {
            max_phys = max_phys.max(end);
        }
        regions[region_count] = MemoryRegion::new(desc.phys_start, len, kind);
        region_count += 1;
    }

    // Kernel pages are allocated as LOADER_DATA (custom UEFI types such as
    // 0x8000_0000 crash VirtualBox's signed memory-map validation). Split the
    // affected descriptors so the kernel image still reads as KernelAndModules.
    region_count = mark_kernel_regions(regions, region_count, kernel.phys_base, kernel.image_size);

    let _ = writeln!(
        serial,
        "[zeld-boot] memory map copied regions={}",
        region_count
    );
    let hhdm_span = align_up_2m(max_phys)
        .unwrap_or(MAX_HHDM_MAP_PHYS)
        .min(MAX_HHDM_MAP_PHYS);

    // SAFETY: `pt_pool_ptr` is 4 KiB-aligned, zeroed, and identity-mapped for `PT_POOL_PAGES`.
    let pool = unsafe { PageTablePool::new(pt_pool_ptr as u64, pt_pool_ptr, PT_POOL_PAGES) }
        .expect("page table pool aligned");
    let mut page_tables = BootPageTables::new(pool).expect("PML4 allocation");

    page_tables
        .map_range_2m(0, 0, hhdm_span)
        .expect("identity map");
    page_tables
        .map_range_2m(HHDM_OFFSET, 0, hhdm_span)
        .expect("hhdm map");

    if let Some(fb) = framebuffer {
        let fb_end = fb.addr.saturating_add(fb.size);
        if fb_end > hhdm_span {
            let start_2m = align_down_2m(fb.addr);
            if let Some(end_2m) = align_up_2m(fb_end) {
                page_tables
                    .map_range_2m(HHDM_OFFSET + start_2m, start_2m, end_2m - start_2m)
                    .expect("framebuffer hhdm map");
            }
        }
    }

    page_tables
        .map_range_4k(kernel.min_vaddr, kernel.phys_base, kernel.image_size)
        .expect("higher-half kernel map");
    let _ = writeln!(serial, "[zeld-boot] page tables built");

    let mut info = BootInfo::new(framebuffer);
    info.kernel_phys_base = kernel.phys_base;
    info.kernel_virt_base = kernel.min_vaddr;
    info.kernel_size = kernel.image_size;
    info.rsdp_phys = rsdp_phys;
    info.memory_map_phys = mmap_phys;
    info.memory_map_len = region_count as u64;

    let boot_info_phys = boot_info_ptr as u64;
    // SAFETY: `boot_info_ptr` is a uniquely owned, 4 KiB-aligned page.
    unsafe {
        boot_info_ptr.cast::<BootInfo>().write(info);
    }

    let pml4_phys = page_tables.pml4_phys();
    let stack_top_virt = HHDM_OFFSET + (stack_ptr as u64) + (STACK_PAGES * PAGE_SIZE) as u64;
    let boot_info_virt = HHDM_OFFSET + boot_info_phys;

    let _ = writeln!(
        serial,
        "[zeld-boot] jumping to kernel entry=0x{:x} pml4=0x{:x} regions={}",
        kernel.entry_virt, pml4_phys, region_count
    );

    // SAFETY: `pml4_phys` maps identity low memory (for this trampoline), HHDM (for stack &
    // BootInfo), and the higher-half kernel image. Passing `boot_info_virt` in `rdi` matches
    // the SysV AMD64 `_start(boot_info: *const BootInfo)` signature, with `RSP % 16 == 8`.
    unsafe {
        core::arch::asm!(
            "cli",
            "mov cr3, rax",
            "mov rsp, rsi",
            "xor rbp, rbp",
            "push 0",
            "jmp rcx",
            in("rax") pml4_phys,
            in("rsi") stack_top_virt,
            in("rcx") kernel.entry_virt,
            in("rdi") boot_info_virt,
            options(noreturn)
        );
    }
}

fn alloc_low_pages(pages: usize) -> uefi::Result<*mut u8> {
    let ptr = boot::allocate_pages(
        AllocateType::MaxAddress(0xFFFF_FFFF),
        MemoryType::LOADER_DATA,
        pages,
    )?;
    // SAFETY: `ptr` is freshly allocated for `pages * PAGE_SIZE` bytes.
    unsafe {
        ptr.as_ptr().write_bytes(0, pages * PAGE_SIZE);
    }
    Ok(ptr.as_ptr())
}

fn load_kernel_elf(_serial: &mut SerialPort) -> uefi::Result<LoadedKernel> {
    let mut fs = boot::get_image_file_system(boot::image_handle())?;
    let mut root_dir = fs.open_volume()?;
    let handle = root_dir.open(KERNEL_ELF_PATH, FileMode::Read, FileAttribute::empty())?;
    let mut file = handle
        .into_regular_file()
        .ok_or_else(|| uefi::Error::from(Status::LOAD_ERROR))?;

    let mut info_buf = FileInfoBuffer([0u8; 512]);
    let file_info = file
        .get_info::<FileInfo>(&mut info_buf.0)
        .map_err(|_| uefi::Error::from(Status::LOAD_ERROR))?;
    let file_size = usize::try_from(file_info.file_size())
        .map_err(|_| uefi::Error::from(Status::LOAD_ERROR))?;
    if file_size == 0 {
        return Err(Status::LOAD_ERROR.into());
    }

    let file_pages = file_size.div_ceil(PAGE_SIZE);
    let file_ptr =
        boot::allocate_pages(AllocateType::AnyPages, MemoryType::LOADER_DATA, file_pages)?;

    // SAFETY: `file_ptr` is valid for `file_pages * PAGE_SIZE` bytes.
    let file_slice = unsafe { core::slice::from_raw_parts_mut(file_ptr.as_ptr(), file_size) };
    let mut read_total = 0usize;
    while read_total < file_size {
        let n = file.read(&mut file_slice[read_total..])?;
        if n == 0 {
            break;
        }
        read_total += n;
    }
    if read_total != file_size {
        // SAFETY: `file_ptr` was allocated above with `file_pages`.
        let _ = unsafe { boot::free_pages(file_ptr, file_pages) };
        return Err(Status::LOAD_ERROR.into());
    }

    let elf = Elf64Image::parse(file_slice).map_err(|_| uefi::Error::from(Status::LOAD_ERROR))?;
    let image_size =
        usize::try_from(elf.image_size()).map_err(|_| uefi::Error::from(Status::LOAD_ERROR))?;
    let kernel_pages = image_size.div_ceil(PAGE_SIZE);
    let kernel_ptr = boot::allocate_pages(
        AllocateType::MaxAddress(0xFFFF_FFFF),
        MemoryType::LOADER_DATA,
        kernel_pages,
    )?;

    // SAFETY: `kernel_ptr` is valid for `kernel_pages * PAGE_SIZE` bytes.
    let kernel_slice =
        unsafe { core::slice::from_raw_parts_mut(kernel_ptr.as_ptr(), kernel_pages * PAGE_SIZE) };
    kernel_slice.fill(0);

    let min_vaddr = elf.min_vaddr();
    for seg in elf.load_segments() {
        let dest_offset = (seg.vaddr - min_vaddr) as usize;
        let src = elf.segment_bytes(seg);
        kernel_slice[dest_offset..dest_offset + src.len()].copy_from_slice(src);
    }

    let loaded = LoadedKernel {
        entry_virt: elf.entry(),
        min_vaddr,
        image_size: (kernel_pages * PAGE_SIZE) as u64,
        phys_base: kernel_ptr.as_ptr() as u64,
    };

    // SAFETY: `file_ptr` is no longer needed once segments are copied into `kernel_slice`.
    let _ = unsafe { boot::free_pages(file_ptr, file_pages) };

    Ok(loaded)
}

fn find_rsdp_phys() -> u64 {
    system::with_config_table(|entries| {
        let mut acpi1 = 0u64;
        for entry in entries {
            if entry.guid == ConfigTableEntry::ACPI2_GUID {
                return entry.address as u64;
            }
            if entry.guid == ConfigTableEntry::ACPI_GUID {
                acpi1 = entry.address as u64;
            }
        }
        acpi1
    })
}

/// Marks the physical kernel image range as `KernelAndModules`, splitting any
/// overlapping descriptor. Expands in place from the end of the array so no
/// source descriptor is overwritten before it is read.
fn mark_kernel_regions(
    regions: &mut [MemoryRegion],
    count: usize,
    kernel_start: u64,
    kernel_len: u64,
) -> usize {
    let Some(kernel_end) = kernel_start.checked_add(kernel_len) else {
        return count;
    };
    let mut extras = 0usize;
    for r in &regions[..count] {
        let Some(end) = r.end() else { continue };
        if r.start < kernel_end && end > kernel_start {
            extras += usize::from(r.start < kernel_start) + usize::from(end > kernel_end);
        }
    }
    if extras == 0 {
        return count;
    }
    let new_count = count + extras;
    if new_count > regions.len() {
        return count;
    }

    let mut out = new_count;
    for i in (0..count).rev() {
        let r = regions[i];
        let Some(end) = r.end() else {
            out -= 1;
            regions[out] = r;
            continue;
        };
        if r.start >= kernel_end || end <= kernel_start {
            out -= 1;
            regions[out] = r;
            continue;
        }
        if end > kernel_end {
            out -= 1;
            regions[out] = MemoryRegion::new(kernel_end, end - kernel_end, r.kind);
        }
        let piece_start = r.start.max(kernel_start);
        let piece_end = end.min(kernel_end);
        out -= 1;
        regions[out] = MemoryRegion::new(
            piece_start,
            piece_end - piece_start,
            MemoryRegionKind::KernelAndModules,
        );
        if r.start < kernel_start {
            out -= 1;
            regions[out] = MemoryRegion::new(r.start, kernel_start - r.start, r.kind);
        }
    }
    new_count
}

fn classify_uefi_memory(ty: MemoryType) -> MemoryRegionKind {
    match ty {
        MemoryType::CONVENTIONAL => MemoryRegionKind::Usable,
        MemoryType::LOADER_CODE
        | MemoryType::LOADER_DATA
        | MemoryType::BOOT_SERVICES_CODE
        | MemoryType::BOOT_SERVICES_DATA => MemoryRegionKind::BootloaderReclaimable,
        MemoryType::ACPI_RECLAIM => MemoryRegionKind::AcpiReclaimable,
        MemoryType::ACPI_NON_VOLATILE => MemoryRegionKind::AcpiNvs,
        MemoryType::UNUSABLE => MemoryRegionKind::Unusable,
        _ => MemoryRegionKind::Reserved,
    }
}

fn init_gop_and_render(serial: &mut SerialPort) -> uefi::Result<Option<FramebufferInfo>> {
    let gop_handle = boot::get_handle_for_protocol::<GraphicsOutput>()?;
    let mut gop = boot::open_protocol_exclusive::<GraphicsOutput>(gop_handle)?;

    // Prefer 1280x720 (16:9, fits standard laptop screens with window chrome) or largest <= 1280x720.
    let best_mode = gop
        .modes()
        .filter(|m| {
            let info = m.info();
            let (w, h) = info.resolution();
            matches!(
                info.pixel_format(),
                GopPixelFormat::Rgb | GopPixelFormat::Bgr | GopPixelFormat::Bitmask
            ) && w <= 1280
                && h <= 720
        })
        .max_by_key(|m| {
            let (w, h) = m.info().resolution();
            (usize::from(w == 1280 && h == 720), w * h)
        });
    if let Some(mode) = best_mode {
        let _ = gop.set_mode(&mode);
    }

    let mode_info = gop.current_mode_info();
    let (width, height) = mode_info.resolution();
    let stride = mode_info.stride();
    let _ = writeln!(
        serial,
        "[zeld-boot] GOP mode {width}x{height} stride={stride} fmt={:?}",
        mode_info.pixel_format()
    );

    match mode_info.pixel_format() {
        GopPixelFormat::BltOnly => {
            let mut blt_sink = BltFramebuffer {
                gop: &mut gop,
                width,
                height,
            };
            render_boot_screen(&mut blt_sink);
            Ok(None)
        }
        GopPixelFormat::Rgb | GopPixelFormat::Bgr | GopPixelFormat::Bitmask => {
            let (format, bitmask) = match mode_info.pixel_format() {
                GopPixelFormat::Rgb => (PixelFormat::Rgb, PixelBitmask::default()),
                GopPixelFormat::Bgr => (PixelFormat::Bgr, PixelBitmask::default()),
                GopPixelFormat::Bitmask => {
                    let raw = mode_info.pixel_bitmask().unwrap_or_default();
                    (
                        PixelFormat::Bitmask,
                        PixelBitmask {
                            red: raw.red,
                            green: raw.green,
                            blue: raw.blue,
                            reserved: raw.reserved,
                        },
                    )
                }
                GopPixelFormat::BltOnly => unreachable!(),
            };

            let mut fb = gop.frame_buffer();
            let info = FramebufferInfo {
                addr: fb.as_mut_ptr() as u64,
                size: fb.size() as u64,
                width: width as u64,
                height: height as u64,
                stride: stride as u64,
                format,
                bitmask,
                _reserved: 0,
            };
            // SAFETY: UEFI GOP guarantees the framebuffer pointer and byte size
            // remain valid while boot services are active and no mode change occurs.
            if let Some(mut linear) = unsafe { LinearFramebuffer::from_info(info) } {
                render_boot_screen(&mut linear);
                Ok(Some(info))
            } else {
                let mut blt_sink = BltFramebuffer {
                    gop: &mut gop,
                    width,
                    height,
                };
                render_boot_screen(&mut blt_sink);
                Ok(None)
            }
        }
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    let mut serial = SerialPort::new(COM1_PORT);
    serial.init();
    let _ = writeln!(serial, "[zeld-boot] PANIC: {info}");
    loop {
        // SAFETY: `hlt` idles the processor until the next interrupt.
        unsafe {
            core::arch::asm!("hlt", options(nomem, nostack, preserves_flags));
        }
    }
}
