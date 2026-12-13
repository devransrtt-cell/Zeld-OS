//! Capability-based asynchronous IPC endpoints and per-process rights table.

extern crate alloc;

use crate::sync::IrqSpinLock;
use alloc::vec::Vec;
use zeld_ipc::{CapId, IpcError, IpcMessage, RingChannel};

const ENDPOINT_QUEUE_CAP: usize = 128;

/// Process identifier (`0` = kernel, `1` = init, `>= 2` = user workers).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Pid(pub u64);

/// Bitmask of capability permissions attached to a [`CapId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CapRights(pub u8);

impl CapRights {
    pub const SEND: Self = Self(1 << 0);
    pub const RECV: Self = Self(1 << 1);
    pub const GRANT: Self = Self(1 << 2);
    pub const ALL: Self = Self(0x07);

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn intersect(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    #[must_use]
    pub const fn contains(self, required: Self) -> bool {
        (self.0 & required.0) == required.0
    }
}

/// Errors returned by kernel capability and IPC operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapError {
    InvalidCap,
    PermissionDenied,
    EndpointMissing,
    QueueFull,
    QueueEmpty,
    PayloadTooLarge,
}

struct Endpoint {
    id: u64,
    next_seq: u64,
    queue: RingChannel<ENDPOINT_QUEUE_CAP>,
}

struct CapEntry {
    cap: CapId,
    owner: Pid,
    endpoint_id: u64,
    rights: CapRights,
}

/// In-kernel capability and IPC endpoint registry.
pub struct IpcRegistry {
    next_cap_id: u64,
    next_endpoint_id: u64,
    total_messages: u64,
    endpoints: Vec<Endpoint>,
    caps: Vec<CapEntry>,
}

impl IpcRegistry {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            next_cap_id: 1,
            next_endpoint_id: 1,
            total_messages: 0,
            endpoints: Vec::new(),
            caps: Vec::new(),
        }
    }

    /// Creates a new IPC endpoint and grants `owner` an initial capability with `rights`.
    pub fn create_endpoint(&mut self, owner: Pid, rights: CapRights) -> CapId {
        let ep_id = self.next_endpoint_id;
        self.next_endpoint_id += 1;
        self.endpoints.push(Endpoint {
            id: ep_id,
            next_seq: 1,
            queue: RingChannel::new(),
        });

        let cap = CapId(self.next_cap_id);
        self.next_cap_id += 1;
        self.caps.push(CapEntry {
            cap,
            owner,
            endpoint_id: ep_id,
            rights,
        });
        cap
    }

    /// Clones `cap` held by `from_pid` to `to_pid` with rights narrowed by `mask`.
    pub fn grant_cap(
        &mut self,
        from_pid: Pid,
        cap: CapId,
        to_pid: Pid,
        mask: CapRights,
    ) -> Result<CapId, CapError> {
        let (ep_id, rights) = {
            let entry = self
                .caps
                .iter()
                .find(|c| c.cap == cap && c.owner == from_pid)
                .ok_or(CapError::InvalidCap)?;
            if !entry.rights.contains(CapRights::GRANT) {
                return Err(CapError::PermissionDenied);
            }
            (entry.endpoint_id, entry.rights.intersect(mask))
        };

        let new_cap = CapId(self.next_cap_id);
        self.next_cap_id += 1;
        self.caps.push(CapEntry {
            cap: new_cap,
            owner: to_pid,
            endpoint_id: ep_id,
            rights,
        });
        Ok(new_cap)
    }

    /// Sends `payload` to the endpoint referenced by `cap` if owned by `pid` with `SEND` right.
    pub fn send(
        &mut self,
        pid: Pid,
        cap: CapId,
        opcode: u32,
        payload: &[u8],
    ) -> Result<(), CapError> {
        let ep_id = {
            let entry = self
                .caps
                .iter()
                .find(|c| c.cap == cap && c.owner == pid)
                .ok_or(CapError::InvalidCap)?;
            if !entry.rights.contains(CapRights::SEND) {
                return Err(CapError::PermissionDenied);
            }
            entry.endpoint_id
        };

        let ep = self
            .endpoints
            .iter_mut()
            .find(|e| e.id == ep_id)
            .ok_or(CapError::EndpointMissing)?;
        let msg = IpcMessage::from_slice(cap, opcode, ep.next_seq, payload).map_err(map_ipc_err)?;
        ep.push_msg(msg)?;
        self.total_messages += 1;
        Ok(())
    }

    /// Receives one message from `cap` if owned by `pid` with `RECV` right.
    pub fn recv(&mut self, pid: Pid, cap: CapId) -> Result<IpcMessage, CapError> {
        let ep_id = {
            let entry = self
                .caps
                .iter()
                .find(|c| c.cap == cap && c.owner == pid)
                .ok_or(CapError::InvalidCap)?;
            if !entry.rights.contains(CapRights::RECV) {
                return Err(CapError::PermissionDenied);
            }
            entry.endpoint_id
        };

        let ep = self
            .endpoints
            .iter_mut()
            .find(|e| e.id == ep_id)
            .ok_or(CapError::EndpointMissing)?;
        ep.queue.pop().map_err(map_ipc_err)
    }

    /// Revokes all capability handles owned by `pid` upon process exit.
    pub fn revoke_pid_caps(&mut self, pid: Pid) {
        self.caps.retain(|c| c.owner != pid);
    }

    #[must_use]
    pub fn stats(&self) -> (usize, usize, u64) {
        (self.endpoints.len(), self.caps.len(), self.total_messages)
    }
}

impl Default for IpcRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl Endpoint {
    fn push_msg(&mut self, msg: IpcMessage) -> Result<(), CapError> {
        self.queue.push(msg).map_err(map_ipc_err)?;
        self.next_seq += 1;
        Ok(())
    }
}

const fn map_ipc_err(err: IpcError) -> CapError {
    match err {
        IpcError::QueueFull => CapError::QueueFull,
        IpcError::QueueEmpty => CapError::QueueEmpty,
        IpcError::PayloadTooLarge => CapError::PayloadTooLarge,
    }
}

static IPC_REGISTRY: IrqSpinLock<IpcRegistry> = IrqSpinLock::new(IpcRegistry::new());

/// Creates an IPC endpoint owned by `owner` with `rights`.
pub fn create_endpoint(owner: Pid, rights: CapRights) -> CapId {
    IPC_REGISTRY.lock().create_endpoint(owner, rights)
}

/// Grants a capability derived from `cap` to `to_pid`, narrowed by `mask`.
pub fn grant_cap(
    from_pid: Pid,
    cap: CapId,
    to_pid: Pid,
    mask: CapRights,
) -> Result<CapId, CapError> {
    IPC_REGISTRY.lock().grant_cap(from_pid, cap, to_pid, mask)
}

/// Sends an IPC message on `cap` owned by `pid`.
pub fn send(pid: Pid, cap: CapId, opcode: u32, payload: &[u8]) -> Result<(), CapError> {
    IPC_REGISTRY.lock().send(pid, cap, opcode, payload)
}

/// Pops one IPC message from `cap` owned by `pid`.
pub fn recv(pid: Pid, cap: CapId) -> Result<IpcMessage, CapError> {
    IPC_REGISTRY.lock().recv(pid, cap)
}

/// Revokes all capabilities held by `pid`.
pub fn revoke_pid_caps(pid: Pid) {
    IPC_REGISTRY.lock().revoke_pid_caps(pid);
}

/// Returns `(endpoint_count, active_cap_count, total_messages_sent)`.
#[must_use]
pub fn stats() -> (usize, usize, u64) {
    IPC_REGISTRY.lock().stats()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_rights_enforced_on_send_recv_and_grant() {
        let mut reg = IpcRegistry::new();
        let init_pid = Pid(1);
        let worker_pid = Pid(2);

        let init_cap = reg.create_endpoint(init_pid, CapRights::ALL);
        let send_only = reg
            .grant_cap(init_pid, init_cap, worker_pid, CapRights::SEND)
            .unwrap();

        // Worker cannot recv or grant with a SEND-only cap.
        assert_eq!(
            reg.recv(worker_pid, send_only),
            Err(CapError::PermissionDenied)
        );
        assert_eq!(
            reg.grant_cap(worker_pid, send_only, Pid(3), CapRights::SEND),
            Err(CapError::PermissionDenied)
        );
        // Wrong owner cannot use worker's cap.
        assert_eq!(
            reg.send(Pid(99), send_only, 1, b"bad"),
            Err(CapError::InvalidCap)
        );

        // Worker sends to init, init receives it.
        reg.send(worker_pid, send_only, 0x100, &42u64.to_le_bytes())
            .unwrap();
        let msg = reg.recv(init_pid, init_cap).unwrap();
        assert_eq!(msg.header.opcode, 0x100);
        assert_eq!(msg.payload(), &42u64.to_le_bytes());

        // Revoking worker caps invalidates send_only without affecting init_cap.
        reg.revoke_pid_caps(worker_pid);
        assert_eq!(
            reg.send(worker_pid, send_only, 1, b"x"),
            Err(CapError::InvalidCap)
        );
        assert_eq!(reg.recv(init_pid, init_cap), Err(CapError::QueueEmpty));
    }
}
