//! Clean-room DP8390/NE2000 ISA Ethernet driver (polled PIO, no IRQ handler).
//!
//! Supports the Bochs/QEMU-compatible NE2000 at `0x300` with a 16-bit data port.
//! Transmit and receive both use the NIC's remote DMA engine.

use crate::arch::io::{inb, outb, outw};
use crate::net::{ETH_ALEN, NetError};
use crate::sync::IrqSpinLock;

const IO_BASE: u16 = 0x300;
const DATA: u16 = IO_BASE + 0x10;

const CR: u16 = IO_BASE;
const PSTART: u16 = IO_BASE + 0x01;
const PSTOP: u16 = IO_BASE + 0x02;
const BNRY: u16 = IO_BASE + 0x03;
const TPSR: u16 = IO_BASE + 0x04;
const TBCR0: u16 = IO_BASE + 0x05;
const TBCR1: u16 = IO_BASE + 0x06;
const ISR: u16 = IO_BASE + 0x07;
const RSAR0: u16 = IO_BASE + 0x08;
const RSAR1: u16 = IO_BASE + 0x09;
const RBCR0: u16 = IO_BASE + 0x0A;
const RBCR1: u16 = IO_BASE + 0x0B;
const RCR: u16 = IO_BASE + 0x0C;
const TCR: u16 = IO_BASE + 0x0D;
const DCR: u16 = IO_BASE + 0x0E;
const IMR: u16 = IO_BASE + 0x0F;
const CURR: u16 = IO_BASE + 0x07;

const CR_STP: u8 = 0x01;
const CR_STA: u8 = 0x02;
const CR_TXP: u8 = 0x04;
const CR_RD0: u8 = 0x08;
const CR_RD1: u8 = 0x10;
const CR_NODMA: u8 = 0x20;
const CR_PS0: u8 = 0x40;

const ISR_RST: u8 = 0x80;
const TSR_PTX: u8 = 0x01;

/// Ring buffer page layout inside the 16 KiB NIC RAM.
const RX_START: u8 = 0x46;
const RX_STOP: u8 = 0x80;
const TX_PAGE: u8 = 0x40;

/// MAC address programmed into the Bochs NE2000 configuration.
pub const MAC: [u8; ETH_ALEN] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

struct Ne2kState {
    initialized: bool,
    tx_packets: u64,
    rx_packets: u64,
}

static STATE: IrqSpinLock<Ne2kState> = IrqSpinLock::new(Ne2kState {
    initialized: false,
    tx_packets: 0,
    rx_packets: 0,
});

fn reset_and_wait() -> Result<(), NetError> {
    // SAFETY: NE2000 I/O ports are standard ISA device registers.
    unsafe {
        let _ = inb(ISR);
        outb(CR, CR_STP | CR_NODMA);
        for _ in 0..200_000 {
            if inb(ISR) & ISR_RST != 0 {
                break;
            }
            core::hint::spin_loop();
        }
        if inb(ISR) & ISR_RST == 0 {
            return Err(NetError::NoDevice);
        }
        outb(ISR, 0xFF);
    }
    Ok(())
}

fn read_cr() -> u8 {
    // SAFETY: NE2000 command register is readable.
    unsafe { inb(CR) }
}

fn remote_read(addr: u16, out: &mut [u8]) {
    // SAFETY: NE2000 remote DMA registers and data port are device registers.
    unsafe {
        outb(ISR, 0x40);
        outb(RBCR0, out.len() as u8);
        outb(RBCR1, (out.len() >> 8) as u8);
        outb(RSAR0, addr as u8);
        outb(RSAR1, (addr >> 8) as u8);
        outb(CR, CR_STA | CR_RD0);
    }
    let mut i = 0;
    while i + 1 < out.len() {
        // SAFETY: Remote DMA read is active.
        let word = unsafe { crate::arch::io::inw(DATA) };
        out[i] = word as u8;
        out[i + 1] = (word >> 8) as u8;
        i += 2;
    }
    if i < out.len() {
        // SAFETY: One trailing byte is still pending.
        out[i] = unsafe { crate::arch::io::inw(DATA) } as u8;
    }
    // SAFETY: End remote DMA.
    unsafe { outb(CR, CR_STA | CR_NODMA) };
}

fn remote_write(addr: u16, data: &[u8]) {
    // SAFETY: NE2000 remote DMA registers and data port are device registers.
    unsafe {
        outb(ISR, 0x40);
        outb(RBCR0, data.len() as u8);
        outb(RBCR1, (data.len() >> 8) as u8);
        outb(RSAR0, addr as u8);
        outb(RSAR1, (addr >> 8) as u8);
        outb(CR, CR_STA | CR_RD1);
    }
    let mut i = 0;
    while i + 1 < data.len() {
        let word = u16::from(data[i]) | (u16::from(data[i + 1]) << 8);
        // SAFETY: Remote DMA write is active.
        unsafe { outw(DATA, word) };
        i += 2;
    }
    if i < data.len() {
        // SAFETY: Pad the odd trailing byte.
        unsafe { outw(DATA, u16::from(data[i])) };
    }
    // SAFETY: End remote DMA.
    unsafe { outb(CR, CR_STA | CR_NODMA) };
}

fn read_page1(reg: u16) -> u8 {
    // SAFETY: NE2000 page register read.
    unsafe {
        outb(CR, CR_STA | CR_NODMA | CR_PS0);
        let value = inb(reg);
        outb(CR, CR_STA | CR_NODMA);
        value
    }
}

fn read_bnry() -> u8 {
    // SAFETY: NE2000 page-0 BNRY register.
    unsafe { inb(BNRY) }
}

fn set_bnry(value: u8) {
    // SAFETY: NE2000 page-0 BNRY register.
    unsafe { outb(BNRY, value) }
}

/// Initializes the NE2000 and installs the local MAC address filter.
pub fn init() -> Result<(), NetError> {
    reset_and_wait()?;

    // SAFETY: NE2000 page-0 configuration registers while the NIC is stopped.
    unsafe {
        outb(CR, CR_STP | CR_NODMA);
        outb(DCR, 0x49); // 16-bit word transfer, normal mode
        outb(RBCR0, 0);
        outb(RBCR1, 0);
        outb(RCR, 0x14); // accept broadcast + all unicast (slirp gate)
        outb(TCR, 0x02); // internal loopback during init
        outb(TPSR, TX_PAGE);
        outb(PSTART, RX_START);
        outb(PSTOP, RX_STOP);
        outb(BNRY, RX_START);
        outb(ISR, 0xFF);
        outb(IMR, 0x00);

        // Page 1: physical address filter + current receive page.
        outb(CR, CR_STP | CR_NODMA | CR_PS0);
        for (i, byte) in MAC.iter().enumerate() {
            outb(0x01 + i as u16, *byte);
        }
        outb(CURR, RX_START);

        outb(CR, CR_STA | CR_NODMA);
        outb(TCR, 0x00);
    }

    if read_cr() & CR_STP != 0 {
        return Err(NetError::NoDevice);
    }

    let mut state = STATE.lock();
    state.initialized = true;
    Ok(())
}

/// Returns whether the NE2000 is initialized.
pub fn is_ready() -> bool {
    STATE.lock().initialized
}

/// Transmits one Ethernet frame through NIC RAM page `0x40`.
pub fn send(frame: &[u8]) -> Result<(), NetError> {
    if frame.len() < 14 || frame.len() > 1514 {
        return Err(NetError::BadFrame);
    }
    if !is_ready() {
        return Err(NetError::NoDevice);
    }

    // Wait (best effort) for the previous transmit to complete; the first send
    // after reset has TSR.PTX clear and must not block.
    for _ in 0..1_000_000 {
        // SAFETY: NE2000 page-0 TSR register.
        if unsafe { inb(TPSR) } & TSR_PTX != 0 {
            break;
        }
        core::hint::spin_loop();
    }

    let padded = (frame.len().max(60) + 1) & !1;
    let mut buffer = [0u8; 1516];
    buffer[..frame.len()].copy_from_slice(frame);
    remote_write(u16::from(TX_PAGE) << 8, &buffer[..padded]);

    // SAFETY: Program transmit byte count and trigger TXP.
    unsafe {
        outb(TBCR0, padded as u8);
        outb(TBCR1, (padded >> 8) as u8);
        outb(ISR, 0xFF);
        outb(CR, CR_STA | CR_TXP | CR_NODMA);
    }

    STATE.lock().tx_packets += 1;
    Ok(())
}

/// Polls the RX ring and copies one frame into `out`; returns the frame length.
pub fn receive(out: &mut [u8]) -> Result<Option<usize>, NetError> {
    if !is_ready() {
        return Err(NetError::NoDevice);
    }

    let btry = read_bnry();
    let curr = read_page1(CURR);
    if btry == curr {
        return Ok(None);
    }

    let mut header = [0u8; 4];
    remote_read(u16::from(btry) << 8, &mut header);
    let status = header[0];
    let next = header[1];
    let len = usize::from(header[2]) | (usize::from(header[3]) << 8);

    if !(RX_START..RX_STOP).contains(&next) {
        // Desynchronized ring: reset to the current producer page.
        set_bnry(curr);
        return Ok(None);
    }

    if len < 18 || len > out.len() + 4 {
        set_bnry(if next == RX_START { RX_START } else { next });
        return Ok(None);
    }
    let payload_len = len - 4;
    if payload_len > out.len() {
        set_bnry(next);
        return Ok(None);
    }

    // Skip errored frames but always advance the consumer pointer.
    if status & 0x01 == 0 {
        set_bnry(next);
        return Ok(None);
    }

    let start = (u16::from(btry) << 8) + 4;
    let stop = u16::from(RX_STOP) << 8;
    let frame_len = payload_len.min(out.len());
    if start + frame_len as u16 <= stop {
        remote_read(start, &mut out[..frame_len]);
    } else {
        let first = (stop - start) as usize;
        remote_read(start, &mut out[..first]);
        if frame_len > first {
            remote_read(u16::from(RX_START) << 8, &mut out[first..frame_len]);
        }
    }

    set_bnry(if next == RX_START { RX_START } else { next });
    let mut state = STATE.lock();
    state.rx_packets += 1;
    Ok(Some(frame_len))
}

fn delay_ms(ms: u32) {
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    crate::arch::apic::pit_delay_ms(ms);
    #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
    {
        let _ = ms;
    }
}

/// Runs an internal-loopback self-test frame to validate the TX/RX ring path.
pub fn loopback_selftest() -> Result<bool, NetError> {
    // SAFETY: NE2000 page-0 TCR register.
    unsafe { outb(TCR, 0x02) };
    let mut frame = [0u8; 60];
    frame[0..6].copy_from_slice(&[0xFF; 6]);
    frame[6..12].copy_from_slice(&MAC);
    frame[12..14].copy_from_slice(&0x88B5u16.to_be_bytes());
    send(&frame)?;
    let mut buffer = [0u8; 1600];
    let mut seen = false;
    for _ in 0..200 {
        if let Some(_len) = receive(&mut buffer)? {
            seen = true;
            break;
        }
        delay_ms(1);
    }
    // SAFETY: Return the transceiver to normal mode.
    unsafe { outb(TCR, 0x00) };
    Ok(seen)
}

/// Returns `(tx_packets, rx_packets)` counters.
pub fn counters() -> (u64, u64) {
    let state = STATE.lock();
    (state.tx_packets, state.rx_packets)
}
