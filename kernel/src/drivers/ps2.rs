//! 8042 PS/2 keyboard and mouse driver with Set-1 scancode and 3-byte packet decoding.

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use crate::acpi::madt::MadtInfo;
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use crate::arch::apic;
#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use crate::arch::idt::{self, TrapFrame};
use crate::sync::IrqSpinLock;

/// IDT vector assigned to PS/2 keyboard IRQ1.
pub const PS2_KBD_VECTOR: u8 = 33;
/// IDT vector assigned to PS/2 mouse IRQ12.
pub const PS2_MOUSE_VECTOR: u8 = 44;

/// Decoded keyboard action emitted by [`ScancodeDecoder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEvent {
    Char(char),
    /// Ctrl + character chord (e.g. `Ctrl('t')`, `Ctrl('\t')`).
    Ctrl(char),
    Enter,
    Backspace,
    Escape,
    Tab,
}

/// Decoded relative pointer movement and button state from a PS/2 mouse packet.
///
/// `wheel` is the IntelliMouse Z delta (positive = away from the user). It is
/// zero for plain 3-byte mice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MouseEvent {
    pub dx: i16,
    pub dy: i16,
    pub wheel: i8,
    pub left: bool,
    pub right: bool,
    pub middle: bool,
}

/// Unified input event produced by the PS/2 controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    Key(KeyEvent),
    Mouse(MouseEvent),
}

/// Stateful AT/PS2 Set-1 scancode decoder with Shift and `0xE0` prefix tracking.
#[derive(Debug, Default)]
pub struct ScancodeDecoder {
    shift: bool,
    ctrl: bool,
    extended: bool,
}

impl ScancodeDecoder {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            shift: false,
            ctrl: false,
            extended: false,
        }
    }

    /// Feeds one raw byte from port `0x60` and returns a [`KeyEvent`] if a press maps to one.
    pub fn push_byte(&mut self, scancode: u8) -> Option<KeyEvent> {
        if scancode == 0xE0 {
            self.extended = true;
            return None;
        }
        if scancode == 0xE1 || scancode == 0xFA {
            self.extended = false;
            return None;
        }

        let is_release = (scancode & 0x80) != 0;
        let code = scancode & 0x7F;

        if self.extended {
            self.extended = false;
            if is_release {
                return None;
            }
            return match code {
                0x1C => Some(KeyEvent::Enter),
                0x35 => Some(KeyEvent::Char('/')),
                _ => None,
            };
        }

        // Left Shift (0x2A) or Right Shift (0x36).
        if code == 0x2A || code == 0x36 {
            self.shift = !is_release;
            return None;
        }
        // Left Ctrl (0x1D) or Right Ctrl (0xE0 0x1D handled above).
        if code == 0x1D {
            self.ctrl = !is_release;
            return None;
        }

        if is_release {
            return None;
        }

        match code {
            0x01 => Some(KeyEvent::Escape),
            0x0E => Some(KeyEvent::Backspace),
            0x0F => Some(if self.ctrl {
                KeyEvent::Ctrl('\t')
            } else {
                KeyEvent::Tab
            }),
            0x1C => Some(KeyEvent::Enter),
            _ => map_set1_char(code, self.shift).map(|ch| {
                if self.ctrl {
                    KeyEvent::Ctrl(ch.to_ascii_lowercase())
                } else {
                    KeyEvent::Char(ch)
                }
            }),
        }
    }
}

const fn map_set1_char(code: u8, shift: bool) -> Option<char> {
    let ch = match (code, shift) {
        (0x02, false) => '1',
        (0x02, true) => '!',
        (0x03, false) => '2',
        (0x03, true) => '@',
        (0x04, false) => '3',
        (0x04, true) => '#',
        (0x05, false) => '4',
        (0x05, true) => '$',
        (0x06, false) => '5',
        (0x06, true) => '%',
        (0x07, false) => '6',
        (0x07, true) => '^',
        (0x08, false) => '7',
        (0x08, true) => '&',
        (0x09, false) => '8',
        (0x09, true) => '*',
        (0x0A, false) => '9',
        (0x0A, true) => '(',
        (0x0B, false) => '0',
        (0x0B, true) => ')',
        (0x0C, false) => '-',
        (0x0C, true) => '_',
        (0x0D, false) => '=',
        (0x0D, true) => '+',
        (0x10, false) => 'q',
        (0x10, true) => 'Q',
        (0x11, false) => 'w',
        (0x11, true) => 'W',
        (0x12, false) => 'e',
        (0x12, true) => 'E',
        (0x13, false) => 'r',
        (0x13, true) => 'R',
        (0x14, false) => 't',
        (0x14, true) => 'T',
        (0x15, false) => 'y',
        (0x15, true) => 'Y',
        (0x16, false) => 'u',
        (0x16, true) => 'U',
        (0x17, false) => 'i',
        (0x17, true) => 'I',
        (0x18, false) => 'o',
        (0x18, true) => 'O',
        (0x19, false) => 'p',
        (0x19, true) => 'P',
        (0x1A, false) => '[',
        (0x1A, true) => '{',
        (0x1B, false) => ']',
        (0x1B, true) => '}',
        (0x1E, false) => 'a',
        (0x1E, true) => 'A',
        (0x1F, false) => 's',
        (0x1F, true) => 'S',
        (0x20, false) => 'd',
        (0x20, true) => 'D',
        (0x21, false) => 'f',
        (0x21, true) => 'F',
        (0x22, false) => 'g',
        (0x22, true) => 'G',
        (0x23, false) => 'h',
        (0x23, true) => 'H',
        (0x24, false) => 'j',
        (0x24, true) => 'J',
        (0x25, false) => 'k',
        (0x25, true) => 'K',
        (0x26, false) => 'l',
        (0x26, true) => 'L',
        (0x27, false) => ';',
        (0x27, true) => ':',
        (0x28, false) => '\'',
        (0x28, true) => '"',
        (0x29, false) => '`',
        (0x29, true) => '~',
        (0x2B, false) => '\\',
        (0x2B, true) => '|',
        (0x2C, false) => 'z',
        (0x2C, true) => 'Z',
        (0x2D, false) => 'x',
        (0x2D, true) => 'X',
        (0x2E, false) => 'c',
        (0x2E, true) => 'C',
        (0x2F, false) => 'v',
        (0x2F, true) => 'V',
        (0x30, false) => 'b',
        (0x30, true) => 'B',
        (0x31, false) => 'n',
        (0x31, true) => 'N',
        (0x32, false) => 'm',
        (0x32, true) => 'M',
        (0x33, false) => ',',
        (0x33, true) => '<',
        (0x34, false) => '.',
        (0x34, true) => '>',
        (0x35, false) => '/',
        (0x35, true) => '?',
        (0x39, _) => ' ',
        _ => return None,
    };
    Some(ch)
}

/// Stateful PS/2 mouse packet decoder with byte-0 sync-bit validation.
///
/// Plain mice send 3-byte packets; IntelliMouse-compatible devices send a
/// fourth byte carrying the Z (wheel) delta.
#[derive(Debug, Default)]
pub struct MousePacketDecoder {
    buf: [u8; 4],
    idx: usize,
    packet_len: usize,
}

impl MousePacketDecoder {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            buf: [0; 4],
            idx: 0,
            packet_len: 3,
        }
    }

    /// Selects 3-byte or 4-byte (IntelliMouse) packet decoding.
    pub fn set_wheel_mode(&mut self, enabled: bool) {
        self.packet_len = if enabled { 4 } else { 3 };
        self.idx = 0;
    }

    /// Feeds one raw byte from the auxiliary PS/2 channel and emits a [`MouseEvent`]
    /// once a full synchronized packet has arrived.
    pub fn push_byte(&mut self, byte: u8) -> Option<MouseEvent> {
        if self.idx == 0 {
            // Byte 0 always has bit 3 set; discard desynchronized bytes (such as 0xFA ACK).
            if (byte & 0x08) == 0 {
                return None;
            }
            self.buf[0] = byte;
            self.idx = 1;
            return None;
        }

        self.buf[self.idx] = byte;
        self.idx += 1;
        if self.idx < self.packet_len {
            return None;
        }
        self.idx = 0;

        let flags = self.buf[0];
        // Ignore overflow packets to avoid wild cursor jumps.
        if (flags & 0xC0) != 0 {
            return None;
        }

        let dx = i16::from(self.buf[1] as i8);
        let raw_dy = i16::from(self.buf[2] as i8);
        // IntelliMouse Z is a signed 4-bit value in the low nibble.
        let wheel = if self.packet_len == 4 {
            let z = self.buf[3] & 0x0F;
            if z >= 8 { z as i8 - 16 } else { z as i8 }
        } else {
            0
        };
        Some(MouseEvent {
            dx,
            dy: -raw_dy,
            wheel,
            left: (flags & 0x01) != 0,
            right: (flags & 0x02) != 0,
            middle: (flags & 0x04) != 0,
        })
    }
}

const QUEUE_CAP: usize = 128;

struct RingQueue {
    buf: [Option<InputEvent>; QUEUE_CAP],
    head: usize,
    #[cfg_attr(not(all(target_arch = "x86_64", target_os = "none")), allow(dead_code))]
    tail: usize,
    len: usize,
}

impl RingQueue {
    const fn new() -> Self {
        Self {
            buf: [None; QUEUE_CAP],
            head: 0,
            tail: 0,
            len: 0,
        }
    }

    #[cfg_attr(not(all(target_arch = "x86_64", target_os = "none")), allow(dead_code))]
    fn push(&mut self, ev: InputEvent) {
        if self.len == QUEUE_CAP {
            self.head = (self.head + 1) % QUEUE_CAP;
            self.len -= 1;
        }
        self.buf[self.tail] = Some(ev);
        self.tail = (self.tail + 1) % QUEUE_CAP;
        self.len += 1;
    }

    fn pop(&mut self) -> Option<InputEvent> {
        if self.len == 0 {
            return None;
        }
        let ev = self.buf[self.head].take();
        self.head = (self.head + 1) % QUEUE_CAP;
        self.len -= 1;
        ev
    }
}

struct Ps2State {
    #[cfg_attr(not(all(target_arch = "x86_64", target_os = "none")), allow(dead_code))]
    kbd: ScancodeDecoder,
    #[cfg_attr(not(all(target_arch = "x86_64", target_os = "none")), allow(dead_code))]
    mouse: MousePacketDecoder,
    queue: RingQueue,
}

impl Ps2State {
    const fn new() -> Self {
        Self {
            kbd: ScancodeDecoder::new(),
            mouse: MousePacketDecoder::new(),
            queue: RingQueue::new(),
        }
    }
}

static PS2_STATE: IrqSpinLock<Ps2State> = IrqSpinLock::new(Ps2State::new());

/// Pops the oldest pending [`InputEvent`], if any.
pub fn pop_event() -> Option<InputEvent> {
    PS2_STATE.lock().queue.pop()
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
mod native {
    use super::*;

    const PORT_DATA: u16 = 0x60;
    const PORT_STATUS_CMD: u16 = 0x64;

    const STATUS_OUT_FULL: u8 = 1 << 0;
    const STATUS_IN_FULL: u8 = 1 << 1;
    const STATUS_AUX_DATA: u8 = 1 << 5;

    /// Initializes the 8042 PS/2 keyboard and mouse controller and routes IRQ1/IRQ12 via I/O APIC.
    pub fn init(madt: &MadtInfo, bsp_apic_id: u32) {
        {
            let mut _guard = PS2_STATE.lock();
            drain_output();

            // Enable auxiliary (mouse) port.
            write_cmd(0xA8);

            // Enable IRQ1 (bit 0) and IRQ12 (bit 1), clear clock disable bits (4 & 5).
            write_cmd(0x20);
            let mut config = read_data_timeout().unwrap_or(0x47);
            config |= 0x03;
            config &= !0x30;
            write_cmd(0x60);
            write_data(config);

            // Reset mouse to defaults, then tune for a high-resolution desktop:
            // 1:1 scaling, 8 counts/mm, 200 Hz sampling.
            mouse_cmd(0xF6);
            mouse_cmd(0xE6);
            mouse_cmd_arg(0xE8, 0x03);
            mouse_cmd_arg(0xF3, 200);

            // Enable the IntelliMouse wheel extension (magic sample-rate
            // sequence: 200, 100, 80) and detect the reported device ID.
            mouse_cmd_arg(0xF3, 200);
            mouse_cmd_arg(0xF3, 100);
            mouse_cmd_arg(0xF3, 80);
            mouse_cmd(0xF2);
            let device_id = read_data_timeout().unwrap_or(0);
            _guard
                .mouse
                .set_wheel_mode(device_id == 3 || device_id == 4);
            mouse_cmd_arg(0xF3, 200);
            mouse_cmd(0xF4);

            // Enable keyboard scanning.
            write_data(0xF4);
            let _ = read_data_timeout();

            drain_output();
        }

        idt::register_trap_handler(PS2_KBD_VECTOR, on_kbd_irq);
        idt::register_trap_handler(PS2_MOUSE_VECTOR, on_mouse_irq);

        let (kbd_gsi, kbd_active_low, kbd_level) = resolve_isa_irq(madt, 1);
        let (mouse_gsi, mouse_active_low, mouse_level) = resolve_isa_irq(madt, 12);
        let dest = bsp_apic_id as u8;
        let _ = apic::route_ioapic_irq(kbd_gsi, PS2_KBD_VECTOR, dest, kbd_active_low, kbd_level);
        let _ = apic::route_ioapic_irq(
            mouse_gsi,
            PS2_MOUSE_VECTOR,
            dest,
            mouse_active_low,
            mouse_level,
        );
    }

    /// Drains any pending bytes currently sitting in the 8042 output buffer.
    pub fn poll_hardware() {
        let mut state = PS2_STATE.lock();
        for _ in 0..256 {
            // SAFETY: Reading 8042 status port `0x64` is side-effect free.
            let status = unsafe { inb(PORT_STATUS_CMD) };
            if (status & STATUS_OUT_FULL) == 0 {
                break;
            }
            // SAFETY: Output buffer is full; reading port `0x60` fetches the byte.
            let byte = unsafe { inb(PORT_DATA) };
            if (status & STATUS_AUX_DATA) != 0 {
                if let Some(ev) = state.mouse.push_byte(byte) {
                    state.queue.push(InputEvent::Mouse(ev));
                }
            } else if let Some(ev) = state.kbd.push_byte(byte) {
                state.queue.push(InputEvent::Key(ev));
            }
        }
    }

    fn on_kbd_irq(frame: &mut TrapFrame) -> u64 {
        poll_hardware();
        apic::send_eoi();
        core::ptr::from_mut(frame) as u64
    }

    fn on_mouse_irq(frame: &mut TrapFrame) -> u64 {
        poll_hardware();
        apic::send_eoi();
        core::ptr::from_mut(frame) as u64
    }

    fn resolve_isa_irq(madt: &MadtInfo, irq: u8) -> (u32, bool, bool) {
        for iso in &madt.overrides {
            if iso.source_irq == irq {
                return (iso.gsi, iso.active_low, iso.level_triggered);
            }
        }
        (u32::from(irq), false, false)
    }

    fn wait_input_clear() {
        for _ in 0..100_000 {
            // SAFETY: Reading 8042 status port `0x64`.
            if unsafe { inb(PORT_STATUS_CMD) } & STATUS_IN_FULL == 0 {
                return;
            }
            core::hint::spin_loop();
        }
    }

    fn read_data_timeout() -> Option<u8> {
        for _ in 0..100_000 {
            // SAFETY: Reading 8042 status port `0x64`.
            if unsafe { inb(PORT_STATUS_CMD) } & STATUS_OUT_FULL != 0 {
                // SAFETY: Output buffer ready; reading port `0x60`.
                return Some(unsafe { inb(PORT_DATA) });
            }
            core::hint::spin_loop();
        }
        None
    }

    fn drain_output() {
        for _ in 0..64 {
            // SAFETY: Reading 8042 status port `0x64`.
            if unsafe { inb(PORT_STATUS_CMD) } & STATUS_OUT_FULL == 0 {
                break;
            }
            // SAFETY: Draining stale 8042 data byte.
            let _ = unsafe { inb(PORT_DATA) };
        }
    }

    fn write_cmd(cmd: u8) {
        wait_input_clear();
        // SAFETY: Writing 8042 controller command to `0x64`.
        unsafe { outb(PORT_STATUS_CMD, cmd) };
    }

    fn write_data(data: u8) {
        wait_input_clear();
        // SAFETY: Writing 8042 data byte to `0x60`.
        unsafe { outb(PORT_DATA, data) };
    }

    fn mouse_cmd(cmd: u8) {
        write_cmd(0xD4);
        write_data(cmd);
        let _ = read_data_timeout();
    }

    fn mouse_cmd_arg(cmd: u8, arg: u8) {
        write_cmd(0xD4);
        write_data(cmd);
        let _ = read_data_timeout();
        write_cmd(0xD4);
        write_data(arg);
        let _ = read_data_timeout();
    }

    #[inline]
    unsafe fn inb(port: u16) -> u8 {
        let val: u8;
        // SAFETY: Caller ensures `port` is a valid I/O port.
        unsafe {
            core::arch::asm!("in al, dx", in("dx") port, out("al") val, options(nomem, nostack, preserves_flags));
        }
        val
    }

    #[inline]
    unsafe fn outb(port: u16, val: u8) {
        // SAFETY: Caller ensures `port` is a valid I/O port.
        unsafe {
            core::arch::asm!("out dx, al", in("dx") port, in("al") val, options(nomem, nostack, preserves_flags));
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
pub use native::{init, poll_hardware};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_set1_scancodes_with_shift_and_controls() {
        let mut dec = ScancodeDecoder::new();
        assert_eq!(dec.push_byte(0x23), Some(KeyEvent::Char('h')));
        assert_eq!(dec.push_byte(0xA3), None); // release ignored
        assert_eq!(dec.push_byte(0x2A), None); // left shift down
        assert_eq!(dec.push_byte(0x23), Some(KeyEvent::Char('H')));
        assert_eq!(dec.push_byte(0x02), Some(KeyEvent::Char('!')));
        assert_eq!(dec.push_byte(0xAA), None); // left shift up (and/or 0xAA reset)
        assert_eq!(dec.push_byte(0x1C), Some(KeyEvent::Enter));
        assert_eq!(dec.push_byte(0x0E), Some(KeyEvent::Backspace));
        assert_eq!(dec.push_byte(0x01), Some(KeyEvent::Escape));
    }

    #[test]
    fn decodes_three_byte_mouse_packets_and_resyncs() {
        let mut dec = MousePacketDecoder::new();
        // Desync byte (bit 3 == 0) must be skipped before packet sync.
        assert_eq!(dec.push_byte(0x04), None);
        // Valid packet: bit3=1 | left=1 (0x09), dx=+5, dy=+3 (up -> screen dy=-3).
        assert_eq!(dec.push_byte(0x09), None);
        assert_eq!(dec.push_byte(5), None);
        assert_eq!(
            dec.push_byte(3),
            Some(MouseEvent {
                dx: 5,
                dy: -3,
                wheel: 0,
                left: true,
                right: false,
                middle: false,
            })
        );
    }

    #[test]
    fn decodes_intellimouse_wheel_packets() {
        let mut dec = MousePacketDecoder::new();
        dec.set_wheel_mode(true);
        assert_eq!(dec.push_byte(0x08), None);
        assert_eq!(dec.push_byte(1), None);
        assert_eq!(dec.push_byte(0), None);
        // Z = 0xF (wheel down one notch, signed 4-bit -1).
        assert_eq!(
            dec.push_byte(0x0F),
            Some(MouseEvent {
                dx: 1,
                dy: 0,
                wheel: -1,
                left: false,
                right: false,
                middle: false,
            })
        );
    }
}
