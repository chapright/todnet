//! Firefox Accounts (FxA) client: login, email-code verification, OAuth
//! token exchange/refresh, profile email.
//!
//! Crypto matches Go `internal/vpnclient/fxa.go`: PBKDF2-HMAC-SHA256
//! (1000 rounds) + HKDF for the auth password, HKDF + HMAC-SHA256 Hawk
//! headers for authenticated calls.
//!
//! The Fastly anti-bot challenge (HTTP 406) is solved by `crate::fastly`:
//! every call here goes through `fastly::send_with_challenge`, which retries
//! with the cookie earned by the solver.

use std::fmt;

use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use pbkdf2::pbkdf2_hmac;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::endpoints;

type HmacSha256 = Hmac<Sha256>;

const FIREFOX_CLIENT_ID: &str = "5882386c6d801776";
const OAUTH_SCOPE: &str = "profile https://identity.mozilla.com/apps/vpn";
const PROTOCOL_VERSION: &str = "identity.mozilla.com/picl/v1/";
const PBKDF2_ROUNDS: u32 = 1000;
const VERIFICATION_EMAIL_2FA: &str = "email-2fa";

/// Keep response bodies, tokens, email addresses and passwords out of
/// diagnostic messages. The error type may retain a body for the caller,
/// but support logs only receive the safe status metadata.
fn fxa_failure_summary(error: &FxaError) -> String {
    match error {
        FxaError::Api { status, errno, .. } => format!("status={status} errno={errno}"),
        FxaError::Http { status, .. } => format!("status={status}"),
        FxaError::Captcha(_) => "interactive_captcha_required".to_string(),
        FxaError::Other(error) => format!("transport_error={error}"),
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct LoginResponse {
    #[serde(rename = "sessionToken", default)]
    pub session_token: String,
    #[serde(default)]
    pub uid: String,
    #[serde(rename = "verified", default)]
    pub verified: bool,
    #[serde(rename = "authAt", default)]
    pub auth_at: i64,
    #[serde(rename = "verificationMethod", default)]
    pub verification_method: String,
    #[serde(rename = "verificationReason", default)]
    pub verification_reason: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct TokenResponse {
    #[serde(rename = "access_token", default)]
    pub access_token: String,
    #[serde(rename = "refresh_token", default)]
    pub refresh_token: String,
    #[serde(rename = "expires_in", default)]
    pub expires_in: i64,
    #[serde(rename = "scope", default)]
    pub scope: String,
    #[serde(rename = "token_type", default)]
    pub token_type: String,
}

impl fmt::Debug for LoginResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LoginResponse")
            .field("session_token_present", &!self.session_token.is_empty())
            .field("uid_present", &!self.uid.is_empty())
            .field("verified", &self.verified)
            .field("auth_at", &self.auth_at)
            .field("verification_method", &self.verification_method)
            .field("verification_reason", &self.verification_reason)
            .finish()
    }
}

impl fmt::Debug for TokenResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenResponse")
            .field("access_token_present", &!self.access_token.is_empty())
            .field("refresh_token_present", &!self.refresh_token.is_empty())
            .field("expires_in", &self.expires_in)
            .field("scope", &self.scope)
            .field("token_type", &self.token_type)
            .finish()
    }
}

#[derive(thiserror::Error)]
pub enum FxaError {
    #[error("FxA error (HTTP {status}, errno {errno})")]
    Api {
        status: u16,
        errno: i64,
        body: String,
    },
    #[error("FxA request failed (HTTP {status})")]
    Http { status: u16, body: String },
    /// Firefox's edge asked a person to read an image before it will accept
    /// the request. Carries the pending step so the sign-in UI can show it.
    #[error("Firefox's anti-bot check needs an interactive captcha")]
    Captcha(Box<crate::fastly::PendingCaptcha>),
    #[error("{0}")]
    Other(#[from] anyhow::Error),
}

impl FxaError {
    fn from_challenge(error: crate::fastly::ChallengeError) -> Self {
        match error {
            crate::fastly::ChallengeError::NeedsCaptcha(pending) => FxaError::Captcha(pending),
            crate::fastly::ChallengeError::Other(error) => FxaError::Other(error),
        }
    }
}

impl fmt::Debug for FxaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FxaError::Api { status, errno, .. } => f
                .debug_struct("FxaError::Api")
                .field("status", status)
                .field("errno", errno)
                .finish(),
            FxaError::Http { status, .. } => f
                .debug_struct("FxaError::Http")
                .field("status", status)
                .finish(),
            FxaError::Captcha(_) => f.write_str("FxaError::Captcha"),
            FxaError::Other(error) => f.debug_tuple("FxaError::Other").field(error).finish(),
        }
    }
}

fn parse_fxa_error(status: u16, body: &str) -> FxaError {
    let errno = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.get("errno").and_then(|e| e.as_i64()))
        .unwrap_or(0);
    if errno != 0 {
        FxaError::Api {
            status,
            errno,
            body: body.to_string(),
        }
    } else {
        FxaError::Http {
            status,
            body: body.to_string(),
        }
    }
}

fn derive_auth_pw(email: &str, password: &str) -> anyhow::Result<[u8; 32]> {
    let normalized = email.trim().to_lowercase();
    let salt = format!("{PROTOCOL_VERSION}quickStretch:{normalized}");
    let mut quick = [0u8; 32];
    pbkdf2_hmac::<Sha256>(
        password.as_bytes(),
        salt.as_bytes(),
        PBKDF2_ROUNDS,
        &mut quick,
    );
    let info = format!("{PROTOCOL_VERSION}authPW");
    let hk = Hkdf::<Sha256>::new(Some(&[0u8]), &quick);
    let mut out = [0u8; 32];
    hk.expand(info.as_bytes(), &mut out)
        .map_err(|e| anyhow::anyhow!("hkdf authPW: {e}"))?;
    Ok(out)
}

fn derive_hawk_credentials(token_hex: &str, context: &str) -> anyhow::Result<(String, [u8; 32])> {
    let token_bytes =
        hex::decode(token_hex).map_err(|e| anyhow::anyhow!("invalid token hex: {e}"))?;
    let info = format!("{PROTOCOL_VERSION}{context}");
    let hk = Hkdf::<Sha256>::new(None, &token_bytes);
    let mut out = [0u8; 96];
    hk.expand(info.as_bytes(), &mut out)
        .map_err(|e| anyhow::anyhow!("hkdf hawk: {e}"))?;
    let id = hex::encode(&out[..32]);
    let mut key = [0u8; 32];
    key.copy_from_slice(&out[32..64]);
    Ok((id, key))
}

fn hawk_header(
    method: &str,
    raw_url: &str,
    hawk_id: &str,
    hawk_key: &[u8; 32],
    payload: &str,
) -> anyhow::Result<String> {
    let url = reqwest::Url::parse(raw_url)?;
    let nonce = hex::encode(rand_bytes(6));
    let ts = chrono::Utc::now().timestamp().to_string();
    let port = url.port().map(|p| p.to_string()).unwrap_or_else(|| {
        if url.scheme() == "https" {
            "443".into()
        } else {
            "80".into()
        }
    });
    let request_uri = {
        let mut p = url.path().to_string();
        if let Some(q) = url.query() {
            p.push('?');
            p.push_str(q);
        }
        if p.is_empty() {
            "/".to_string()
        } else {
            p
        }
    };
    let payload_hash = if payload.is_empty() {
        String::new()
    } else {
        use sha2::Digest;
        let mut dh = Sha256::new();
        dh.update(b"hawk.1.payload\napplication/json\n");
        dh.update(payload.as_bytes());
        dh.update(b"\n");
        hex::encode(dh.finalize())
    };
    let normalized = [
        "hawk.1.header",
        ts.as_str(),
        nonce.as_str(),
        method.to_uppercase().as_str(),
        request_uri.as_str(),
        url.host_str().unwrap_or(""),
        port.as_str(),
        payload_hash.as_str(),
        "",
        "",
    ]
    .join("\n");

    let mut mac = HmacSha256::new_from_slice(hawk_key)?;
    mac.update(normalized.as_bytes());
    let mac_str = hex::encode(mac.finalize().into_bytes());

    let mut header = format!(r#"Hawk id="{hawk_id}", ts="{ts}", nonce="{nonce}", mac="{mac_str}""#);
    if !payload_hash.is_empty() {
        header.push_str(&format!(r#", hash="{payload_hash}""#));
    }
    Ok(header)
}

fn rand_bytes(n: usize) -> Vec<u8> {
    // Uuid v4 draws from the OS CSPRNG on every platform. Hawk nonces must be
    // unique and unpredictable for replay resistance; a time+PID fallback on
    // Windows could repeat and weaken the MAC.
    let mut v = Vec::with_capacity(n.max(16));
    while v.len() < n {
        v.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    v.truncate(n);
    v
}

pub async fn fxa_login(email: &str, password: &str) -> Result<LoginResponse, FxaError> {
    match fxa_login_attempt(email, password, VERIFICATION_EMAIL_2FA).await {
        Ok(r) => Ok(r),
        Err(FxaError::Api { errno: 107, .. }) => {
            // Deployment does not accept verificationMethod — retry plain.
            tod_core::log::debug_at(
                tod_core::log::Layer::Security,
                "FxA login rejected verificationMethod; retrying without it",
            );
            fxa_login_attempt(email, password, "").await
        }
        Err(e) => Err(e),
    }
}

async fn fxa_login_attempt(
    email: &str,
    password: &str,
    verification_method: &str,
) -> Result<LoginResponse, FxaError> {
    let auth_pw = derive_auth_pw(email, password).map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Security,
            format!("could not derive the FxA authentication key: {e}"),
        );
        FxaError::Other(e)
    })?;
    let mut body = serde_json::json!({
        "email": email,
        "authPW": hex::encode(auth_pw),
    });
    if !verification_method.is_empty() {
        body["verificationMethod"] = serde_json::json!(verification_method);
    }
    let url = format!("{}/account/login", endpoints::fxa_auth_server());
    let client = crate::http_client()?;
    let resp = crate::fastly::send_with_challenge(&url, || {
        endpoints::apply_fxa_headers(client.post(&url).json(&body))
    })
    .await
    .map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Security,
            format!("FxA login request failed: {e}"),
        );
        FxaError::from_challenge(e)
    })?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let error = parse_fxa_error(status.as_u16(), &text);
        tod_core::log::warn_at(
            tod_core::log::Layer::Security,
            format!("FxA login rejected: {}", fxa_failure_summary(&error)),
        );
        return Err(error);
    }
    let response: LoginResponse = serde_json::from_str(&text).map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Security,
            format!("FxA login returned malformed JSON: {e}"),
        );
        FxaError::Other(e.into())
    })?;
    tod_core::log::info_at(
        tod_core::log::Layer::Security,
        format!(
            "FxA login accepted verified={} verification_method={}",
            response.verified, response.verification_method
        ),
    );
    Ok(response)
}

/// SEC-W-13: validate Hawk header construction up front. The retry
/// closures below recompute the header per attempt (fresh timestamp/nonce)
/// and fall back to an empty string on failure — with this probe having
/// succeeded on identical inputs, that fallback is unreachable in
/// practice, and a genuine construction failure surfaces as a local
/// error instead of a doomed unauthenticated request.
fn validate_hawk_construction(
    url: &str,
    hawk_id: &str,
    hawk_key: &[u8; 32],
    payload: &str,
) -> Result<(), FxaError> {
    hawk_header("POST", url, hawk_id, hawk_key, payload).map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Security,
            format!("could not construct the FxA Hawk credential: {e}"),
        );
        FxaError::Other(e)
    })?;
    Ok(())
}

pub async fn fxa_verify_session(session_token: &str, code: &str) -> Result<(), FxaError> {
    let (id, key) = derive_hawk_credentials(session_token, "sessionToken").map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Security,
            format!("could not derive the FxA session credential: {e}"),
        );
        FxaError::Other(e)
    })?;
    let body = serde_json::json!({ "code": code });
    let body_str = serde_json::to_string(&body).map_err(|e| FxaError::Other(e.into()))?;
    let url = format!("{}/session/verify_code", endpoints::fxa_auth_server());
    // The Hawk header carries a timestamp and nonce; `send_with_challenge`
    // retries after solving an anti-bot challenge, which can take far longer
    // than FxA's timestamp tolerance (or replay a nonce the origin saw), so
    // a header computed once before the loop goes stale. Compute it fresh
    // inside the retry closure; validate construction first (SEC-W-13) so
    // the closure's fallback can never send an empty Authorization header.
    validate_hawk_construction(&url, &id, &key, &body_str)?;
    let client = crate::http_client()?;
    let resp = crate::fastly::send_with_challenge(&url, || {
        let auth = hawk_header("POST", &url, &id, &key, &body_str).unwrap_or_default();
        endpoints::apply_fxa_headers(
            client
                .post(&url)
                .header("Content-Type", "application/json")
                .header("Authorization", auth.as_str())
                .body(body_str.clone()),
        )
    })
    .await
    .map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Security,
            format!("FxA session verification request failed: {e}"),
        );
        FxaError::from_challenge(e)
    })?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let error = parse_fxa_error(status.as_u16(), &text);
        tod_core::log::warn_at(
            tod_core::log::Layer::Security,
            format!(
                "FxA session verification rejected: {}",
                fxa_failure_summary(&error)
            ),
        );
        return Err(error);
    }
    tod_core::log::info_at(
        tod_core::log::Layer::Security,
        "FxA session verification accepted",
    );
    Ok(())
}

pub async fn fxa_oauth_token(session_token: &str) -> Result<TokenResponse, FxaError> {
    let (id, key) = derive_hawk_credentials(session_token, "sessionToken").map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Security,
            format!("could not derive the FxA session credential: {e}"),
        );
        FxaError::Other(e)
    })?;
    let body = serde_json::json!({
        "client_id": FIREFOX_CLIENT_ID,
        "grant_type": "fxa-credentials",
        "scope": OAUTH_SCOPE,
        "access_type": "offline",
    });
    let body_str = serde_json::to_string(&body).map_err(|e| FxaError::Other(e.into()))?;
    let url = format!("{}/oauth/token", endpoints::fxa_auth_server());
    // Fresh Hawk header per attempt (see fxa_verify_session): a challenge
    // solve between the 406 and the retry can outlast the timestamp window.
    // SEC-W-13: probe construction first so the closure fallback is dead code.
    validate_hawk_construction(&url, &id, &key, &body_str)?;
    let client = crate::http_client()?;
    let resp = crate::fastly::send_with_challenge(&url, || {
        let auth = hawk_header("POST", &url, &id, &key, &body_str).unwrap_or_default();
        endpoints::apply_fxa_headers(
            client
                .post(&url)
                .header("Content-Type", "application/json")
                .header("Authorization", auth.as_str())
                .body(body_str.clone()),
        )
    })
    .await
    .map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Security,
            format!("FxA OAuth token request failed: {e}"),
        );
        FxaError::from_challenge(e)
    })?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let error = parse_fxa_error(status.as_u16(), &text);
        tod_core::log::warn_at(
            tod_core::log::Layer::Security,
            format!(
                "FxA OAuth token request rejected: {}",
                fxa_failure_summary(&error)
            ),
        );
        return Err(error);
    }
    let token: TokenResponse = serde_json::from_str(&text).map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Security,
            format!("FxA OAuth token response was malformed: {e}"),
        );
        FxaError::Other(e.into())
    })?;
    tod_core::log::info_at(
        tod_core::log::Layer::Security,
        format!(
            "FxA OAuth token acquired expires_in={} scope={}",
            token.expires_in, token.scope
        ),
    );
    Ok(token)
}

pub async fn fxa_refresh_token(refresh_token: &str) -> Result<TokenResponse, FxaError> {
    let body = serde_json::json!({
        "client_id": FIREFOX_CLIENT_ID,
        "grant_type": "refresh_token",
        "refresh_token": refresh_token,
        "scope": OAUTH_SCOPE,
    });
    let url = format!("{}/oauth/token", endpoints::fxa_auth_server());
    let client = crate::http_client()?;
    let resp = crate::fastly::send_with_challenge(&url, || {
        endpoints::apply_fxa_headers(client.post(&url).json(&body))
    })
    .await
    .map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Security,
            format!("FxA token refresh request failed: {e}"),
        );
        FxaError::from_challenge(e)
    })?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let error = parse_fxa_error(status.as_u16(), &text);
        tod_core::log::warn_at(
            tod_core::log::Layer::Security,
            format!(
                "FxA token refresh rejected: {}",
                fxa_failure_summary(&error)
            ),
        );
        return Err(error);
    }
    let mut tok: TokenResponse = serde_json::from_str(&text).map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Security,
            format!("FxA token refresh response was malformed: {e}"),
        );
        FxaError::Other(e.into())
    })?;
    if tok.refresh_token.is_empty() {
        tok.refresh_token = refresh_token.to_string();
    }
    tod_core::log::info_at(
        tod_core::log::Layer::Security,
        format!("FxA token refreshed expires_in={}", tok.expires_in),
    );
    Ok(tok)
}

/// SEC-W-10: best-effort RFC 7009-style refresh-token revocation at the
/// OAuth token endpoint, so a signed-out (or removed) account's stored
/// refresh token stops being usable even if later read from disk.
/// Callers treat every outcome as non-fatal: logout/removal proceeds on
/// local state regardless of what the server answers.
pub async fn fxa_revoke_refresh_token(refresh_token: &str) -> Result<(), FxaError> {
    if refresh_token.is_empty() {
        return Ok(());
    }
    let body = serde_json::json!({
        "client_id": FIREFOX_CLIENT_ID,
        "token": refresh_token,
        "token_type_hint": "refresh_token",
    });
    let url = format!("{}/oauth/token", endpoints::fxa_auth_server());
    let client = crate::http_client()?;
    let resp = crate::fastly::send_with_challenge(&url, || {
        endpoints::apply_fxa_headers(client.post(&url).json(&body))
    })
    .await
    .map_err(|e| {
        tod_core::log::warn_at(
            tod_core::log::Layer::Security,
            format!("FxA token revocation request failed: {e}"),
        );
        FxaError::from_challenge(e)
    })?;
    let status = resp.status();
    if status.is_success() {
        tod_core::log::info_at(tod_core::log::Layer::Security, "FxA refresh token revoked");
        Ok(())
    } else {
        let text = resp.text().await.unwrap_or_default();
        let error = parse_fxa_error(status.as_u16(), &text);
        tod_core::log::warn_at(
            tod_core::log::Layer::Security,
            format!(
                "FxA token revocation rejected (local sign-out still applies): {}",
                fxa_failure_summary(&error)
            ),
        );
        Err(error)
    }
}

pub async fn fetch_profile_email(access_token: &str) -> Result<String, FxaError> {
    let url = format!("{}/v1/profile", endpoints::profile_server());
    let client = crate::http_client()?;
    let resp = crate::fastly::send_with_challenge(&url, || {
        client
            .get(&url)
            .header("Authorization", format!("Bearer {access_token}"))
    })
    .await
    .map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Security,
            format!("FxA profile request failed: {e}"),
        );
        FxaError::from_challenge(e)
    })?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let error = parse_fxa_error(status.as_u16(), &text);
        tod_core::log::warn_at(
            tod_core::log::Layer::Security,
            format!(
                "FxA profile request rejected: {}",
                fxa_failure_summary(&error)
            ),
        );
        return Err(error);
    }
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Security,
            format!("FxA profile response was malformed: {e}"),
        );
        FxaError::Other(e.into())
    })?;
    tod_core::log::debug_at(
        tod_core::log::Layer::Security,
        "FxA profile response accepted",
    );
    Ok(v.get("email")
        .and_then(|e| e.as_str())
        .unwrap_or("")
        .to_string())
}

/// Full sign-in: login -> (verify if needed) -> OAuth token.
/// `verify_code` is the 6-digit code emailed to the account, if any.
pub async fn sign_in(
    email: &str,
    password: &str,
    verify_code: Option<&str>,
) -> Result<(TokenResponse, LoginResponse), FxaError> {
    let login = fxa_login(email, password).await?;
    let verified = if login.verified || login.session_token.is_empty() {
        true
    } else {
        match verify_code {
            Some(code) if !code.is_empty() => {
                fxa_verify_session(&login.session_token, code).await?;
                true
            }
            _ => {
                tod_core::log::info_at(
                    tod_core::log::Layer::Security,
                    "FxA sign-in requires an email verification code",
                );
                return Ok((
                    TokenResponse {
                        access_token: String::new(),
                        refresh_token: String::new(),
                        expires_in: 0,
                        scope: String::new(),
                        token_type: String::new(),
                    },
                    login,
                ));
            }
        }
    };
    if !verified {
        return Ok((
            TokenResponse {
                access_token: String::new(),
                refresh_token: String::new(),
                expires_in: 0,
                scope: String::new(),
                token_type: String::new(),
            },
            login,
        ));
    }
    let tok = fxa_oauth_token(&login.session_token).await?;
    tod_core::log::info_at(
        tod_core::log::Layer::Security,
        "FxA sign-in completed and the tunnel credential is ready",
    );
    Ok((tok, login))
}

#[cfg(test)]
mod tests {
    use super::{hawk_header, validate_hawk_construction};

    #[test]
    fn hawk_construction_probe_rejects_bad_url_and_accepts_valid() {
        // SEC-W-13: a construction failure must surface as a local error,
        // never as an empty Authorization header inside the retry closure.
        let key = [7u8; 32];
        assert!(validate_hawk_construction(
            "https://api.accounts.example/v1/oauth/token",
            "abcd",
            &key,
            "{}"
        )
        .is_ok());
        assert!(hawk_header(
            "POST",
            "https://api.accounts.example/v1/oauth/token",
            "abcd",
            &key,
            "{}"
        )
        .is_ok_and(|h| h.starts_with("Hawk ")));
        assert!(validate_hawk_construction("not a url", "abcd", &key, "{}").is_err());
        assert!(hawk_header("POST", "not a url", "abcd", &key, "{}").is_err());
    }
}
