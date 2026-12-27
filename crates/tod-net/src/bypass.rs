//! Bypass-list matching. Matches Go `internal/engine/bypass.go`:
//! `*.example.com` matches subdomains, `example.com` matches the host
//! itself plus subdomains, plain host matches exactly.

use std::str::FromStr;

use parking_lot::Mutex;

#[derive(Debug, Default)]
pub struct BypassList {
    patterns: Vec<String>, // lowercased, dot-trimmed
}

impl BypassList {
    pub fn new(patterns: &[String]) -> Self {
        let pats: Vec<String> = patterns
            .iter()
            .map(|p| p.trim().trim_end_matches('.').to_lowercase())
            .filter(|p| !p.is_empty())
            .collect();
        Self { patterns: pats }
    }

    pub fn matches(&self, host: &str) -> bool {
        let host = host.trim().trim_end_matches('.').to_lowercase();
        if host.is_empty() || self.patterns.is_empty() {
            return false;
        }
        // Strip any :port the caller left on. Bracketed IPv6 authorities
        // ([::1]:443) and unbracketed IPv6 literals (2001:db8::1) must not be
        // mistaken for host:port.
        let host = if let Some(rest) = host.strip_prefix('[') {
            rest.split(']').next().unwrap_or(rest)
        } else if host.matches(':').count() > 1 {
            &host[..]
        } else if let Some(i) = host.rfind(':') {
            if host[i + 1..].chars().all(|c| c.is_ascii_digit()) {
                &host[..i]
            } else {
                &host[..]
            }
        } else {
            &host[..]
        };
        for pat in &self.patterns {
            let pat = pat.strip_prefix("*.").unwrap_or(pat);
            if host == pat {
                return true;
            }
            // Equivalent to `host.ends_with(".{pat}")` without allocating a
            // temporary string on every proxied connection.
            if let Some(prefix) = host.strip_suffix(pat) {
                if prefix.ends_with('.') {
                    return true;
                }
            }
        }
        false
    }
}

pub struct SharedBypass {
    inner: Mutex<BypassList>,
}

impl SharedBypass {
    pub fn new(patterns: &[String]) -> Self {
        Self {
            inner: Mutex::new(BypassList::new(patterns)),
        }
    }
    pub fn matches(&self, host: &str) -> bool {
        self.inner.lock().matches(host)
    }
    pub fn rebuild(&self, patterns: &[String]) {
        *self.inner.lock() = BypassList::new(patterns);
    }
    /// Whether any bypass pattern is configured.
    pub fn is_empty(&self) -> bool {
        self.inner.lock().patterns.is_empty()
    }
    /// Configured patterns, for TUN mode's IP pinning at connect time.
    pub fn patterns(&self) -> Vec<String> {
        self.inner.lock().patterns.clone()
    }
}

/// Split an HTTP authority into its host and port without accepting URI
/// userinfo. IPv6 literals are returned without brackets.
pub fn split_authority(authority: &str, default_port: u16) -> Option<(String, u16)> {
    let authority = authority.trim();
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let parsed = http::uri::Authority::from_str(authority).ok()?;
    let host = parsed.host().trim_start_matches('[').trim_end_matches(']');
    if host.is_empty() {
        return None;
    }
    Some((
        host.to_ascii_lowercase(),
        parsed.port_u16().unwrap_or(default_port),
    ))
}

/// Private/loopback destinations are never carried by the edge (matching Go
/// `localnet.go`): the proxy refuses them locally with a clear error.
pub fn is_private_destination(authority: &str) -> bool {
    let Some((host, _)) = split_authority(authority, 0) else {
        return false;
    };
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .map(is_private_ip)
        .unwrap_or(false)
}

/// Whether an IP address belongs to a local, private, or otherwise reserved
/// range that must not be reached through direct fallback.
pub fn is_private_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_unspecified()
                || a == 0
                || (a == 100 && (64..128).contains(&b))
                || (a == 192 && b == 0 && c == 0)
                || (a == 192 && b == 0 && c == 2)
                || (a == 198 && (b == 18 || b == 19))
                || (a == 198 && b == 51 && c == 100)
                || (a == 203 && b == 0 && c == 113)
                || a >= 224
        }
        std::net::IpAddr::V6(v6) => {
            // ::ffff:192.168.x and friends are private destinations written
            // in IPv6 form; treating them as public would allow a rebound
            // check to be bypassed.
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private_ip(std::net::IpAddr::V4(v4));
            }
            let s = v6.segments();
            // IPv4-compatible ::a.b.c.d (and ::ffff:a.b.c.d, though the
            // mapped case above normally catches it).
            if s[0] == 0
                && s[1] == 0
                && s[2] == 0
                && s[3] == 0
                && s[4] == 0
                && (s[5] == 0 || s[5] == 0xffff)
            {
                let v4 = std::net::Ipv4Addr::new(
                    (s[6] >> 8) as u8,
                    s[6] as u8,
                    (s[7] >> 8) as u8,
                    s[7] as u8,
                );
                return is_private_ip(std::net::IpAddr::V4(v4));
            }
            // 6to4 (2002::/16) embeds a public/private IPv4 in the next 32 bits.
            if s[0] == 0x2002 {
                let v4 = std::net::Ipv4Addr::new(
                    (s[1] >> 8) as u8,
                    s[1] as u8,
                    (s[2] >> 8) as u8,
                    s[2] as u8,
                );
                return is_private_ip(std::net::IpAddr::V4(v4));
            }
            // Teredo (2001::/32) tunnels IPv4 through a 6to4-like relay.
            if s[0] == 0x2001 && s[1] == 0 {
                return true;
            }
            v6.is_loopback()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || v6.is_unspecified()
                || v6.is_multicast()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_matches() {
        let l = BypassList::new(&["*.example.com".into(), "bank.ir".into()]);
        assert!(l.matches("a.example.com"));
        assert!(l.matches("example.com"));
        assert!(l.matches("bank.ir"));
        assert!(!l.matches("example.com.evil.io"));
        assert!(!l.matches("other.com"));
    }

    #[test]
    fn authority_parser_rejects_userinfo_and_handles_ipv6() {
        assert!(split_authority("user:password@example.com:443", 0).is_none());
        assert!(split_authority("example.com:443", 0).is_some());
        assert_eq!(
            split_authority("[2001:db8::1]:443", 0),
            Some(("2001:db8::1".to_string(), 443))
        );
        assert!(is_private_destination("localhost:8080"));
        assert!(is_private_destination("[::1]:8080"));
        assert!(is_private_destination("192.168.1.2:8080"));
        assert!(is_private_ip("::ffff:192.168.1.2".parse().unwrap()));
        assert!(is_private_ip("::192.168.1.2".parse().unwrap()));
        assert!(is_private_ip("2002:c0a8:101::1".parse().unwrap())); // 6to4 -> 192.168.1.1
        assert!(is_private_ip("2001::1".parse().unwrap())); // Teredo
        assert!(!is_private_ip("2001:4860:4860::8888".parse().unwrap())); // public

        // Bracketed IPv6 bypass patterns must match the address, not the port.
        let l = BypassList::new(&["2001:db8::1".into()]);
        assert!(l.matches("[2001:db8::1]:443"));
        assert!(l.matches("2001:db8::1"));
        assert!(!is_private_destination("example.com:443"));
    }
}
