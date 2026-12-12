//! Asynchronous shared-memory IPC primitives for Zeld OS.

#![cfg_attr(not(test), no_std)]

/// Opaque capability handle passed across IPC endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct CapId(pub u64);

/// Header for fixed-slot asynchronous IPC messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct MessageHeader {
    pub sender: CapId,
    pub opcode: u32,
    pub flags: u32,
    pub payload_len: u32,
    pub sequence: u64,
}

impl MessageHeader {
    /// Creates a new IPC message header.
    #[must_use]
    pub const fn new(sender: CapId, opcode: u32, payload_len: u32, sequence: u64) -> Self {
        Self {
            sender,
            opcode,
            flags: 0,
            payload_len,
            sequence,
        }
    }
}

/// Errors returned by ring-buffer IPC operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcError {
    /// Ring buffer has reached capacity.
    QueueFull,
    /// Ring buffer contains no unread messages.
    QueueEmpty,
    /// Payload exceeds slot size limit.
    PayloadTooLarge,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_header_preserves_fields() {
        let hdr = MessageHeader::new(CapId(7), 0x42, 128, 1);
        assert_eq!(hdr.sender, CapId(7));
        assert_eq!(hdr.opcode, 0x42);
        assert_eq!(hdr.payload_len, 128);
        assert_eq!(hdr.sequence, 1);
        assert_eq!(hdr.flags, 0);
    }
}
