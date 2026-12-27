//! ICMP port-unreachable for UDP the tunnel cannot carry.
//!
//! The upstream edge only carries TCP CONNECT streams, so every UDP
//! datagram that is not DNS has to be refused. Dropping it silently is what
//! makes Chromium-based apps fail: they keep a cached Alt-Svc "h3" for a
//! host, open a QUIC connection on UDP/443, and wait out the full QUIC
//! handshake timer (seconds, not milliseconds) before falling back to TCP.
//!
//! Answering with ICMP port-unreachable collapses that wait to one round
//! trip: Windows fails the UDP socket immediately and the client retries over
//! TCP without the user ever noticing.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Minimum interval between ICMP refusals for one UDP flow. Heavy
/// QUIC/WebRTC/P2P traffic would otherwise emit a refusal (and take the raw
/// writer lock) per datagram for the flow's whole lifetime; the first
/// refusal already fails the client's socket.
pub const REFUSAL_INTERVAL: Duration = Duration::from_millis(200);

/// Per-flow refusal gate shared by the Windows and Android TUN handlers.
pub struct RefusalThrottle {
    last: Option<Instant>,
}

impl RefusalThrottle {
    pub fn new() -> Self {
        Self { last: None }
    }

    fn allow_at(&mut self, now: Instant) -> bool {
        if self
            .last
            .is_some_and(|at| now.saturating_duration_since(at) < REFUSAL_INTERVAL)
        {
            return false;
        }
        self.last = Some(now);
        true
    }

    pub fn should_emit(&mut self) -> bool {
        self.allow_at(Instant::now())
    }
}

impl Default for RefusalThrottle {
    fn default() -> Self {
        Self::new()
    }
}

const ICMP_DEST_UNREACHABLE: u8 = 3;
const ICMP_PORT_UNREACHABLE: u8 = 3;
const IP_PROTO_ICMP: u8 = 1;
const IP_PROTO_UDP: u8 = 17;

/// Builds the ICMPv4 message Windows needs to fail the client's socket.
///
/// `server` is the address the client was talking to, `client` the address it
/// came from. The original datagram is quoted back (RFC 792) so the client
/// can match the error to the socket that sent it.
pub fn port_unreachable(
    server: Ipv4Addr,
    client: Ipv4Addr,
    client_port: u16,
    server_port: u16,
) -> Vec<u8> {
    // Quoted datagram: the original IPv4 header plus the UDP header.
    let mut quoted = Vec::with_capacity(28);
    quoted.extend_from_slice(&ipv4_header(client, server, IP_PROTO_UDP, 28, 0));
    quoted.extend_from_slice(&client_port.to_be_bytes());
    quoted.extend_from_slice(&server_port.to_be_bytes());
    quoted.extend_from_slice(&8u16.to_be_bytes()); // UDP header length (RFC 792)
    quoted.extend_from_slice(&0u16.to_be_bytes()); // UDP checksum (optional in v4)

    let mut icmp = Vec::with_capacity(8 + quoted.len());
    icmp.push(ICMP_DEST_UNREACHABLE);
    icmp.push(ICMP_PORT_UNREACHABLE);
    icmp.extend_from_slice(&0u16.to_be_bytes()); // checksum placeholder
    icmp.extend_from_slice(&0u32.to_be_bytes()); // unused
    icmp.extend_from_slice(&quoted);
    let checksum = internet_checksum(&icmp);
    icmp[2..4].copy_from_slice(&checksum.to_be_bytes());

    let mut out = ipv4_header(
        server,
        client,
        IP_PROTO_ICMP,
        (20 + icmp.len()) as u16,
        0x4000,
    );
    out.extend_from_slice(&icmp);
    let csum = internet_checksum(&out[..20]);
    out[10..12].copy_from_slice(&csum.to_be_bytes());
    out
}

static SINKHOLE_COUNT: AtomicU64 = AtomicU64::new(0);

/// Counts a sinkhole refusal; every 50th emits one INFO summary line.
/// Per-flow refusals themselves are DEBUG (expected behavior, not faults).
pub fn note_sinkhole_refusal() {
    let n = SINKHOLE_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    if n.is_multiple_of(50) {
        tod_core::log::info_at(
            tod_core::log::Layer::Transport,
            format!("IPv6 sinkhole: {n} IPv6 connections refused so far (apps fall back to IPv4)"),
        );
    }
}

const ICMPV6_DEST_UNREACHABLE: u8 = 1;
const ICMPV6_ADDR_UNREACHABLE: u8 = 3;
const IP_PROTO_ICMPV6: u8 = 58;

/// REL-A-13 / REL-W-14: builds the ICMPv6 address-unreachable for a refused
/// sinkholed TCP/IPv6 flow. `ipstack`'s stream drop path sends no RST or FIN,
/// so without an explicit ICMPv6 error the client waits out its SYN timeout
/// before trying IPv4. We do not retain the incoming SYN bytes, so quote a
/// synthetic minimal IPv6+TCP SYN header for the same 4-tuple.
pub fn tcp_syn_unreachable_v6(
    client_ip: Ipv6Addr,
    client_port: u16,
    server_ip: Ipv6Addr,
    server_port: u16,
) -> Option<Vec<u8>> {
    let mut original = [0u8; 60];
    original[0] = 0x60;
    original[4..6].copy_from_slice(&20u16.to_be_bytes()); // TCP header only
    original[6] = 6; // TCP
    original[7] = 64;
    original[8..24].copy_from_slice(&client_ip.octets());
    original[24..40].copy_from_slice(&server_ip.octets());
    original[40..42].copy_from_slice(&client_port.to_be_bytes());
    original[42..44].copy_from_slice(&server_port.to_be_bytes());
    // sequence = 0, acknowledgment = 0
    original[52] = 0x50; // data offset: 5 words
    original[53] = 0x02; // SYN
    original[54..56].copy_from_slice(&0xffffu16.to_be_bytes()); // window
    destination_unreachable_v6(&original)
}

/// Builds an ICMPv6 Destination Unreachable (address unreachable) answering
/// an IPv6 packet captured by the sinkhole, quoting the invoking packet
/// (RFC 4443 §2.4) so the sender's stack fails the socket at once and the
/// application falls back to IPv4. `None` for non-IPv6 input.
pub fn destination_unreachable_v6(original: &[u8]) -> Option<Vec<u8>> {
    if original.len() < 40 || original[0] >> 4 != 6 {
        return None;
    }
    let client = Ipv6Addr::from(<[u8; 16]>::try_from(&original[8..24]).ok()?);
    let server = Ipv6Addr::from(<[u8; 16]>::try_from(&original[24..40]).ok()?);
    // Quote the invoking header plus as much payload as fits comfortably.
    let quoted = &original[..original.len().min(512)];

    let mut icmp = Vec::with_capacity(8 + quoted.len());
    icmp.push(ICMPV6_DEST_UNREACHABLE);
    icmp.push(ICMPV6_ADDR_UNREACHABLE);
    icmp.extend_from_slice(&0u16.to_be_bytes()); // checksum placeholder
    icmp.extend_from_slice(&0u32.to_be_bytes()); // unused
    icmp.extend_from_slice(quoted);

    // Checksum over the pseudo-header plus the ICMPv6 message (RFC 4443 §2.3).
    let mut pseudo = Vec::with_capacity(48 + icmp.len());
    pseudo.extend_from_slice(&server.octets());
    pseudo.extend_from_slice(&client.octets());
    pseudo.extend_from_slice(&(icmp.len() as u32).to_be_bytes());
    pseudo.extend_from_slice(&[0, 0, 0, IP_PROTO_ICMPV6]);
    pseudo.extend_from_slice(&icmp);
    let checksum = internet_checksum(&pseudo);
    icmp[2..4].copy_from_slice(&checksum.to_be_bytes());

    let mut out = Vec::with_capacity(40 + icmp.len());
    out.push(0x60); // version 6, traffic class 0
    out.extend_from_slice(&[0, 0, 0]); // flow label
    out.extend_from_slice(&(icmp.len() as u16).to_be_bytes());
    out.push(IP_PROTO_ICMPV6);
    out.push(64); // hop limit
    out.extend_from_slice(&server.octets());
    out.extend_from_slice(&client.octets());
    out.extend_from_slice(&icmp);
    Some(out)
}

/// A 20-byte IPv4 header with the checksum left at zero.
fn ipv4_header(src: Ipv4Addr, dst: Ipv4Addr, protocol: u8, total_len: u16, ident: u16) -> Vec<u8> {
    let mut h = Vec::with_capacity(20);
    h.push(0x45); // version 4, header length 5 words
    h.push(0); // DSCP / ECN
    h.extend_from_slice(&total_len.to_be_bytes());
    h.extend_from_slice(&ident.to_be_bytes());
    h.extend_from_slice(&0u16.to_be_bytes()); // flags + fragment offset
    h.push(64); // TTL
    h.push(protocol);
    h.extend_from_slice(&0u16.to_be_bytes()); // checksum placeholder
    h.extend_from_slice(&src.octets());
    h.extend_from_slice(&dst.octets());
    h
}

/// The standard internet checksum (RFC 1071).
fn internet_checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < data.len() {
        sum += u16::from_be_bytes([data[i], data[i + 1]]) as u32;
        i += 2;
    }
    if i < data.len() {
        sum += (data[i] as u32) << 8;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn udp_refusal_throttle_allows_one_per_interval() {
        let mut throttle = RefusalThrottle::new();
        let t0 = Instant::now();
        assert!(throttle.allow_at(t0));
        assert!(!throttle.allow_at(t0 + Duration::from_millis(50)));
        assert!(!throttle.allow_at(t0 + Duration::from_millis(199)));
        assert!(throttle.allow_at(t0 + Duration::from_millis(200)));
        assert!(!throttle.allow_at(t0 + Duration::from_millis(250)));
        assert!(throttle.allow_at(t0 + Duration::from_millis(400)));
    }

    #[test]
    fn builds_a_well_formed_icmp_error() {
        let pkt = port_unreachable(
            Ipv4Addr::new(142, 250, 185, 100),
            Ipv4Addr::new(192, 168, 1, 20),
            54321,
            443,
        );
        // IPv4 header (20) + ICMP header (8) + quoted IP (20) + quoted UDP (8)
        assert_eq!(pkt.len(), 56);
        assert_eq!(pkt[0], 0x45);
        assert_eq!(pkt[9], IP_PROTO_ICMP);
        assert_eq!(u16::from_be_bytes([pkt[2], pkt[3]]), 56);
        assert_eq!(pkt[20], ICMP_DEST_UNREACHABLE);
        assert_eq!(pkt[21], ICMP_PORT_UNREACHABLE);
        // The quoted datagram names the ports the client used.
        assert_eq!(u16::from_be_bytes([pkt[48], pkt[49]]), 54321);
        assert_eq!(u16::from_be_bytes([pkt[50], pkt[51]]), 443);
        // Both checksums verify.
        assert_eq!(internet_checksum(&pkt[..20]), 0);
        assert_eq!(internet_checksum(&pkt[20..]), 0);
    }

    #[test]
    fn builds_a_well_formed_icmpv6_unreachable() {
        // Original: client fd00:198:18::5 -> server 2606:4700:4700::1111.
        let client = Ipv6Addr::new(0xfd00, 0x198, 0x18, 0, 0, 0, 0, 5);
        let server = Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111);
        let mut original = vec![0x60, 0, 0, 0];
        original.extend_from_slice(&8u16.to_be_bytes()); // payload: UDP hdr
        original.push(17); // UDP
        original.push(64);
        original.extend_from_slice(&client.octets());
        original.extend_from_slice(&server.octets());
        original.extend_from_slice(&[0x14, 0xe8, 0, 53, 0, 8, 0, 0]);

        let pkt = destination_unreachable_v6(&original).expect("ipv6 packet");
        assert_eq!(pkt[0] >> 4, 6);
        assert_eq!(pkt[6], IP_PROTO_ICMPV6);
        assert_eq!(
            u16::from_be_bytes([pkt[4], pkt[5]]) as usize,
            pkt.len() - 40
        );
        // Source/destination are swapped relative to the original.
        assert_eq!(&pkt[8..24], server.octets().as_slice());
        assert_eq!(&pkt[24..40], client.octets().as_slice());
        assert_eq!(pkt[40], ICMPV6_DEST_UNREACHABLE);
        assert_eq!(pkt[41], ICMPV6_ADDR_UNREACHABLE);
        // Checksum verifies over pseudo-header + message.
        let mut pseudo = Vec::new();
        pseudo.extend_from_slice(&pkt[8..40]);
        pseudo.extend_from_slice(&((pkt.len() - 40) as u32).to_be_bytes());
        pseudo.extend_from_slice(&[0, 0, 0, IP_PROTO_ICMPV6]);
        pseudo.extend_from_slice(&pkt[40..]);
        assert_eq!(internet_checksum(&pseudo), 0);
        // Non-IPv6 input is refused.
        assert!(destination_unreachable_v6(&[0x45, 0, 0, 0]).is_none());
    }

    #[test]
    fn builds_icmpv6_refusal_for_sinkholed_tcp_syn() {
        let client = Ipv6Addr::new(0xfd00, 0x198, 0x18, 0, 0, 0, 0, 5);
        let server = Ipv6Addr::new(0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111);
        let pkt = tcp_syn_unreachable_v6(client, 51234, server, 443).expect("ipv6 packet");
        assert_eq!(pkt[6], IP_PROTO_ICMPV6);
        assert_eq!(pkt[40], ICMPV6_DEST_UNREACHABLE);
        assert_eq!(pkt[41], ICMPV6_ADDR_UNREACHABLE);
        // Quoted IPv6 header starts at 48; protocol is TCP (6), payload len 20.
        let quote = &pkt[48..];
        assert_eq!(quote.len(), 60);
        assert_eq!(quote[6], 6);
        assert_eq!(&quote[8..24], client.octets().as_slice());
        assert_eq!(&quote[24..40], server.octets().as_slice());
        // Ports and SYN flag are preserved for the client's socket match.
        assert_eq!(u16::from_be_bytes([quote[40], quote[41]]), 51234);
        assert_eq!(u16::from_be_bytes([quote[42], quote[43]]), 443);
        assert_eq!(quote[53] & 0x02, 0x02);
        let mut pseudo = Vec::new();
        pseudo.extend_from_slice(&pkt[8..40]);
        pseudo.extend_from_slice(&((pkt.len() - 40) as u32).to_be_bytes());
        pseudo.extend_from_slice(&[0, 0, 0, IP_PROTO_ICMPV6]);
        pseudo.extend_from_slice(&pkt[40..]);
        assert_eq!(internet_checksum(&pseudo), 0);
    }
}
