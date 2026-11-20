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

use std::net::Ipv4Addr;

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
    quoted.extend_from_slice(&0u16.to_be_bytes()); // UDP length
    quoted.extend_from_slice(&0u16.to_be_bytes()); // UDP checksum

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
}
