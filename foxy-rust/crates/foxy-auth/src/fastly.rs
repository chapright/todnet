//! Fastly client challenge ("Client Challenge" / `_fs-ch-…`) solver.
//!
//! The edge in front of `api.accounts.firefox.com` (and `vpn.mozilla.org`)
//! answers unauthenticated API calls with HTTP 406 and no body once it decides
//! to challenge the client. It also serves a small challenge page on
//! `accounts.firefox.com`; answering its tasks installs a cookie that the API
//! then accepts. Without this, sign-in can never start on a network where the
//! challenge is active — the UI only sees "HTTP 406".
//!
//! Proof-of-work, PAT and browser-metric tasks are answered in process. When
//! the edge asks for an image captcha, [`solve`] returns [`Progress::Captcha`]
//! and the answer comes back through [`submit_captcha`]. The pending step
//! keeps the very same HTTP client that fetched the page: Fastly binds the
//! handshake to the edge connection, and a post-back on another pool is
//! answered with HTTP 400.
//!
//! This is a port of Go `internal/vpnclient/fastly.go`. The cookie jar lives
//! here so every control-plane request (`http_client`) carries the earned
//! cookie, and the solver shares that jar (the cookie is bound to the exit IP
//! and to the client that solved the challenge).
//!
//! Secrets: challenge scripts, tokens and cookies are never logged; only
//! lengths, types and status codes are.

use std::sync::{Arc, OnceLock};

use anyhow::Context;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::endpoints;

/// The FxA site host; the API host itself serves no challenge page.
const SITE_URL: &str = "https://accounts.firefox.com";

/// Follow-up challenge rounds the post-back may return ({ch, tok}).
const MAX_POST_BACK_ROUNDS: usize = 3;

/// How often one API call re-solves before the challenge is declared dead.
const MAX_ATTEMPTS: usize = 5;

/// Characters the challenge script's proof-of-work suffix is drawn from.
const POW_ALPHABET: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";

/// Cookies earned by the solver, shared with every control-plane request.
static JAR: OnceLock<Arc<reqwest::cookie::Jar>> = OnceLock::new();

/// The process-wide control-plane cookie jar.
pub fn cookie_jar() -> Arc<reqwest::cookie::Jar> {
    JAR.get_or_init(|| Arc::new(reqwest::cookie::Jar::default()))
        .clone()
}

/// Serializes challenge solves. Every control-plane caller shares one cookie
/// jar and pool, and Fastly binds a handshake to the connection that earned
/// it: two concurrent solves post back competing answers and can invalidate
/// each other's tokens, burning the retry budget for both. One solve at a
/// time; the waiter re-probes on its next attempt with the cookie the first
/// solver earned.
static SOLVE_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();

fn solve_lock() -> &'static tokio::sync::Mutex<()> {
    SOLVE_LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

#[derive(Debug, Deserialize, Clone)]
struct Challenge {
    ty: String,
    #[serde(default)]
    data: serde_json::Value,
}

#[derive(Debug, Default, Deserialize)]
struct PostBack {
    #[serde(default)]
    status: String,
    #[serde(default)]
    ch: Vec<Challenge>,
    #[serde(default)]
    tok: String,
}

enum SolveError {
    /// The host served ordinary content; try the next host.
    NoChallenge,
    Failed(anyhow::Error),
}

impl From<anyhow::Error> for SolveError {
    fn from(error: anyhow::Error) -> Self {
        SolveError::Failed(error)
    }
}

impl From<reqwest::Error> for SolveError {
    fn from(error: reqwest::Error) -> Self {
        SolveError::Failed(error.into())
    }
}

/// A challenge task that only a person can answer (an image captcha).
///
/// Fastly asks for one of these when its risk score for the exit IP is high
/// enough that proof-of-work alone is not convincing. The sign-in flow hands
/// the image to the interface, and the answer comes back through
/// [`submit_captcha`]; nothing about the task can be answered automatically.
#[derive(Clone)]
pub struct PendingCaptcha {
    image: String,
    base: String,
    prefix_url: String,
    token: String,
    answered: Vec<serde_json::Value>,
    remaining: Vec<Challenge>,
    /// The client that fetched this challenge. Fastly binds the handshake to
    /// the edge connection, so the answer must go out on the same pool.
    client: reqwest::Client,
}

/// Never print challenge tokens or answers, even with `{:?}`. Other error
/// types in this crate already redact their bodies; this one must too.
impl std::fmt::Debug for PendingCaptcha {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingCaptcha")
            .field("image_len", &self.image.len())
            .field("remaining", &self.remaining.len())
            .field("answered", &self.answered.len())
            .finish_non_exhaustive()
    }
}

impl PendingCaptcha {
    /// The captcha image as a `data:` URL, ready to be shown by the interface.
    pub fn image(&self) -> &str {
        &self.image
    }

    /// The characters in the image, for logs that must not contain the answer.
    pub fn is_empty(&self) -> bool {
        self.image.is_empty()
    }
}

/// What one run of the challenge handshake produced.
pub enum Progress {
    /// The edge accepted the answer and its cookie is now in the jar.
    Solved,
    /// The edge wants a person to read an image before it continues.
    Captcha(PendingCaptcha),
}

/// Why a request wrapped in [`send_with_challenge`] did not come back.
#[derive(Debug)]
pub enum ChallengeError {
    /// The edge wants an interactive captcha; the pending step is returned so
    /// the caller can show it and submit the answer later.
    NeedsCaptcha(Box<PendingCaptcha>),
    Other(anyhow::Error),
}

impl std::fmt::Display for ChallengeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChallengeError::NeedsCaptcha(_) => {
                f.write_str("Firefox's anti-bot check needs an interactive captcha")
            }
            ChallengeError::Other(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ChallengeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ChallengeError::NeedsCaptcha(_) => None,
            ChallengeError::Other(error) => Some(error.as_ref()),
        }
    }
}

impl From<anyhow::Error> for ChallengeError {
    fn from(error: anyhow::Error) -> Self {
        ChallengeError::Other(error)
    }
}

impl From<reqwest::Error> for ChallengeError {
    fn from(error: reqwest::Error) -> Self {
        ChallengeError::Other(error.into())
    }
}

/// Send a request, solving the Fastly challenge and retrying when the edge
/// answers 406. Every retry rebuilds the request from `build`, so the cookie
/// earned by the solver is attached by the shared jar.
pub async fn send_with_challenge(
    url: &str,
    build: impl Fn() -> reqwest::RequestBuilder,
) -> Result<reqwest::Response, ChallengeError> {
    for attempt in 1..=MAX_ATTEMPTS {
        let response = build().send().await?;
        if response.status() != reqwest::StatusCode::NOT_ACCEPTABLE {
            return Ok(response);
        }
        // The 406 body is empty or a challenge marker; it is not part of the
        // contract and must not leak into an error message.
        let _ = response.bytes().await;
        foxy_core::log::warn_at(
            foxy_core::log::Layer::Security,
            format!(
                "control-plane request answered HTTP 406; solving the Fastly anti-bot challenge (attempt {attempt}/{MAX_ATTEMPTS})"
            ),
        );
        match solve(url)
            .await
            .with_context(|| format!("the anti-bot challenge for {url} failed"))?
        {
            Progress::Solved => {}
            Progress::Captcha(pending) => {
                return Err(ChallengeError::NeedsCaptcha(Box::new(pending)))
            }
        }
    }
    Err(ChallengeError::Other(anyhow::anyhow!(
        "the anti-bot check could not be completed (the edge still answers HTTP 406 after {MAX_ATTEMPTS} attempts)"
    )))
}

/// Solve the challenge for `failing_url`'s host, falling back to the FxA site
/// host when the API host serves no challenge page.
pub async fn solve(failing_url: &str) -> anyhow::Result<Progress> {
    let _solve_guard = solve_lock().lock().await;
    let mut bases: Vec<String> = Vec::new();
    if let Ok(url) = reqwest::Url::parse(failing_url) {
        if let Some(host) = url.host_str() {
            let port = url.port().map(|p| format!(":{p}")).unwrap_or_default();
            bases.push(format!("{}://{host}{port}", url.scheme()));
        }
    }
    if !bases.iter().any(|base| base == SITE_URL) {
        bases.push(SITE_URL.to_string());
    }

    let mut last: Option<anyhow::Error> = None;
    for base in bases {
        match solve_on(&base).await {
            Ok(Progress::Solved) => {
                foxy_core::log::info_at(
                    foxy_core::log::Layer::Security,
                    format!("Fastly anti-bot challenge solved on {base}"),
                );
                return Ok(Progress::Solved);
            }
            Ok(Progress::Captcha(pending)) => {
                foxy_core::log::info_at(
                    foxy_core::log::Layer::Security,
                    format!("Fastly anti-bot challenge on {base} requires an interactive captcha"),
                );
                return Ok(Progress::Captcha(pending));
            }
            Err(SolveError::NoChallenge) => continue,
            Err(SolveError::Failed(error)) => last = Some(error),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("no host served the anti-bot challenge page")))
}

/// Answer the captcha shown earlier and continue the handshake.
///
/// Returns the next step: either the edge accepted the answer, or it asked for
/// another image (Fastly rotates the task on a wrong answer).
pub async fn submit_captcha(pending: &PendingCaptcha, answer: &str) -> anyhow::Result<Progress> {
    let http = pending.client.clone();
    let mut answered = pending.answered.clone();
    let mut remaining = pending.remaining.clone();
    if !matches!(remaining.first(), Some(Challenge { ty, .. }) if ty == "captcha") {
        anyhow::bail!("the pending anti-bot step is not a captcha");
    }
    remaining.remove(0);
    answered.push(serde_json::json!({ "ty": "captcha", "answer": answer.trim() }));
    drive(
        &http,
        &pending.base,
        &pending.prefix_url,
        pending.token.clone(),
        answered,
        remaining,
        1,
    )
    .await
    .map_err(solve_error)
}

async fn solve_on(base: &str) -> Result<Progress, SolveError> {
    let http = crate::http_client()?;
    let page_url = format!("{base}/");
    let page = get_text(&http, &page_url).await?;
    // The challenge page is tiny and identifies itself; the real page does not.
    if !(page.contains("/_fs-ch-") && page.contains("Client Challenge")) {
        return Err(SolveError::NoChallenge);
    }

    let prefix = challenge_prefix(&page)
        .ok_or_else(|| anyhow::anyhow!("the challenge asset prefix was not found"))?;
    let prefix_url = format!("{base}{prefix}");
    let script = get_text(&http, &format!("{prefix_url}/script.js")).await?;
    let (challenges, token) = parse_init(&script)
        .ok_or_else(|| anyhow::anyhow!("the challenge init call was not found in the script"))?;
    foxy_core::log::debug_at(
        foxy_core::log::Layer::Security,
        format!(
            "Fastly challenge on {base}: prefix present, {} task(s), token_len={}",
            challenges.len(),
            token.len()
        ),
    );
    for challenge in &challenges {
        foxy_core::log::debug_at(
            foxy_core::log::Layer::Security,
            format!("Fastly challenge task type {:?}", challenge.ty),
        );
    }

    drive(&http, base, &prefix_url, token, Vec::new(), challenges, 1).await
}

/// Answer every task that can be answered in process, ask for a captcha when
/// one appears, and post the answers until the edge declares success.
#[allow(clippy::too_many_arguments)]
async fn drive(
    http: &reqwest::Client,
    base: &str,
    prefix_url: &str,
    mut token: String,
    mut answered: Vec<serde_json::Value>,
    mut remaining: Vec<Challenge>,
    mut round: usize,
) -> Result<Progress, SolveError> {
    let page_url = format!("{base}/");
    loop {
        while let Some(challenge) = remaining.first().cloned() {
            if challenge.ty == "captcha" {
                return Ok(Progress::Captcha(PendingCaptcha {
                    image: challenge
                        .data
                        .get("image_b64")
                        .and_then(|value| value.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    base: base.to_string(),
                    prefix_url: prefix_url.to_string(),
                    token,
                    answered,
                    remaining,
                    client: http.clone(),
                }));
            }
            foxy_core::log::debug_at(
                foxy_core::log::Layer::Security,
                format!(
                    "Fastly challenge round {round}: answering task {challenge:?}",
                    challenge = challenge.ty
                ),
            );
            answered.push(answer_task(http, base, prefix_url, &token, &challenge).await?);
            remaining.remove(0);
        }

        let body = serde_json::json!({ "token": token, "data": answered });
        let response = http
            .post(format!("{prefix_url}/fst-post-back"))
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::ACCEPT, "application/json")
            .header(
                reqwest::header::USER_AGENT,
                endpoints::FASTLY_SOLVER_USER_AGENT,
            )
            .json(&body)
            .send()
            .await?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(SolveError::Failed(anyhow::anyhow!(
                "the challenge post-back returned HTTP {}",
                status.as_u16()
            )));
        }
        let post: PostBack = serde_json::from_str(&text)
            .map_err(|e| anyhow::anyhow!("the challenge post-back response was unreadable: {e}"))?;
        foxy_core::log::debug_at(
            foxy_core::log::Layer::Security,
            format!(
                "Fastly challenge round {round}/{MAX_POST_BACK_ROUNDS}: status={:?} next={} token_len={}",
                post.status,
                post.ch.len(),
                post.tok.len()
            ),
        );
        if post.status == "success" {
            // The cookie is bound to the exit IP; probe before declaring
            // victory so a rotation between solving and the API call is
            // reported instead of retried forever.
            let probe = get_text(http, &page_url).await?;
            if probe.contains("/_fs-ch-") && probe.contains("Client Challenge") {
                return Err(SolveError::Failed(anyhow::anyhow!(
                    "the challenge cookie was not accepted on this exit IP"
                )));
            }
            return Ok(Progress::Solved);
        }
        if post.ch.is_empty() || post.tok.is_empty() {
            return Err(SolveError::Failed(anyhow::anyhow!(
                "the challenge post-back returned neither success nor a follow-up task (the answer was likely rejected)"
            )));
        }
        round += 1;
        if round > MAX_POST_BACK_ROUNDS {
            return Err(SolveError::Failed(anyhow::anyhow!(
                "the challenge did not complete within {MAX_POST_BACK_ROUNDS} rounds"
            )));
        }
        token = post.tok;
        answered.clear();
        remaining = post.ch;
    }
}

fn solve_error(error: SolveError) -> anyhow::Error {
    match error {
        SolveError::NoChallenge => anyhow::anyhow!("no host served the anti-bot challenge page"),
        SolveError::Failed(error) => error,
    }
}

async fn answer_task(
    http: &reqwest::Client,
    base: &str,
    prefix_url: &str,
    token: &str,
    challenge: &Challenge,
) -> Result<serde_json::Value, SolveError> {
    match challenge.ty.as_str() {
        "pow" => {
            let pow = &challenge.data;
            let field = |name: &str| {
                pow.get(name)
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string()
            };
            let base_string = field("base");
            let target = field("hash");
            let answer = solve_pow(&base_string, &target).ok_or_else(|| {
                anyhow::anyhow!("no proof-of-work answer found for the challenge base")
            })?;
            Ok(serde_json::json!({
                "ty": "pow",
                "base": base_string,
                "answer": answer,
                "hmac": field("hmac"),
                "expires": field("expires"),
            }))
        }
        "pat" => {
            let auth = fetch_pat(http, base, prefix_url, token).await?;
            Ok(serde_json::json!({ "ty": "pat", "auth": auth }))
        }
        "clientmetrics" => Ok(serde_json::json!({
            "ty": "clientmetrics",
            "webdriver": false,
            "bot_detection_result": { "bot_detected": false, "bot_kind": null },
            "browser_metrics": { "client_data": "{}", "error_trace": null },
            "detector_results": {},
            "v": 2,
        })),
        other => Err(SolveError::Failed(anyhow::anyhow!(
            "unsupported anti-bot task type {other:?}"
        ))),
    }
}

/// Ask for a Private Access Token. A 401/400 means the client cannot mint one
/// (a browser-platform feature); the empty answer makes Fastly fall back to
/// the solvable task instead.
async fn fetch_pat(
    http: &reqwest::Client,
    base: &str,
    prefix_url: &str,
    token: &str,
) -> Result<String, SolveError> {
    let mut url = reqwest::Url::parse(&format!("{prefix_url}/pat"))
        .map_err(|e| anyhow::anyhow!("invalid PAT URL: {e}"))?;
    url.query_pairs_mut().append_pair("token", token);
    let response = http
        .post(url)
        .header(reqwest::header::ACCEPT, "text/plain")
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(
            reqwest::header::USER_AGENT,
            endpoints::FASTLY_SOLVER_USER_AGENT,
        )
        .header(reqwest::header::ORIGIN, base)
        .send()
        .await?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if status.as_u16() == 401 || status.as_u16() == 400 {
        return Ok(String::new());
    }
    if !status.is_success() {
        return Err(SolveError::Failed(anyhow::anyhow!(
            "the PAT request returned HTTP {}",
            status.as_u16()
        )));
    }
    #[derive(Deserialize)]
    struct Pat {
        #[serde(default)]
        auth: String,
    }
    let pat: Pat = serde_json::from_str(&text)
        .map_err(|e| anyhow::anyhow!("the PAT response was unreadable: {e}"))?;
    Ok(pat.auth)
}

/// Fetch a challenge asset with the browser identity the challenge expects.
async fn get_text(http: &reqwest::Client, url: &str) -> Result<String, SolveError> {
    let response = http
        .get(url)
        .header(
            reqwest::header::USER_AGENT,
            endpoints::FASTLY_SOLVER_USER_AGENT,
        )
        .header(
            reqwest::header::ACCEPT,
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .send()
        .await?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(SolveError::Failed(anyhow::anyhow!(
            "the challenge asset returned HTTP {}",
            status.as_u16()
        )));
    }
    Ok(text)
}

/// The `/_fs-ch-…` asset prefix advertised by the challenge page.
fn challenge_prefix(page: &str) -> Option<String> {
    let start = page.find("/_fs-ch-")?;
    let rest = &page[start + 2..];
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
        .unwrap_or(rest.len());
    if end <= "fs-ch-".len() {
        return None;
    }
    Some(format!("/_{}", &rest[..end]))
}

/// Extract the task list and token from the trailing `init([...], "token")`
/// call. Returns the last parseable call, like the Go solver.
fn parse_init(script: &str) -> Option<(Vec<Challenge>, String)> {
    const CALL: &str = "init(";
    let mut end = script.len();
    while let Some(index) = script[..end].rfind(CALL) {
        if let Some(parsed) = parse_init_at(script, index + CALL.len()) {
            return Some(parsed);
        }
        end = index;
    }
    None
}

fn parse_init_at(script: &str, start: usize) -> Option<(Vec<Challenge>, String)> {
    let bytes = script.as_bytes();
    let mut index = start;
    while index < bytes.len() && (bytes[index] as char).is_ascii_whitespace() {
        index += 1;
    }
    if *bytes.get(index)? != b'[' {
        return None;
    }
    let close = scan_array(bytes, index)?;
    let challenges: Vec<Challenge> = serde_json::from_str(&script[index..=close]).ok()?;
    let (token, _) = scan_string(bytes, close + 1)?;
    Some((challenges, token))
}

/// Index of the `]` that closes the array starting at `start`, skipping over
/// string contents so brackets inside payloads do not confuse the count.
fn scan_array(bytes: &[u8], start: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, byte) in bytes[start..].iter().enumerate() {
        if in_string {
            match byte {
                b'\\' if !escaped => escaped = true,
                b'"' if !escaped => in_string = false,
                _ => escaped = false,
            }
            continue;
        }
        match byte {
            b'"' => in_string = true,
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(start + offset);
                }
            }
            _ => {}
        }
    }
    None
}

/// Read the next double-quoted string after `start`.
fn scan_string(bytes: &[u8], start: usize) -> Option<(String, usize)> {
    let mut index = start;
    while index < bytes.len() && !matches!(bytes[index], b'"' | b'[' | b']') {
        index += 1;
    }
    if *bytes.get(index)? != b'"' {
        return None;
    }
    index += 1;
    let begin = index;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'"' => {
                let text = std::str::from_utf8(&bytes[begin..index]).ok()?.to_string();
                return Some((text, index + 1));
            }
            _ => index += 1,
        }
    }
    None
}

/// The challenge script brute-forces a two-character suffix such that
/// `SHA256(base + suffix)` equals the advertised hash (62² candidates).
fn solve_pow(base: &str, target_hex: &str) -> Option<String> {
    let target = hex::decode(target_hex).ok()?;
    if target.len() != 32 {
        return None;
    }
    let alphabet: Vec<char> = POW_ALPHABET.chars().collect();
    for first in &alphabet {
        for second in &alphabet {
            let mut candidate = String::with_capacity(base.len() + 2);
            candidate.push_str(base);
            candidate.push(*first);
            candidate.push(*second);
            if Sha256::digest(candidate.as_bytes()).as_slice() == target.as_slice() {
                return Some(format!("{first}{second}"));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_asset_prefix() {
        let page = r#"<link href="/_fs-ch-1T1wmsGaOgGaSxcX/assets/styles.css" rel="stylesheet" />"#;
        assert_eq!(
            challenge_prefix(page).as_deref(),
            Some("/_fs-ch-1T1wmsGaOgGaSxcX")
        );
        assert!(challenge_prefix("<html>ordinary</html>").is_none());
    }

    #[test]
    fn parses_init_call() {
        let script =
            r#"other(); init([{"ty":"pow","data":{"base":"b","hash":"h"}}], "tok", "/_fs-ch-x");"#;
        let (challenges, token) = parse_init(script).expect("init call");
        assert_eq!(challenges.len(), 1);
        assert_eq!(challenges[0].ty, "pow");
        assert_eq!(token, "tok");
    }

    #[test]
    fn parses_init_with_brackets_inside_strings() {
        let script = r#"init([{"ty":"pow","data":{"base":"a]b[","hash":"h"}}], "t", "p")"#;
        let (challenges, token) = parse_init(script).expect("init call");
        assert_eq!(challenges[0].data["base"], "a]b[");
        assert_eq!(token, "t");
    }

    #[test]
    fn solves_two_character_proof_of_work() {
        let base = "base-";
        let candidate = format!("{base}ab");
        let digest = hex::encode(Sha256::digest(candidate.as_bytes()));
        assert_eq!(solve_pow(base, &digest).as_deref(), Some("ab"));
        assert!(solve_pow(base, "not-a-hash").is_none());
    }
}
