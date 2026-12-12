//! x86_64 COM1 (`0x3F8`) UART driver for reliable early boot diagnostics.

use core::fmt;

/// I/O base port of PC COM1 UART.
pub const COM1_PORT: u16 = 0x3F8;

const MAX_TX_WAIT_SPINS: usize = 100_000;

/// Simple polling UART serial port writer.
pub struct SerialPort {
    base: u16,
}

impl SerialPort {
    /// Creates a [`SerialPort`] targeting `base` (typically [`COM1_PORT`]).
    #[must_use]
    pub const fn new(base: u16) -> Self {
        Self { base }
    }

    /// Initializes the 16550 UART to 115200 baud, 8N1, FIFO enabled.
    pub fn init(&self) {
        self.outb(1, 0x00); // Disable interrupts
        self.outb(3, 0x80); // Enable DLAB
        self.outb(0, 0x01); // Divisor low (115200 baud)
        self.outb(1, 0x00); // Divisor high
        self.outb(3, 0x03); // 8 bits, no parity, 1 stop bit
        self.outb(2, 0xC7); // Enable FIFO, clear, 14-byte threshold
        self.outb(4, 0x0B); // IRQs enabled, RTS/DSR set
    }

    /// Transmits a single byte, spinning briefly until the THR is empty.
    pub fn write_byte(&self, byte: u8) {
        for _ in 0..MAX_TX_WAIT_SPINS {
            if (self.inb(5) & 0x20) != 0 {
                break;
            }
            core::hint::spin_loop();
        }
        self.outb(0, byte);
    }

    /// Writes a UTF-8 string to the serial port, translating `\n` to `\r\n`.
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
        // SAFETY: Caller owns the x86 I/O UART port range `[base, base + 7]`.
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
        // SAFETY: Caller owns the x86 I/O UART port range `[base, base + 7]`.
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
