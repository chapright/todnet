//! Guardian (`vpn.mozilla.org`) client: entitlement, proxy pass, activation.
//! Matches Go `internal/vpnclient/guardian.go`.

use std::fmt;

use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::endpoints;

/// Parse a `Retry-After` header in either RFC 7231 form: delta-seconds or
/// an HTTP-date (IMF-fixdate). Only parsing delta-seconds misclassified a
/// date-form 429 as quota exhaustion ("monthly allowance used up") when the
/// server was merely rate limiting.
fn parse_retry_after(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    parse_retry_after_value(
        headers
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| v.to_str().ok())?,
    )
}

fn parse_retry_after_value(value: &str) -> Option<u64> {
    let value = value.trim();
    if let Ok(secs) = value.parse::<u64>() {
        return Some(secs);
    }
    let when = chrono::DateTime::parse_from_rfc2822(value).ok()?;
    let delta = when.with_timezone(&chrono::Utc) - chrono::Utc::now();
    Some(u64::try_from(delta.num_seconds().max(0)).unwrap_or(0))
}

fn guardian_failure_summary(error: &GuardianError) -> String {
    match error {
        GuardianError::QuotaExceeded(_) => "quota_exceeded status=429".to_string(),
        GuardianError::RateLimited(retry) => {
            format!("rate_limited status=429 retry_after={retry:?}")
        }
        GuardianError::TokenInvalid(status, _) => format!("token_invalid status={status}"),
        GuardianError::Http { status, .. } => format!("status={status}"),
        GuardianError::Other(error) => format!("transport_error={error}"),
        GuardianError::Json(error) => format!("json_error={error}"),
        GuardianError::Base64(error) => format!("token_decode_error={error}"),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyPassClaims {
    pub sub: String,
    pub aud: String,
    pub iat: i64,
    pub nbf: i64,
    pub exp: i64,
    pub iss: String,
}

#[derive(Clone)]
pub struct ProxyPassInfo {
    pub raw_token: String,
    pub claims: ProxyPassClaims,
    pub quota_max: String,
    pub quota_left: String,
    pub quota_reset: String,
    pub claim_time_offset_secs: i64,
}

impl ProxyPassInfo {
    pub fn expires_at(&self) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(self.claims.exp + self.claim_time_offset_secs, 0)
            .unwrap_or_else(|| chrono::Utc::now() + chrono::Duration::hours(1))
    }
    pub fn not_before(&self) -> chrono::DateTime<chrono::Utc> {
        chrono::DateTime::from_timestamp(self.claims.nbf + self.claim_time_offset_secs, 0)
            .unwrap_or_else(chrono::Utc::now)
    }
    pub fn bearer(&self) -> String {
        format!("Bearer {}", self.raw_token)
    }
}

impl fmt::Debug for ProxyPassInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProxyPassInfo")
            .field("raw_token_present", &!self.raw_token.is_empty())
            .field("claims", &self.claims)
            .field("quota_max", &self.quota_max)
            .field("quota_left", &self.quota_left)
            .field("quota_reset", &self.quota_reset)
            .field("claim_time_offset_secs", &self.claim_time_offset_secs)
            .finish()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entitlement {
    pub subscribed: bool,
    pub uid: i64,
    #[serde(rename = "maxBytes", default)]
    pub max_bytes: String,
    #[serde(rename = "limited_bandwidth", default)]
    pub limited_bandwidth: bool,
}

#[derive(thiserror::Error)]
pub enum GuardianError {
    #[error("quota exceeded (HTTP 429)")]
    QuotaExceeded(String),
    /// HTTP 429 with a Retry-After header: a rate limit, not the monthly
    /// allowance being used up.
    #[error("rate limited by Guardian (HTTP 429)")]
    RateLimited(Option<u64>),
    #[error("token invalid (HTTP {0})")]
    TokenInvalid(u16, String),
    #[error("guardian returned HTTP {status}")]
    Http { status: u16, body: String },
    #[error("{0}")]
    Other(#[from] anyhow::Error),
    #[error("{0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Base64(#[from] base64::DecodeError),
}

impl fmt::Debug for GuardianError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GuardianError::QuotaExceeded(_) => f.write_str("GuardianError::QuotaExceeded"),
            GuardianError::RateLimited(retry) => f
                .debug_struct("GuardianError::RateLimited")
                .field("retry_after", retry)
                .finish(),
            GuardianError::TokenInvalid(status, _) => f
                .debug_struct("GuardianError::TokenInvalid")
                .field("status", status)
                .finish(),
            GuardianError::Http { status, .. } => f
                .debug_struct("GuardianError::Http")
                .field("status", status)
                .finish(),
            GuardianError::Other(error) => {
                f.debug_tuple("GuardianError::Other").field(error).finish()
            }
            GuardianError::Json(error) => {
                f.debug_tuple("GuardianError::Json").field(error).finish()
            }
            GuardianError::Base64(error) => {
                f.debug_tuple("GuardianError::Base64").field(error).finish()
            }
        }
    }
}

/// Decode and sanity-check the proxy-pass JWT. The edge performs the
/// authoritative signature and entitlement check; these local checks stop us
/// from using a token that is already expired or not yet valid, and measure
/// the local clock's offset from Guardian's for renewal timing.
fn parse_jwt_claims(token: &str) -> anyhow::Result<(ProxyPassClaims, i64)> {
    let parts: Vec<&str> = token.split('.').collect();
    anyhow::ensure!(parts.len() >= 2, "proxy pass token has no claims segment");
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(parts[1])?;
    let claims: ProxyPassClaims = serde_json::from_slice(&payload)?;

    let now = chrono::Utc::now();
    let offset = detect_offset(&claims, now);
    let now_ts = now.timestamp();
    // Validate against the local clock directly with a generous skew. Using
    // `iat` as an offset here would shift an old token's expiry forward by its
    // own age: a token issued hours ago would look fresh again. The small
    // offset below is only for renewal timing, not for validity checks.
    const SKEW_SECS: i64 = 300;
    if claims.exp != 0 && now_ts > claims.exp.saturating_add(SKEW_SECS) {
        anyhow::bail!("proxy pass token has expired");
    }
    if claims.nbf != 0 && now_ts.saturating_add(SKEW_SECS) < claims.nbf {
        anyhow::bail!("proxy pass token is not valid yet");
    }
    anyhow::ensure!(!claims.sub.is_empty(), "proxy pass token has no subject");
    // The edge is authoritative for the signature and entitlement. Older
    // builds only checked that these claims were present, and real Guardian
    // tokens use aud/iss values that differ from our local expectation, so a
    // hard rejection here broke every connect. Keep it as a diagnostic only.
    if claims.aud.is_empty() || claims.iss.is_empty() {
        foxy_core::log::warn_at(
            foxy_core::log::Layer::Security,
            "proxy pass token has an empty audience or issuer",
        );
    } else {
        foxy_core::log::debug_at(
            foxy_core::log::Layer::Security,
            format!("proxy pass claims aud={} iss={}", claims.aud, claims.iss),
        );
    }
    Ok((claims, offset))
}

/// Local clock minus Guardian's clock, inferred from a freshly issued
/// token's `iat`. Only small differences are treated as clock skew: an old
/// token's age must not be mistaken for skew and shift its renewal time.
fn detect_offset(claims: &ProxyPassClaims, now: chrono::DateTime<chrono::Utc>) -> i64 {
    if claims.iat <= 0 {
        return 0;
    }
    let offset = now.timestamp().saturating_sub(claims.iat);
    if offset.abs() <= 300 {
        offset
    } else {
        0
    }
}

pub async fn fetch_proxy_pass(access_token: &str) -> Result<ProxyPassInfo, GuardianError> {
    let endpoint = endpoints::guardian_endpoint();
    fetch_proxy_pass_at(&endpoint, access_token).await
}

pub async fn fetch_proxy_pass_at(
    endpoint: &str,
    access_token: &str,
) -> Result<ProxyPassInfo, GuardianError> {
    let url = format!("{}/api/v1/fpn/token", endpoint.trim_end_matches('/'));
    let client = crate::http_client().map_err(|e| {
        foxy_core::log::error_at(
            foxy_core::log::Layer::Security,
            format!("could not create the Guardian HTTP client: {e}"),
        );
        GuardianError::Other(e)
    })?;
    let resp = crate::fastly::send_with_challenge(&url, || {
        endpoints::apply_mozilla_vpn_headers(
            client
                .get(&url)
                .header("Authorization", format!("Bearer {access_token}"))
                .header("Content-Type", "application/json"),
        )
    })
    .await
    .map_err(|e| {
        foxy_core::log::error_at(
            foxy_core::log::Layer::Security,
            format!("Guardian proxy-pass request failed: {e}"),
        );
        GuardianError::Other(e.into())
    })?;

    let status = resp.status();
    let headers = resp.headers().clone();
    let body = resp.text().await.unwrap_or_default();
    if status.as_u16() == 429 {
        let retry_after = parse_retry_after(&headers);
        let error = if retry_after.is_some() {
            GuardianError::RateLimited(retry_after)
        } else {
            GuardianError::QuotaExceeded(body)
        };
        foxy_core::log::warn_at(
            foxy_core::log::Layer::Security,
            format!(
                "Guardian proxy-pass request: {}",
                guardian_failure_summary(&error)
            ),
        );
        return Err(error);
    }
    if status.as_u16() == 401 || status.as_u16() == 403 {
        let error = GuardianError::TokenInvalid(status.as_u16(), body);
        foxy_core::log::warn_at(
            foxy_core::log::Layer::Security,
            format!(
                "Guardian proxy-pass request: {}",
                guardian_failure_summary(&error)
            ),
        );
        return Err(error);
    }
    if !status.is_success() {
        let error = GuardianError::Http {
            status: status.as_u16(),
            body,
        };
        foxy_core::log::error_at(
            foxy_core::log::Layer::Security,
            format!(
                "Guardian proxy-pass request: {}",
                guardian_failure_summary(&error)
            ),
        );
        return Err(error);
    }
    let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| {
        foxy_core::log::error_at(
            foxy_core::log::Layer::Security,
            format!("Guardian proxy-pass response was malformed: {e}"),
        );
        GuardianError::Json(e)
    })?;
    let token = v
        .get("token")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .to_string();
    if token.is_empty() {
        foxy_core::log::error_at(
            foxy_core::log::Layer::Security,
            "Guardian proxy-pass response contained an empty token",
        );
        return Err(GuardianError::Other(anyhow::anyhow!(
            "empty token in guardian response"
        )));
    }
    let (claims, offset) = parse_jwt_claims(&token).map_err(|e| {
        foxy_core::log::error_at(
            foxy_core::log::Layer::Security,
            format!("Guardian proxy-pass claims were invalid: {e}"),
        );
        GuardianError::Other(e)
    })?;
    let get = |k: &str| {
        headers
            .get(k)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string()
    };
    let info = ProxyPassInfo {
        raw_token: token,
        claims,
        quota_max: get("X-Quota-Limit"),
        quota_left: get("X-Quota-Remaining"),
        quota_reset: get("X-Quota-Reset"),
        claim_time_offset_secs: offset,
    };
    foxy_core::log::info_at(
        foxy_core::log::Layer::Security,
        format!(
            "Guardian proxy-pass acquired expires_at={} quota_max={} quota_left={} quota_reset={}",
            info.expires_at().to_rfc3339(),
            info.quota_max,
            info.quota_left,
            info.quota_reset
        ),
    );
    Ok(info)
}

pub async fn fetch_entitlement(access_token: &str) -> Result<Entitlement, GuardianError> {
    let endpoint = endpoints::guardian_endpoint();
    // `/fpn/status` is the endpoint the Go client uses (and the one Mozilla
    // still answers). `/fpn/subscription/status` returns 401 even for a valid
    // token, which silently left every account's entitlement stale.
    let url = format!("{}/api/v1/fpn/status", endpoint.trim_end_matches('/'));
    let client = crate::http_client().map_err(|e| {
        foxy_core::log::error_at(
            foxy_core::log::Layer::Security,
            format!("could not create the Guardian HTTP client: {e}"),
        );
        GuardianError::Other(e)
    })?;
    let resp = crate::fastly::send_with_challenge(&url, || {
        endpoints::apply_mozilla_vpn_headers(
            client
                .get(&url)
                .header("Authorization", format!("Bearer {access_token}"))
                .header("Content-Type", "application/json"),
        )
    })
    .await
    .map_err(|e| {
        foxy_core::log::error_at(
            foxy_core::log::Layer::Security,
            format!("Guardian entitlement request failed: {e}"),
        );
        GuardianError::Other(e.into())
    })?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        // An invalid token here must be classified the same way as in the
        // proxy-pass call so the caller's activate-then-retry recovery runs.
        let error = if status.as_u16() == 401 || status.as_u16() == 403 {
            GuardianError::TokenInvalid(status.as_u16(), body)
        } else {
            GuardianError::Http {
                status: status.as_u16(),
                body,
            }
        };
        foxy_core::log::warn_at(
            foxy_core::log::Layer::Security,
            format!(
                "Guardian entitlement request: {}",
                guardian_failure_summary(&error)
            ),
        );
        return Err(error);
    }
    let entitlement = serde_json::from_str::<Entitlement>(&body).map_err(|e| {
        foxy_core::log::error_at(
            foxy_core::log::Layer::Security,
            format!("Guardian entitlement response was malformed: {e}"),
        );
        GuardianError::Json(e)
    })?;
    foxy_core::log::debug_at(
        foxy_core::log::Layer::Security,
        format!(
            "Guardian entitlement accepted subscribed={} limited_bandwidth={}",
            entitlement.subscribed, entitlement.limited_bandwidth
        ),
    );
    Ok(entitlement)
}

pub async fn activate_guardian(access_token: &str) -> Result<(), GuardianError> {
    let endpoint = endpoints::guardian_endpoint();
    // Same path the Go client activates (`/fpn/activate`); the
    // `/fpn/subscription/activate` form 401s with a valid token.
    let url = format!("{}/api/v1/fpn/activate", endpoint.trim_end_matches('/'));
    let client = crate::http_client().map_err(|e| {
        foxy_core::log::error_at(
            foxy_core::log::Layer::Security,
            format!("could not create the Guardian HTTP client: {e}"),
        );
        GuardianError::Other(e)
    })?;
    let resp = crate::fastly::send_with_challenge(&url, || {
        endpoints::apply_mozilla_vpn_headers(
            client
                .post(&url)
                .header("Authorization", format!("Bearer {access_token}"))
                .header("Content-Type", "application/json")
                .body("{}"),
        )
    })
    .await
    .map_err(|e| {
        foxy_core::log::error_at(
            foxy_core::log::Layer::Security,
            format!("Guardian activation request failed: {e}"),
        );
        GuardianError::Other(e.into())
    })?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if status.is_success() || status.as_u16() == 409 {
        foxy_core::log::info_at(
            foxy_core::log::Layer::Security,
            format!("Guardian activation completed status={}", status.as_u16()),
        );
        return Ok(());
    }
    let error = GuardianError::Http {
        status: status.as_u16(),
        body,
    };
    foxy_core::log::error_at(
        foxy_core::log::Layer::Security,
        format!(
            "Guardian activation request: {}",
            guardian_failure_summary(&error)
        ),
    );
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(exp: i64, nbf: i64, iat: i64, sub: &str) -> String {
        let enc = |s: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(s);
        let header = enc(br#"{"alg":"RS256","typ":"JWT"}"#);
        let claims = serde_json::json!({
            "sub": sub,
            "aud": "vpn.mozilla.org",
            "iss": "https://vpn.mozilla.org",
            "iat": iat,
            "nbf": nbf,
            "exp": exp,
        });
        let payload = enc(&serde_json::to_vec(&claims).unwrap());
        format!("{header}.{payload}.signature")
    }

    #[test]
    fn retry_after_parses_delta_seconds_and_http_dates() {
        assert_eq!(parse_retry_after_value("120"), Some(120));
        assert_eq!(parse_retry_after_value(" 45 "), Some(45));
        assert_eq!(parse_retry_after_value("not-a-date"), None);
        // IMF-fixdate ~120s in the future must read as a rate limit, not as
        // quota exhaustion.
        let future = (chrono::Utc::now() + chrono::Duration::seconds(120))
            .format("%a, %d %b %Y %H:%M:%S GMT")
            .to_string();
        let parsed = parse_retry_after_value(&future).expect("HTTP-date parsed");
        assert!((115..=121).contains(&parsed), "got {parsed} for {future}");
        // A date in the past clamps to zero rather than failing.
        let past = (chrono::Utc::now() - chrono::Duration::seconds(120))
            .format("%a, %d %b %Y %H:%M:%S GMT")
            .to_string();
        assert_eq!(parse_retry_after_value(&past), Some(0));
    }

    #[test]
    fn accepts_a_current_token() {
        let now = chrono::Utc::now().timestamp();
        let (claims, offset) =
            parse_jwt_claims(&token(now + 1800, now - 60, now, "user-1")).unwrap();
        assert_eq!(claims.sub, "user-1");
        assert!(offset.abs() <= 5, "unexpected clock offset {offset}");
    }

    #[test]
    fn rejects_expired_and_not_yet_valid_tokens() {
        let now = chrono::Utc::now().timestamp();
        assert!(parse_jwt_claims(&token(now - 3600, now - 7200, now - 7200, "u")).is_err());
        assert!(parse_jwt_claims(&token(now + 7200, now + 3600, now, "u")).is_err());
    }

    #[test]
    fn rejects_a_token_without_a_subject() {
        let now = chrono::Utc::now().timestamp();
        assert!(parse_jwt_claims(&token(now + 1800, now - 60, now, "")).is_err());
    }
}
