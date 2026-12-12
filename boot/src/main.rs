//! Zeld OS UEFI bootloader (`zeld-boot`).

#![no_std]
#![no_main]

use core::fmt::Write as _;
use core::panic::PanicInfo;
use core::time::Duration;
use uefi::prelude::*;
use uefi::proto::console::gop::{BltOp, BltPixel, GraphicsOutput, PixelFormat as GopPixelFormat};
use zeld_abi::{FramebufferInfo, PixelBitmask, PixelFormat};
use zeld_boot::graphics::{LinearFramebuffer, PixelSink, RgbColor, render_boot_screen};
use zeld_boot::serial::{COM1_PORT, SerialPort};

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

    if let Err(err) = init_gop_and_render(&mut serial) {
        let _ = writeln!(serial, "[zeld-boot] GOP render failed: {err:?}");
        return Status::LOAD_ERROR;
    }

    // Signal successful UEFI initialization and framebuffer rendering for automated tests.
    serial.write_str_crlf("ZELD_OK\n");

    // Keep the logo displayed on screen while waiting cleanly under UEFI boot services.
    loop {
        boot::stall(Duration::from_millis(500));
    }
}

fn init_gop_and_render(serial: &mut SerialPort) -> uefi::Result<()> {
    let gop_handle = boot::get_handle_for_protocol::<GraphicsOutput>()?;
    let mut gop = boot::open_protocol_exclusive::<GraphicsOutput>(gop_handle)?;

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
                size: fb.size(),
                width,
                height,
                stride,
                format,
                bitmask,
            };
            // SAFETY: UEFI GOP guarantees the framebuffer pointer and byte size
            // remain valid while boot services are active and no mode change occurs.
            if let Some(mut linear) = unsafe { LinearFramebuffer::from_info(info) } {
                render_boot_screen(&mut linear);
            } else {
                let mut blt_sink = BltFramebuffer {
                    gop: &mut gop,
                    width,
                    height,
                };
                render_boot_screen(&mut blt_sink);
            }
        }
    }

    Ok(())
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
