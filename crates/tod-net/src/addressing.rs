//! Address ordering shared by every outbound dial path.

use std::net::SocketAddr;

/// Put IPv4 addresses before IPv6 ones, keeping the resolver's order within
/// each family.
///
/// Windows hands back AAAA records first when the host is dual-stack, and a
/// machine with a broken IPv6 route then waits for the whole TCP connect
/// timeout (21 s here) before the IPv4 attempt even starts. Happy Eyeballs is
/// only implemented for HTTP in `reqwest`/`hyper`; the direct dials, latency
/// probes and MASQUE edge connects pick addresses themselves and would
/// otherwise pay that timeout on every attempt. IPv6 stays in the list, so a
/// v6-only host still connects.
pub fn ipv4_first(addrs: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    let mut addrs: Vec<SocketAddr> = addrs.into_iter().collect();
    addrs.sort_by_key(|addr| !addr.is_ipv4());
    addrs
}

/// Whether an address is globally routable (not private, loopback,
/// link-local, benchmarking/fake-IP, documentation, etc.).
///
/// Fake-IP DNS resolvers (Clash/Xray TUN setups) answer public hostnames
/// with 198.18.0.0/15 addresses that only exist inside that other tunnel;
/// dialling them directly fails or stalls. Edge addresses must be global.
pub fn is_global(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            !(o[0] == 0 // 0.0.0.0/8 "this network"
                || o[0] == 10 // private
                || (o[0] == 100 && (o[1] & 0xc0) == 0x40) // 100.64.0.0/10 CGNAT
                || o[0] == 127 // loopback
                || (o[0] == 169 && o[1] == 254) // link-local
                || (o[0] == 172 && (o[1] & 0xf0) == 0x10) // private
                || (o[0] == 192 && o[1] == 0 && o[2] == 0) // 192.0.0.0/24 special
                || (o[0] == 192 && o[1] == 0 && o[2] == 2) // TEST-NET-1
                || (o[0] == 192 && o[1] == 88 && o[2] == 99) // deprecated relay anycast
                || (o[0] == 192 && o[1] == 168) // private
                || (o[0] == 198 && (o[1] & 0xfe) == 18) // 198.18.0.0/15 benchmarking (fake-IP)
                || (o[0] == 198 && o[1] == 51 && o[2] == 100) // TEST-NET-2
                || (o[0] == 203 && o[1] == 0 && o[2] == 113) // TEST-NET-3
                || o[0] >= 224) // multicast + reserved (incl. broadcast)
        }
        std::net::IpAddr::V6(v6) => {
            if v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
                return false;
            }
            let seg = v6.segments();
            if (seg[0] & 0xffc0) == 0xfe80 // link-local fe80::/10
                || (seg[0] & 0xfe00) == 0xfc00 // unique-local fc00::/7
                || (seg[0] == 0x2001 && seg[1] == 0x0db8) // documentation
                || (seg[0] == 0x2001 && seg[1] == 0)
            // Teredo
            {
                return false;
            }
            // IPv4-mapped ::ffff:a.b.c.d follows the embedded v4 rules.
            if seg[..5] == [0, 0, 0, 0, 0] && seg[5] == 0xffff {
                let v4 = std::net::Ipv4Addr::new(
                    (seg[6] >> 8) as u8,
                    (seg[6] & 0xff) as u8,
                    (seg[7] >> 8) as u8,
                    (seg[7] & 0xff) as u8,
                );
                return is_global(std::net::IpAddr::V4(v4));
            }
            seg[0] != 0
        }
    }
}

/// Stable partition: globally routable addresses first, everything else
/// (kept, as a last resort) after, order preserved within each group.
pub fn global_first(addrs: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    let mut addrs: Vec<SocketAddr> = addrs.into_iter().collect();
    addrs.sort_by_key(|addr| !is_global(addr.ip()));
    addrs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(text: &str) -> SocketAddr {
        text.parse().expect("address")
    }

    #[test]
    fn ipv4_wins_without_losing_ipv6() {
        let ordered = ipv4_first([
            addr("[2a04:4e42:8d::347]:443"),
            addr("146.75.117.91:443"),
            addr("[2a04:4e42:8d::348]:443"),
            addr("146.75.117.92:443"),
        ]);
        assert_eq!(
            ordered,
            vec![
                addr("146.75.117.91:443"),
                addr("146.75.117.92:443"),
                addr("[2a04:4e42:8d::347]:443"),
                addr("[2a04:4e42:8d::348]:443"),
            ]
        );
    }

    #[test]
    fn ipv6_only_is_unchanged() {
        let ordered = ipv4_first([addr("[::1]:443")]);
        assert_eq!(ordered, vec![addr("[::1]:443")]);
    }

    #[test]
    fn fake_ip_answers_sort_after_global_ones() {
        // 198.18.0.0/15 is the fake-IP benchmarking range Clash/Xray TUN
        // resolvers hand out for public names.
        assert!(!is_global("198.18.64.201".parse().unwrap()));
        assert!(!is_global("192.168.1.1".parse().unwrap()));
        assert!(!is_global("100.64.0.1".parse().unwrap()));
        assert!(is_global("23.235.42.18".parse().unwrap()));
        let ordered = global_first([
            addr("198.18.64.201:2499"),
            addr("23.235.42.18:2499"),
            addr("198.18.64.202:2499"),
            addr("23.235.42.19:2499"),
        ]);
        assert_eq!(
            ordered,
            vec![
                addr("23.235.42.18:2499"),
                addr("23.235.42.19:2499"),
                addr("198.18.64.201:2499"),
                addr("198.18.64.202:2499"),
            ]
        );
    }
}
