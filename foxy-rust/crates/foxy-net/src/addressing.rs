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
}
