//! Bare-metal COM1 (`0x3F8`) UART serial port driver for `zeld-kernel`.

use core::fmt;

/// Standard PC COM1 I/O base port.
pub const COM1_PORT: u16 = 0x3F8;

const MAX_TX_WAIT_SPINS: usize = 100_000;

/// Polling 16550 UART serial port writer.
pub struct SerialPort {
    base: u16,
}

impl SerialPort {
    /// Creates a [`SerialPort`] targeting `base`.
    #[must_use]
    pub const fn new(base: u16) -> Self {
        Self { base }
    }

    /// Initializes the UART controller to 115200 baud, 8N1, FIFO enabled.
    pub fn init(&self) {
        self.outb(1, 0x00);
        self.outb(3, 0x80);
        self.outb(0, 0x01);
        self.outb(1, 0x00);
        self.outb(3, 0x03);
        self.outb(2, 0xC7);
        self.outb(4, 0x0B);
    }

    /// Writes a single byte once the transmit holding register is ready.
    pub fn write_byte(&self, byte: u8) {
        for _ in 0..MAX_TX_WAIT_SPINS {
            if (self.inb(5) & 0x20) != 0 {
                break;
            }
            core::hint::spin_loop();
        }
        self.outb(0, byte);
    }

    /// Writes a string, translating `\n` into `\r\n`.
    pub fn write_str_crlf(&self, s: &str) {
        for byte in s.bytes() {
            if byte == b'\n' {
                self.write_byte(b'\r');
            }
            self.write_byte(byte);
        }
    }

    #[inline]
    fn outb(&self, offset: u16, val: u8) {
        let port = self.base + offset;
        // SAFETY: Caller owns UART I/O ports `[base, base + 7]`.
        unsafe {
            core::arch::asm!(
                "out dx, al",
                in("dx") port,
                in("al") val,
                options(nomem, nostack, preserves_flags),
            );
        }
    }

    #[inline]
    fn inb(&self, offset: u16) -> u8 {
        let port = self.base + offset;
        let val: u8;
        // SAFETY: Caller owns UART I/O ports `[base, base + 7]`.
        unsafe {
            core::arch::asm!(
                "in al, dx",
                out("al") val,
                in("dx") port,
                options(nomem, nostack, preserves_flags),
            );
        }
        val
    }
}

impl fmt::Write for SerialPort {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.write_str_crlf(s);
        Ok(())
    }
}
