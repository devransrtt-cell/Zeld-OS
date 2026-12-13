//! Minimal original Ethernet/ARP/IPv4/ICMP stack used by the Stage 4 ping gate.
//!
//! Only the paths needed to prove real network I/O are implemented: ARP request
//! and reply handling plus an ICMP echo request/reply exchange with the slirp
//! gateway.

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

#[cfg(all(target_arch = "x86_64", target_os = "none"))]
use crate::arch::apic;
use crate::drivers::ne2k;

pub const ETH_ALEN: usize = 6;
pub const ETHERTYPE_IPV4: u16 = 0x0800;
pub const ETHERTYPE_ARP: u16 = 0x0806;

pub const LOCAL_IP: [u8; 4] = [10, 0, 2, 15];
pub const GATEWAY_IP: [u8; 4] = [10, 0, 2, 2];
pub const BROADCAST_MAC: [u8; ETH_ALEN] = [0xFF; ETH_ALEN];

const IPV4_MIN_HEADER: usize = 20;
const ICMP_HEADER: usize = 8;

/// Network gate error taxonomy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetError {
    NoDevice,
    Timeout,
    BadFrame,
    NoArpReply,
    NoPingReply,
    Truncated,
}

/// Result of a successful ping gate exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PingReport {
    pub target: [u8; 4],
    pub payload_len: usize,
    pub tx_packets: u64,
    pub rx_packets: u64,
}

/// Internet checksum (RFC 1071 one's-complement sum).
#[must_use]
pub fn checksum(bytes: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < bytes.len() {
        sum += u32::from(u16::from_be_bytes([bytes[i], bytes[i + 1]]));
        i += 2;
    }
    if i < bytes.len() {
        sum += u32::from(u16::from_be_bytes([bytes[i], 0]));
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

fn write_eth_header(frame: &mut [u8], dst: [u8; ETH_ALEN], ethertype: u16) {
    frame[0..6].copy_from_slice(&dst);
    frame[6..12].copy_from_slice(&ne2k::MAC);
    frame[12..14].copy_from_slice(&ethertype.to_be_bytes());
}

/// Builds an ARP request for `target_ip`.
#[must_use]
pub fn build_arp_request(target_ip: [u8; 4]) -> Vec<u8> {
    let mut frame = vec![0u8; 42];
    write_eth_header(&mut frame, BROADCAST_MAC, ETHERTYPE_ARP);
    frame[14..16].copy_from_slice(&1u16.to_be_bytes()); // Ethernet
    frame[16..18].copy_from_slice(&0x0800u16.to_be_bytes()); // IPv4
    frame[18] = 6;
    frame[19] = 4;
    frame[20..22].copy_from_slice(&1u16.to_be_bytes()); // request
    frame[22..28].copy_from_slice(&ne2k::MAC);
    frame[28..32].copy_from_slice(&LOCAL_IP);
    frame[38..42].copy_from_slice(&target_ip);
    frame
}

/// Parses an ARP reply and returns the sender MAC when `expected_ip` matches.
#[must_use]
pub fn parse_arp_reply(frame: &[u8], expected_ip: [u8; 4]) -> Option<[u8; ETH_ALEN]> {
    if frame.len() < 42 || frame[12..14] != ETHERTYPE_ARP.to_be_bytes() {
        return None;
    }
    if frame[20..22] != 2u16.to_be_bytes() || frame[28..32] != expected_ip {
        return None;
    }
    let mut mac = [0u8; ETH_ALEN];
    mac.copy_from_slice(&frame[22..28]);
    Some(mac)
}

/// Builds an IPv4/ICMP echo request frame.
#[must_use]
pub fn build_icmp_echo(dst_mac: [u8; ETH_ALEN], id: u16, seq: u16, payload: &[u8]) -> Vec<u8> {
    let icmp_len = ICMP_HEADER + payload.len();
    let ip_len = IPV4_MIN_HEADER + icmp_len;
    let mut frame = vec![0u8; 14 + ip_len];
    write_eth_header(&mut frame, dst_mac, ETHERTYPE_IPV4);

    let ip = &mut frame[14..14 + ip_len];
    ip[0] = 0x45;
    ip[2..4].copy_from_slice(&(ip_len as u16).to_be_bytes());
    ip[4..6].copy_from_slice(&0x5A1Du16.to_be_bytes());
    ip[6..8].copy_from_slice(&0x4000u16.to_be_bytes());
    ip[8] = 64;
    ip[9] = 1; // ICMP
    ip[12..16].copy_from_slice(&LOCAL_IP);
    ip[16..20].copy_from_slice(&GATEWAY_IP);
    let ip_sum = checksum(&ip[..IPV4_MIN_HEADER]);
    ip[10..12].copy_from_slice(&ip_sum.to_be_bytes());

    let icmp = &mut frame[14 + IPV4_MIN_HEADER..];
    icmp[0] = 8; // echo request
    icmp[4..6].copy_from_slice(&id.to_be_bytes());
    icmp[6..8].copy_from_slice(&seq.to_be_bytes());
    icmp[ICMP_HEADER..].copy_from_slice(payload);
    let icmp_sum = checksum(icmp);
    icmp[2..4].copy_from_slice(&icmp_sum.to_be_bytes());

    frame
}

/// Parses an ICMP echo reply and returns its payload length.
#[must_use]
pub fn parse_icmp_reply(frame: &[u8], id: u16, seq: u16) -> Option<usize> {
    if frame.len() < 14 + IPV4_MIN_HEADER + ICMP_HEADER {
        return None;
    }
    if frame[12..14] != ETHERTYPE_IPV4.to_be_bytes() {
        return None;
    }
    let ip = &frame[14..];
    let ihl = usize::from(ip[0] & 0x0F) * 4;
    if ihl < IPV4_MIN_HEADER || ip.len() < ihl + ICMP_HEADER {
        return None;
    }
    if ip[9] != 1 || ip[12..16] != GATEWAY_IP {
        return None;
    }
    let total = usize::from(u16::from_be_bytes([ip[2], ip[3]])).min(ip.len());
    if total < ihl + ICMP_HEADER {
        return None;
    }
    let icmp = &ip[ihl..total];
    if icmp[0] != 0
        || icmp[4..6] != id.to_be_bytes()
        || icmp[6..8] != seq.to_be_bytes()
        || checksum(icmp) != 0
    {
        return None;
    }
    Some(icmp.len() - ICMP_HEADER)
}

fn delay_ms(ms: u32) {
    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
    apic::pit_delay_ms(ms);
    #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
    {
        let _ = ms;
    }
}

fn poll_arp_reply(expected_ip: [u8; 4]) -> Result<[u8; ETH_ALEN], NetError> {
    let mut buffer = [0u8; 1600];
    for _ in 0..600 {
        while let Some(len) = ne2k::receive(&mut buffer)? {
            if let Some(mac) = parse_arp_reply(&buffer[..len], expected_ip) {
                return Ok(mac);
            }
        }
        delay_ms(5);
    }
    Err(NetError::NoArpReply)
}

fn poll_icmp_reply(id: u16, seq: u16) -> Result<usize, NetError> {
    let mut buffer = [0u8; 1600];
    for _ in 0..600 {
        while let Some(len) = ne2k::receive(&mut buffer)? {
            if let Some(payload_len) = parse_icmp_reply(&buffer[..len], id, seq) {
                return Ok(payload_len);
            }
        }
        delay_ms(5);
    }
    Err(NetError::NoPingReply)
}

/// Runs a real ARP + ICMP echo exchange against the slirp gateway.
pub fn ping_gateway() -> Result<PingReport, NetError> {
    ne2k::init()?;
    if !ne2k::loopback_selftest()? {
        return Err(NetError::BadFrame);
    }

    let arp = build_arp_request(GATEWAY_IP);
    ne2k::send(&arp)?;
    let gateway_mac = poll_arp_reply(GATEWAY_IP)?;

    let payload = b"Zeld OS stage4 ping!";
    let id = 0x5A1D;
    let seq = 1;
    let icmp = build_icmp_echo(gateway_mac, id, seq, payload);
    ne2k::send(&icmp)?;
    let payload_len = poll_icmp_reply(id, seq)?;

    let (tx_packets, rx_packets) = ne2k::counters();
    Ok(PingReport {
        target: GATEWAY_IP,
        payload_len,
        tx_packets,
        rx_packets,
    })
}

impl PingReport {
    /// Formats the one-line COM1 gate marker.
    #[must_use]
    pub fn serial_marker(&self) -> alloc::string::String {
        alloc::format!(
            "ZELD_STAGE4_PING_OK target={}.{}.{}.{} bytes={} tx={} rx={}",
            self.target[0],
            self.target[1],
            self.target[2],
            self.target[3],
            self.payload_len,
            self.tx_packets,
            self.rx_packets
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_matches_known_ipv4_header_value() {
        // Standard 20-byte header example: checksum must validate to zero.
        let mut header = [
            0x45, 0x00, 0x00, 0x3C, 0x1C, 0x46, 0x40, 0x00, 0x40, 0x06, 0x00, 0x00, 0xAC, 0x10,
            0x0A, 0x63, 0xAC, 0x10, 0x0A, 0x0C,
        ];
        let sum = checksum(&header);
        header[10..12].copy_from_slice(&sum.to_be_bytes());
        assert_eq!(checksum(&header), 0);
    }

    #[test]
    fn arp_request_and_reply_round_trip() {
        let request = build_arp_request(GATEWAY_IP);
        assert_eq!(request.len(), 42);
        assert_eq!(&request[0..6], &BROADCAST_MAC);
        assert_eq!(request[12..14], ETHERTYPE_ARP.to_be_bytes());

        let mut reply = request.clone();
        reply[20..22].copy_from_slice(&2u16.to_be_bytes());
        reply[22..28].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01]);
        reply[28..32].copy_from_slice(&GATEWAY_IP);
        assert_eq!(
            parse_arp_reply(&reply, GATEWAY_IP),
            Some([0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01])
        );
        assert_eq!(parse_arp_reply(&reply, [10, 0, 2, 3]), None);
    }

    #[test]
    fn icmp_echo_reply_parses_and_validates_checksum() {
        let request = build_icmp_echo(BROADCAST_MAC, 7, 9, b"ping");
        let mut reply = request.clone();
        // Turn the request into a reply: swap addresses and flip the ICMP type.
        reply[14 + 12..14 + 16].copy_from_slice(&GATEWAY_IP);
        reply[14 + 16..14 + 20].copy_from_slice(&LOCAL_IP);
        reply[14 + 10..14 + 12].copy_from_slice(&[0, 0]);
        let ip_sum = checksum(&reply[14..14 + IPV4_MIN_HEADER]);
        reply[14 + 10..14 + 12].copy_from_slice(&ip_sum.to_be_bytes());
        reply[14 + IPV4_MIN_HEADER] = 0;
        // Recompute the ICMP checksum for the modified reply.
        let ip_ihl = 20;
        let total = reply.len() - 14;
        let icmp = &mut reply[14 + ip_ihl..14 + total];
        icmp[2..4].copy_from_slice(&[0, 0]);
        let sum = checksum(icmp);
        icmp[2..4].copy_from_slice(&sum.to_be_bytes());
        assert_eq!(parse_icmp_reply(&reply, 7, 9), Some(4));
        assert_eq!(parse_icmp_reply(&reply, 7, 10), None);
    }
}
