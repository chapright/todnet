//! Service endpoints. Environment overrides are accepted only for loopback
//! addresses (matching Go `endpointFromEnv`), so a tampered environment
//! cannot aim the client at a third-party server.

use std::net::IpAddr;

fn endpoint_from_env(name: &str, fallback: &str) -> String {
    let raw = std::env::var(name).unwrap_or_default();
    let raw = raw.trim();
    if raw.is_empty() {
        return fallback.to_string();
    }
    // SEC-W-07: an elevated process must never honour caller-set endpoint
    // overrides — the token would go to a local listener the caller chose.
    #[cfg(target_os = "windows")]
    if tod_core::appdir::is_elevated() {
        eprintln!("{name} override ignored while elevated; using {fallback}");
        return fallback.to_string();
    }
    let Ok(url) = reqwest::Url::parse(raw) else {
        eprintln!("{name} is not an http URL; using {fallback}");
        return fallback.to_string();
    };
    let Some(host) = url.host_str() else {
        eprintln!("{name} is not an http URL; using {fallback}");
        return fallback.to_string();
    };
    let loopback = host == "localhost" || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    if loopback && (url.scheme() == "http" || url.scheme() == "https") {
        raw.trim_end_matches('/').to_string()
    } else {
        eprintln!("{name} is not a loopback address; using {fallback}");
        fallback.to_string()
    }
}

pub fn fxa_auth_server() -> String {
    endpoint_from_env("TODNET_FXA_AUTH_URL", "https://api.accounts.firefox.com/v1")
}
pub fn profile_server() -> String {
    endpoint_from_env(
        "TODNET_FXA_PROFILE_URL",
        "https://profile.accounts.firefox.com",
    )
}
pub fn guardian_endpoint() -> String {
    endpoint_from_env("TODNET_GUARDIAN_URL", "https://vpn.mozilla.org")
}
pub fn serverlist_url() -> String {
    endpoint_from_env(
        "TODNET_SERVERLIST_URL",
        "https://firefox.settings.services.mozilla.com/v1/buckets/main/collections/vpn-serverlist/records",
    )
}

/// Human-readable endpoints for `/api/diagnostics`.
pub fn diagnostics() -> (String, String, String) {
    (fxa_auth_server(), guardian_endpoint(), serverlist_url())
}

pub const MOZILLA_VPN_USER_AGENT: &str = "MozillaVPN/2.35.0 (sys:windows; iap:true)";
pub const FASTLY_SOLVER_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:159.0) Gecko/20100101 Firefox/159.0";

pub fn apply_mozilla_vpn_headers(req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    req.header("User-Agent", MOZILLA_VPN_USER_AGENT)
        .header("Accept", "application/json")
}

pub fn apply_fxa_headers(req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
    req.header("User-Agent", FASTLY_SOLVER_USER_AGENT)
        .header("Accept", "application/json")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_override_honoured_only_when_not_elevated() {
        // SEC-W-07: unelevated honours a loopback override; elevated
        // ignores every override (fallback wins).
        std::env::set_var("TODNET_TEST_LOOPBACK", "http://127.0.0.1:9");
        let v = endpoint_from_env("TODNET_TEST_LOOPBACK", "https://fallback.example");
        if tod_core::appdir::is_elevated() {
            assert_eq!(v, "https://fallback.example");
        } else {
            assert_eq!(v, "http://127.0.0.1:9");
        }
        std::env::remove_var("TODNET_TEST_LOOPBACK");
    }

    #[test]
    fn loopback_only() {
        // Non-loopback override is ignored even if malformed input is given.
        std::env::set_var("TODNET_TEST_FXA", "https://evil.example.com");
        let v = endpoint_from_env("TODNET_TEST_FXA", "https://api.accounts.firefox.com/v1");
        assert_eq!(v, "https://api.accounts.firefox.com/v1");
        std::env::remove_var("TODNET_TEST_FXA");
    }
}
