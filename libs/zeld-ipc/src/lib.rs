//! Asynchronous shared-memory IPC primitives and syscall ABI for Zeld OS.

#![cfg_attr(not(test), no_std)]

/// Software interrupt vector invoked from Ring 3 for kernel syscalls.
pub const SYSCALL_INT_VECTOR: u8 = 0x80;

/// Maximum fixed inline payload size carried by an [`IpcMessage`].
pub const IPC_PAYLOAD_MAX: usize = 64;

/// Syscall numbers passed in `RAX` when invoking `int 0x80`.
pub const SYS_EXIT: u64 = 0;
pub const SYS_YIELD: u64 = 1;
pub const SYS_IPC_SEND: u64 = 2;
pub const SYS_IPC_RECV: u64 = 3;
pub const SYS_GETPID: u64 = 4;
pub const SYS_LOG: u64 = 5;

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

/// Fixed-slot asynchronous IPC message transferred between endpoints and Ring 3.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(C)]
pub struct IpcMessage {
    pub header: MessageHeader,
    pub data: [u8; IPC_PAYLOAD_MAX],
}

impl IpcMessage {
    /// Creates a zeroed empty message.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            header: MessageHeader::new(CapId(0), 0, 0, 0),
            data: [0; IPC_PAYLOAD_MAX],
        }
    }

    /// Creates a message from `payload` (erroring if `payload.len() > IPC_PAYLOAD_MAX`).
    pub fn from_slice(
        sender: CapId,
        opcode: u32,
        sequence: u64,
        payload: &[u8],
    ) -> Result<Self, IpcError> {
        if payload.len() > IPC_PAYLOAD_MAX {
            return Err(IpcError::PayloadTooLarge);
        }
        let mut msg = Self {
            header: MessageHeader::new(sender, opcode, payload.len() as u32, sequence),
            data: [0; IPC_PAYLOAD_MAX],
        };
        msg.data[..payload.len()].copy_from_slice(payload);
        Ok(msg)
    }

    /// Returns the valid payload slice within `self.data`.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        let len = (self.header.payload_len as usize).min(IPC_PAYLOAD_MAX);
        &self.data[..len]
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

/// Fixed-capacity heap-free FIFO ring buffer of [`IpcMessage`] slots.
pub struct RingChannel<const N: usize> {
    slots: [IpcMessage; N],
    head: usize,
    tail: usize,
    len: usize,
}

impl<const N: usize> RingChannel<N> {
    /// Creates an empty ring channel.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            slots: [IpcMessage::empty(); N],
            head: 0,
            tail: 0,
            len: 0,
        }
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.len
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[must_use]
    pub const fn is_full(&self) -> bool {
        self.len == N
    }

    /// Enqueues `msg` at the tail or returns [`IpcError::QueueFull`].
    pub fn push(&mut self, msg: IpcMessage) -> Result<(), IpcError> {
        if N == 0 || self.len >= N {
            return Err(IpcError::QueueFull);
        }
        self.slots[self.tail] = msg;
        self.tail = (self.tail + 1) % N;
        self.len += 1;
        Ok(())
    }

    /// Pops the oldest message or returns [`IpcError::QueueEmpty`].
    pub fn pop(&mut self) -> Result<IpcMessage, IpcError> {
        if self.len == 0 {
            return Err(IpcError::QueueEmpty);
        }
        let msg = self.slots[self.head];
        self.head = (self.head + 1) % N;
        self.len -= 1;
        Ok(msg)
    }
}

impl<const N: usize> Default for RingChannel<N> {
    fn default() -> Self {
        Self::new()
    }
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

    #[test]
    fn ring_channel_fifo_and_bounds_work() {
        let mut ch = RingChannel::<2>::new();
        assert!(ch.is_empty());
        assert_eq!(ch.pop(), Err(IpcError::QueueEmpty));

        let m1 = IpcMessage::from_slice(CapId(1), 10, 1, b"hello").unwrap();
        let m2 = IpcMessage::from_slice(CapId(2), 20, 2, b"zeld").unwrap();
        assert!(ch.push(m1).is_ok());
        assert!(ch.push(m2).is_ok());
        assert!(ch.is_full());
        assert_eq!(ch.push(m1), Err(IpcError::QueueFull));

        let r1 = ch.pop().unwrap();
        assert_eq!(r1.header.opcode, 10);
        assert_eq!(r1.payload(), b"hello");

        let r2 = ch.pop().unwrap();
        assert_eq!(r2.header.opcode, 20);
        assert_eq!(r2.payload(), b"zeld");
        assert!(ch.is_empty());

        let too_big = [0u8; IPC_PAYLOAD_MAX + 1];
        assert_eq!(
            IpcMessage::from_slice(CapId(1), 1, 1, &too_big),
            Err(IpcError::PayloadTooLarge)
        );
    }
}
