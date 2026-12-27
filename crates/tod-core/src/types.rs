use serde::{Deserialize, Serialize};

/// Connection state shown in the UI. Matches Go `engine.State`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ConnState {
    #[default]
    Disconnected,
    Connecting,
    Connected,
    Disconnecting,
    Error,
}

impl std::fmt::Display for ConnState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::Disconnected => "disconnected",
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Disconnecting => "disconnecting",
            Self::Error => "error",
        };
        write!(f, "{s}")
    }
}

/// One selectable VPN location (a city inside a country).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Location {
    #[serde(rename = "countryName")]
    pub country_name: String,
    #[serde(rename = "countryCode")]
    pub country_code: String,
    #[serde(rename = "cityName")]
    pub city_name: String,
    #[serde(rename = "cityCode")]
    pub city_code: String,
    pub host: String,
    #[serde(rename = "latencyMs", skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<i64>,
}

/// One recently decided route, for the UI's "where did this flow go?" panel.
/// Bounded and diagnostic only: no credentials or payloads are included.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteEvent {
    #[serde(rename = "flowId")]
    pub flow_id: u64,
    pub target: String,
    /// "tunnel" | "tun" | "direct-bypass" | "direct-fallback" | "blocked"
    pub route: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    pub at: String,
}

/// Snapshot of engine state for the UI. JSON field names match Go `engine.Status`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Status {
    pub state: ConnState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The kill switch is holding traffic: the tunnel died but the local
    /// routes/proxy were deliberately left in place so nothing leaks.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub blocked: bool,
    /// SEC-W-05: direct fallback actually egressed (physical) for at
    /// least one flow this session — surfaced until the next Connected
    /// publication so the user sees they were/are unprotected.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unprotected: bool,
    /// REL-W-12: the kill-switch value the *live session* is actually
    /// running with (published at connect, updated by live applies) —
    /// distinct from the configured preference in settings.
    #[serde(rename = "killSwitch", skip_serializing_if = "Option::is_none")]
    pub kill_switch: Option<bool>,
    /// UX-W-04: current connect phase while Connecting ("resolving",
    /// "authorizing", "dialing", "starting") so the UI can show progress
    /// instead of a static label for up to two minutes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    /// UX-W-04: a Connecting state entered by replacing a dead upstream
    /// session (rebuild), distinct from a first connect.
    #[serde(
        rename = "reconnecting",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub reconnecting: bool,
    /// UX-W-04: when the current Connecting episode began (RFC3339), for
    /// the elapsed counter in the UI.
    #[serde(rename = "connectingSince", skip_serializing_if = "Option::is_none")]
    pub connecting_since: Option<String>,
    /// TUN mode does not carry IPv6 and no OS-level IPv6 block is installed,
    /// so IPv6-capable apps can bypass the tunnel even with the kill switch
    /// on. The UI shows an explicit warning instead of implying full cover.
    #[serde(
        rename = "ipv6Unprotected",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub ipv6_unprotected: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<Location>,
    #[serde(rename = "exitIp", skip_serializing_if = "Option::is_none")]
    pub exit_ip: Option<String>,
    #[serde(rename = "exitCountry", skip_serializing_if = "Option::is_none")]
    pub exit_country: Option<String>,
    #[serde(rename = "exitLatencyMs", skip_serializing_if = "Option::is_none")]
    pub exit_latency_ms: Option<i64>,
    /// A terminal failure from the post-connect exit-IP probe. The tunnel
    /// itself can still be connected, so this is deliberately separate from
    /// `error`: the connection state must not flip back to failed just
    /// because the verification service was unavailable.
    #[serde(rename = "exitError", skip_serializing_if = "Option::is_none")]
    pub exit_error: Option<String>,
    #[serde(rename = "socksAddr", skip_serializing_if = "Option::is_none")]
    pub socks_addr: Option<String>,
    #[serde(rename = "httpAddr", skip_serializing_if = "Option::is_none")]
    pub http_addr: Option<String>,
    #[serde(rename = "expiresAt", skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<String>,
    #[serde(rename = "connectedAt", skip_serializing_if = "Option::is_none")]
    pub connected_at: Option<String>,
    #[serde(rename = "quotaMax", skip_serializing_if = "Option::is_none")]
    pub quota_max: Option<i64>,
    #[serde(rename = "quotaLeft", skip_serializing_if = "Option::is_none")]
    pub quota_left: Option<i64>,
    #[serde(rename = "quotaReset", skip_serializing_if = "Option::is_none")]
    pub quota_reset: Option<String>,
    /// True when Guardian sent `x-quota-unlimited: true` on the active proxy
    /// pass. Disables local quota countdown warnings and meter UI until a
    /// subsequent pass reports `false` or omits the header.
    #[serde(
        rename = "quotaUnlimited",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub quota_unlimited: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    /// "proxy" or "tun"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(rename = "tunName", skip_serializing_if = "Option::is_none")]
    pub tun_name: Option<String>,
    #[serde(rename = "tunIpv4", skip_serializing_if = "Option::is_none")]
    pub tun_ipv4: Option<String>,
    #[serde(rename = "activeConns")]
    pub active_conns: i64,
    #[serde(rename = "totalConns")]
    pub total_conns: i64,
    #[serde(rename = "bytesUp")]
    pub bytes_up: i64,
    #[serde(rename = "bytesDown")]
    pub bytes_down: i64,
    pub verifying: bool,
    /// Last few route decisions, newest first. Empty when no flow happened.
    #[serde(rename = "routeEvents", default, skip_serializing_if = "Vec::is_empty")]
    pub route_events: Vec<RouteEvent>,
}

/// OAuth state used for Guardian calls.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Auth {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: i64,
    pub obtained_at: String, // RFC3339
}

impl Auth {
    pub fn new(access: String, refresh: String, expires_in: i64) -> Self {
        Self {
            access_token: access,
            refresh_token: refresh,
            expires_in,
            obtained_at: chrono::Utc::now().to_rfc3339(),
        }
    }

    pub fn valid(&self) -> bool {
        if self.access_token.is_empty() {
            return false;
        }
        let Ok(obtained) = chrono::DateTime::parse_from_rfc3339(&self.obtained_at) else {
            return false;
        };
        let expiry =
            obtained.with_timezone(&chrono::Utc) + chrono::Duration::seconds(self.expires_in);
        // 2-minute safety margin, matching Go `Auth.Valid`.
        (expiry - chrono::Duration::minutes(2)) > chrono::Utc::now()
    }

    pub fn expires_at(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        chrono::DateTime::parse_from_rfc3339(&self.obtained_at)
            .ok()
            .map(|t| t.with_timezone(&chrono::Utc) + chrono::Duration::seconds(self.expires_in))
    }
}

/// Parse a Guardian `X-Quota-*` header value (decimal bytes string) to i64.
/// Returns 0 on empty/invalid — matches Go `parseQuota`.
pub fn parse_quota(s: &str) -> i64 {
    s.trim().parse::<i64>().unwrap_or(0)
}

/// Human-readable bytes, matching Go `humanBytes` in `internal/api`.
pub fn human_bytes(n: i64) -> String {
    const UNIT: i64 = 1024;
    if n < UNIT {
        return format!("{n} B");
    }
    let mut div = UNIT;
    let mut exp = 0usize;
    let mut v = n / UNIT;
    while v >= UNIT {
        div *= UNIT;
        exp += 1;
        v /= UNIT;
    }
    let suffix = ["K", "M", "G", "T"].get(exp).unwrap_or(&"K");
    format!("{:.1} {}B", n as f64 / div as f64, suffix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_verification_error_is_separate_from_the_connection_state() {
        let status = Status {
            state: ConnState::Connected,
            verifying: false,
            exit_error: Some("the exit probe did not answer".to_string()),
            ..Default::default()
        };
        let value = serde_json::to_value(&status).unwrap();
        assert_eq!(value["state"], "connected");
        assert_eq!(value["verifying"], false);
        assert_eq!(value["exitError"], "the exit probe did not answer");
    }
}
