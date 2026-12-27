//! Control-plane HTTP server (Axum).
//!
//! Every route from Go `Server.Handler()` is served here with the same
//! method + JSON shape. Window/tray/elevate routes are delegated to
//! hooks set by the host app (Windows shell / Android shell).

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use tod_auth::{guardian, serverlist};
use tod_core::accounts::{Account, AccountStore};
use tod_core::settings::{Settings, Store};
use tod_core::{Auth, ConnState, Location, Status};
use tod_net::engine::{ConnectConfig, Engine};
use tod_net::latency::LatencyCache;

/// Header the embedded page and the native shell use to prove the request
/// came from us. Random per process, never logged.
pub const API_TOKEN_HEADER: &str = "x-todnet-token";
/// File the native shell reads when it needs to talk to an already-running
/// instance (single-instance `/api/show`).
pub const API_TOKEN_FILE: &str = "api-token";

pub type SimpleHostHook = Box<dyn Fn() + Send + Sync>;
pub type ElevateHostHook = Box<dyn Fn() -> Result<(), String> + Send + Sync>;
pub type WindowHostHook = Box<dyn Fn(WindowRequest) -> Result<WindowReply, String> + Send + Sync>;
pub type LaunchAtStartupHook = Box<dyn Fn(bool) -> Result<(), String> + Send + Sync>;
pub type BrowseExeHook = Box<dyn Fn() -> Result<Option<String>, String> + Send + Sync>;

#[derive(Clone)]
pub struct HostHooks {
    pub on_show: Arc<Mutex<Option<SimpleHostHook>>>,
    pub on_ready: Arc<Mutex<Option<SimpleHostHook>>>,
    pub on_quit: Arc<Mutex<Option<SimpleHostHook>>>,
    /// Fired when a tray notice is posted, so the shell can wake its event
    /// loop instead of polling for the notice.
    pub on_tray_notice: Arc<Mutex<Option<SimpleHostHook>>>,
    /// Elevation runs through this hook: `Ok` means the elevated copy is
    /// on its way (UAC accepted) and the caller may shut down, `Err` is
    /// what the interface shows (UAC declined, platform cannot raise).
    pub on_elevate: Arc<Mutex<Option<ElevateHostHook>>>,
    /// Window operations run through this hook and answer; the payload it
    /// returns is what `/api/window` sends, mirroring the Go server, which
    /// replies with the window state after the action so the interface
    /// draws fresh maximise/restore glyphs at once.
    pub on_window: Arc<Mutex<Option<WindowHostHook>>>,
    /// Apply a launch-at-startup change to the platform's autostart entry.
    pub on_launch_at_startup: Arc<Mutex<Option<LaunchAtStartupHook>>>,
    /// Open a native file picker for `.exe` files (Windows only).
    pub on_browse_exe: Arc<Mutex<Option<BrowseExeHook>>>,
}

/// Native-window actions shared by the HTTP contract and the desktop shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WindowAction {
    Minimize,
    Maximize,
    Unmaximize,
    Restore,
    ToggleMaximize,
    Close,
    Drag,
    Resize,
    /// UI-54 (LP-W-09): show the native system menu (Alt+Space affordance).
    SystemMenu,
}

impl WindowAction {
    /// Drag and resize enter Win32's modal move/size loop, which blocks the
    /// event-loop thread until the mouse is released. The shell must reply to
    /// the HTTP request before entering it.
    pub fn is_modal(self) -> bool {
        matches!(self, Self::Drag | Self::Resize | Self::SystemMenu)
    }
}

/// The edge or corner used for a native resize operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResizeEdge {
    Left,
    Right,
    Top,
    TopLeft,
    TopRight,
    Bottom,
    BottomLeft,
    BottomRight,
}

/// The `/api/window` request. The browser and the Go implementation use a
/// flat shape (`{"action":"resize","edge":"left"}`); keeping that exact
/// contract avoids silently losing the resize edge.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowRequest {
    pub action: WindowAction,
    #[serde(default)]
    pub edge: Option<ResizeEdge>,
}

impl WindowRequest {
    pub fn validate(&self) -> Result<(), String> {
        match self.action {
            WindowAction::Resize => self
                .edge
                .ok_or_else(|| "a resize action needs an edge".to_string())
                .map(|_| ()),
            _ => {
                if self.edge.is_some() {
                    Err("only a resize action can carry an edge".to_string())
                } else {
                    Ok(())
                }
            }
        }
    }
}

/// The state returned after a native-window action.
#[derive(Debug, Clone, Serialize)]
pub struct WindowReply {
    pub ok: bool,
    pub maximized: bool,
}

impl Default for HostHooks {
    fn default() -> Self {
        Self {
            on_show: Arc::new(Mutex::new(None)),
            on_ready: Arc::new(Mutex::new(None)),
            on_quit: Arc::new(Mutex::new(None)),
            on_tray_notice: Arc::new(Mutex::new(None)),
            on_elevate: Arc::new(Mutex::new(None)),
            on_window: Arc::new(Mutex::new(None)),
            on_launch_at_startup: Arc::new(Mutex::new(None)),
            on_browse_exe: Arc::new(Mutex::new(None)),
        }
    }
}

/// SEC-W-12: exponential backoff after repeated sign-in failures, so a
/// token holder cannot hammer FxA attempts through this client unbounded.
/// Pure state machine (clock injected) for unit tests.
#[derive(Debug, Default)]
pub struct LoginThrottle {
    failures: u32,
    blocked_until: Option<std::time::Instant>,
}

impl LoginThrottle {
    /// Remaining block time, if a new attempt must wait.
    fn retry_after(&self, now: std::time::Instant) -> Option<Duration> {
        self.blocked_until
            .filter(|until| *until > now)
            .map(|until| until.duration_since(now))
    }

    fn record_failure(&mut self, now: std::time::Instant) {
        self.failures = self.failures.saturating_add(1);
        if self.failures >= 3 {
            // 3rd failure -> 2s, then doubling, capped at 60s.
            let shift = (self.failures - 2).min(6);
            let secs = (1u64 << shift).min(60);
            self.blocked_until = Some(now + Duration::from_secs(secs));
        }
    }

    fn record_success(&mut self) {
        self.failures = 0;
        self.blocked_until = None;
    }
}

pub struct AppState {
    pub engine: Arc<Engine>,
    pub settings: Arc<Store>,
    pub inner: Mutex<ServerInner>,
    pub hooks: HostHooks,
    pub latency: Arc<LatencyCache>,
    /// The desktop shell publishes the real native-window state so polling
    /// `/api/state` cannot overwrite a maximized window's title-bar glyph.
    pub window_maximized: AtomicBool,
    pub tray_notice: Mutex<(String, String)>,
    pub version: String,
    pub platform: String,
    /// Whether the native window really is rounded (Windows 11+): the
    /// interface skips its tab-hairline fallback when it is. Rust code
    /// other than the platform app cannot know, so it starts false and the
    /// app sets it before the server is used, like the Go build did.
    pub rounded: AtomicBool,
    /// The one authoritative location snapshot. It is published only after
    /// the server list has been fetched and flattened successfully.
    pub location_cache: Mutex<LocationSnapshot>,
    /// Serializes location refreshes. Callers wait for the in-flight fetch
    /// and then receive its published snapshot instead of an empty list.
    pub location_refresh: tokio::sync::Mutex<()>,
    /// Serializes token refresh: FxA rotates refresh tokens on use, so two
    /// concurrent refreshes with the same token would invalidate each other.
    pub refresh_lock: tokio::sync::Mutex<()>,
    /// Only one edge-latency probe batch may run at a time. Every Locations
    /// visit used to spawn a full fan-out and bump the revision again.
    pub probe_lock: tokio::sync::Mutex<()>,
    /// Serializes settings POSTs: the handler is a read-modify-write (clone
    /// current, patch, save, maybe roll back). Two concurrent POSTs based on
    /// the same snapshot silently clobbered each other's fields, and a
    /// rollback could restore a stale snapshot over a concurrent save.
    pub settings_lock: tokio::sync::Mutex<()>,
    /// CQ-W-04: serializes account mutations that persist to disk. Held across
    /// mutation -> snapshot -> blocking write so an older snapshot can never
    /// overwrite a newer one, while `inner` is released before the disk flush
    /// so `/api/state` readers never wait behind it.
    pub accounts_lock: tokio::sync::Mutex<()>,
    /// Lightweight diagnostics counters for the rate-limited /api/metrics.
    pub metric_location_refresh: std::sync::atomic::AtomicU64,
    pub metric_probe_batches: std::sync::atomic::AtomicU64,
    pub metric_hook_timeouts: std::sync::atomic::AtomicU64,
    pub metrics_last_read: Mutex<Option<std::time::Instant>>,
    pub started_at: std::time::Instant,
    /// When the live allowance was last copied into the saved account. The
    /// sidebar and the Home tile must agree, and the periodic state poll is
    /// not a good reason to rewrite `accounts.json` every second.
    pub quota_saved: Mutex<Option<std::time::Instant>>,
    /// Per-process secret, rotated on logout/account switch (SEC-A-06).
    /// Delivered to the native WebView as an httpOnly cookie set on the
    /// boot-authorized page (never in the DOM) and required — as that
    /// cookie or the `x-todnet-token` header — on every `/api/*` call, so
    /// a page from another origin cannot drive the local VPN even though
    /// the control server listens on loopback.
    pub api_token: Mutex<String>,
    /// SEC-W-12: in-process sign-in backoff (see LoginThrottle).
    pub login_throttle: Mutex<LoginThrottle>,
    /// The `Host` header of the listener, filled in by `serve()`. Requests
    /// bearing a different Host (DNS rebinding) or an Origin that disagrees
    /// with it (cross-origin POST) are rejected.
    pub api_host: Mutex<String>,
}

impl AppState {
    /// True when an active account is currently signed in.
    pub fn is_signed_in(&self) -> bool {
        self.inner.lock().user.signed_in
    }
}

pub struct ServerInner {
    accounts: AccountStore,
    auth: Option<Auth>,
    email: String,
    user: UserInfo,
    pending: String, // session token awaiting verification
    pending_email: String,
    /// Bumped whenever a new sign-in attempt starts or the signed-in
    /// identity changes (login, logout, switch, removal of the active
    /// account). Verify/captcha/connect continuations snapshot it before
    /// awaiting the network and refuse to act when it has moved: without
    /// it, a slow `/api/verify` for attempt A would clear attempt B's
    /// pending session and sign A in underneath the newer attempt.
    login_generation: u64,
    /// An interactive anti-bot step: Firefox's edge sometimes asks a person
    /// to read an image before it accepts a sign-in. Kept while the UI shows
    /// it; it holds no password or FxA token value.
    captcha: Option<tod_auth::fastly::PendingCaptcha>,
}

#[derive(Clone, Default)]
pub struct LocationSnapshot {
    pub locations: Vec<Location>,
    pub refreshed_at: Option<DateTime<Utc>>,
    /// Remote Settings ETag for `If-None-Match` conditional refreshes.
    pub etag: Option<String>,
    /// Monotonically increasing snapshot version. The Locations endpoint
    /// keeps its raw-array body, so the version travels in a response header
    /// and lets the frontend reject an older response that arrives late.
    pub revision: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserInfo {
    #[serde(rename = "signedIn")]
    pub signed_in: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub email: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub uid: i64,
    pub subscribed: bool,
    #[serde(rename = "maxBytes", skip_serializing_if = "is_zero")]
    pub max_bytes: i64,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountView {
    pub email: String,
    pub label: String,
    pub active: bool,
    pub subscribed: bool,
    #[serde(rename = "maxBytes", skip_serializing_if = "is_zero")]
    pub max_bytes: i64,
    #[serde(rename = "quotaLeft", skip_serializing_if = "is_zero")]
    pub quota_left: i64,
    #[serde(rename = "quotaMax", skip_serializing_if = "is_zero")]
    pub quota_max: i64,
    #[serde(rename = "quotaAt", skip_serializing_if = "Option::is_none")]
    pub quota_at: Option<String>,
    #[serde(
        rename = "quotaUnlimited",
        default,
        skip_serializing_if = "std::ops::Not::not"
    )]
    pub quota_unlimited: bool,
    pub exhausted: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VersionInfo {
    pub version: String,
    pub platform: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateResponse {
    pub status: Status,
    pub settings: Settings,
    pub user: UserInfo,
    pub accounts: Vec<AccountView>,
    pub locations: Vec<Location>,
    #[serde(rename = "locationsRevision")]
    pub locations_revision: u64,
    /// RES-W-02: true when the client presented the current revision and
    /// `locations` was omitted from this response (client keeps its copy).
    #[serde(rename = "locationsOmitted", skip_serializing_if = "is_false")]
    pub locations_omitted: bool,
    /// Set when settings.json existed but could not be read. The UI shows it
    /// so a permissions error is not mistaken for a reset configuration.
    #[serde(rename = "settingsError", skip_serializing_if = "Option::is_none")]
    pub settings_error: Option<String>,
    pub version: String,
    pub platform: String,
    #[serde(rename = "proxyOwned")]
    pub proxy_owned: bool,
    pub elevated: bool,
    pub maximized: bool,
    pub rounded: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

pub fn new_state(
    engine: Arc<Engine>,
    settings: Arc<Store>,
    version: String,
    platform: String,
    hooks: HostHooks,
) -> Arc<AppState> {
    let accounts = AccountStore::load().unwrap_or_default();
    let (auth, email, user) = if accounts.signed_out {
        (None, String::new(), UserInfo::default())
    } else {
        accounts
            .active_account()
            .map(|a| {
                (
                    Some(auth_from_account(a)),
                    a.email.clone(),
                    user_from_account(a),
                )
            })
            .unwrap_or((None, String::new(), UserInfo::default()))
    };
    let s = Arc::new(AppState {
        engine,
        settings,
        inner: Mutex::new(ServerInner {
            accounts,
            auth,
            email,
            user,
            pending: String::new(),
            pending_email: String::new(),
            login_generation: 0,
            captcha: None,
        }),
        hooks,
        latency: Arc::new(LatencyCache::default()),
        window_maximized: AtomicBool::new(false),
        tray_notice: Mutex::new((String::new(), String::new())),
        version,
        platform,
        rounded: AtomicBool::new(false),
        location_cache: Mutex::new(load_location_snapshot()),
        location_refresh: tokio::sync::Mutex::new(()),
        refresh_lock: tokio::sync::Mutex::new(()),
        probe_lock: tokio::sync::Mutex::new(()),
        settings_lock: tokio::sync::Mutex::new(()),
        accounts_lock: tokio::sync::Mutex::new(()),
        metric_location_refresh: std::sync::atomic::AtomicU64::new(0),
        metric_probe_batches: std::sync::atomic::AtomicU64::new(0),
        metric_hook_timeouts: std::sync::atomic::AtomicU64::new(0),
        metrics_last_read: Mutex::new(None),
        started_at: std::time::Instant::now(),
        quota_saved: Mutex::new(None),
        api_token: Mutex::new(new_api_token()),
        login_throttle: Mutex::new(LoginThrottle::default()),
        api_host: Mutex::new(String::new()),
    });
    // Wire FxA token refresh into the engine so long-lived sessions,
    // rebuilds, and intended-config auto-retries do not die when the
    // connect-time access token expires.
    let weak = Arc::downgrade(&s);
    s.engine.set_auth_refresh_hook(Arc::new(move || {
        let weak = weak.clone();
        Box::pin(async move {
            let state = weak.upgrade()?;
            ensure_valid_auth(&state, "").await
        })
    }));
    // Nothing here touches the network on purpose. This runs before the native
    // window exists, and the first outbound name resolution of a fresh process
    // can freeze every thread for seconds on some machines (a stalled resolver
    // or a filtering driver suspends the whole process, not just the calling
    // task). An eager server-list or entitlement fetch here turned that into an
    // empty window that took ~10 s to paint anything.
    //
    // Instead: the last server list is read from disk above, the list is
    // fetched when `/api/locations` asks for it (or when a connect finds no
    // cache), and the saved entitlement/quota in `accounts.json` is refreshed
    // at login and by `/api/check-accounts`.
    s
}

fn auth_from_account(a: &Account) -> Auth {
    Auth {
        access_token: a.tokens.access_token.clone(),
        refresh_token: a.tokens.refresh_token.clone(),
        expires_in: a.tokens.expires_in,
        obtained_at: a
            .tokens
            .obtained_at
            .clone()
            .unwrap_or_else(|| Utc::now().to_rfc3339()),
    }
}

pub fn user_from_account(a: &Account) -> UserInfo {
    UserInfo {
        signed_in: true,
        email: a.email.clone(),
        uid: a.uid,
        subscribed: a.subscribed,
        max_bytes: a.max_bytes,
    }
}

pub fn router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/state", get(handle_state))
        .route("/api/status", get(handle_status))
        .route("/api/login", post(handle_login))
        .route("/api/login/captcha", post(handle_login_captcha))
        .route("/api/verify", post(handle_verify))
        .route("/api/verify/continue", post(handle_verify_continue))
        .route("/api/logout", post(handle_logout))
        .route("/api/accounts/switch", post(handle_switch_account))
        .route("/api/accounts/remove", post(handle_remove_account))
        .route("/api/accounts/check", post(handle_check_accounts))
        .route("/api/connect", post(handle_connect))
        .route("/api/cancel", post(handle_cancel))
        .route("/api/disconnect", post(handle_disconnect))
        .route("/api/open-url", post(handle_open_url))
        .route(
            "/api/settings",
            get(handle_settings_get).post(handle_settings_post),
        )
        .route("/api/locations", get(handle_locations))
        .route("/api/processes", get(handle_processes))
        .route("/api/processes/icons", post(handle_processes_icons))
        .route("/api/processes/browse", post(handle_processes_browse))
        .route("/api/logs", get(handle_logs))
        .route("/api/diagnostics", get(handle_diagnostics))
        .route("/api/metrics", get(handle_metrics))
        .route("/api/show", post(handle_show))
        .route("/api/ready", post(handle_ready))
        .route("/api/quit", post(handle_quit))
        .route("/api/elevate", post(handle_elevate))
        .route("/api/window", post(handle_window))
        .route("/api/tray-notice", post(handle_tray_notice))
        .fallback(get(serve_static))
        // SEC-W-12: explicit request-body ceiling (axum's Json default is
        // 2 MiB and not app-tuned). Every control-plane body is far below
        // this; oversize payloads are rejected before any handler runs.
        .layer(axum::extract::DefaultBodyLimit::max(256 * 1024))
        // Layers added last run first: the logger sees rejected requests too.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_local_token,
        ))
        .layer(axum::middleware::from_fn(log_api_request))
        .with_state(state)
}

fn add_minor_security_headers(headers: &mut axum::http::HeaderMap) {
    headers.insert(
        axum::http::header::HeaderName::from_static("x-content-type-options"),
        axum::http::HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        axum::http::header::HeaderName::from_static("referrer-policy"),
        axum::http::HeaderValue::from_static("no-referrer"),
    );
}

fn api_json<T: Serialize>(v: T) -> Response {
    let mut res = Json(v).into_response();
    res.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    add_minor_security_headers(res.headers_mut());
    res
}

fn api_err(status: StatusCode, msg: impl Into<String>) -> Response {
    api_err_code(status, msg, "")
}

fn api_err_code(status: StatusCode, msg: impl Into<String>, code: &str) -> Response {
    let msg = msg.into();
    let body = if code.is_empty() {
        serde_json::json!({ "error": msg })
    } else {
        serde_json::json!({ "error": msg, "code": code })
    };
    let mut res = (status, Json(body)).into_response();
    res.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    add_minor_security_headers(res.headers_mut());
    res
}

/// CQ-W-01: a failed `accounts.save()` after a token rotation is fatal to
/// the *next* launch (FxA has already invalidated the on-disk refresh
/// token), so token-bearing saves must never be discarded silently. The
/// stable `save-failed` code lets the UI map it to a localised message.
fn account_save_err(what: &str, e: &anyhow::Error) -> Response {
    api_err_code(
        StatusCode::INTERNAL_SERVER_ERROR,
        format!("could not save {what}: {e}"),
        "save-failed",
    )
}

#[cfg(test)]
type AccountsSaveHook = Arc<dyn Fn() -> anyhow::Result<()> + Send + Sync>;

#[cfg(test)]
static ACCOUNTS_SAVE_HOOK: Mutex<Option<AccountsSaveHook>> = Mutex::new(None);
#[cfg(test)]
static ACCOUNTS_SAVE_HOOK_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// CQ-W-04: persist the *current* account store without holding `inner`
/// across the synchronous file/secret writes and without blocking a Tokio
/// worker. Callers must hold `accounts_lock`; re-snapshotting under that lock
/// ensures a stale copy can never overwrite a concurrent update (e.g. the
/// quota sync from `/api/state`).
async fn persist_accounts(s: &AppState) -> anyhow::Result<()> {
    #[cfg(not(test))]
    let snapshot = { s.inner.lock().accounts.clone() };
    #[cfg(test)]
    let _ = s;
    #[cfg(test)]
    let hook = ACCOUNTS_SAVE_HOOK.lock().clone();
    tokio::task::spawn_blocking(move || {
        #[cfg(test)]
        if let Some(hook) = hook {
            return hook();
        }
        #[cfg(test)]
        {
            Err(anyhow::anyhow!(
                "refusing to write real AppData accounts.json in unit test without ACCOUNTS_SAVE_HOOK"
            ))
        }
        #[cfg(not(test))]
        snapshot.save()
    })
    .await
    .map_err(|e| anyhow::anyhow!("account save task failed: {e}"))?
}

/// CQ-W-04: settings POSTs are already serialized by `settings_lock`; keep the
/// write itself off the Tokio worker pool so an AV-scanned disk flush cannot
/// stall other `/api/*` handlers.
async fn persist_settings(store: Arc<Store>, next: Settings) -> anyhow::Result<()> {
    tokio::task::spawn_blocking(move || store.save(next))
        .await
        .map_err(|e| anyhow::anyhow!("settings save task failed: {e}"))?
}

/// Record the control-plane boundary: method, path, status and latency.
/// Request bodies and query strings are deliberately excluded because they
/// can contain credentials or account identifiers.
async fn log_api_request(req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let started = std::time::Instant::now();
    let response = next.run(req).await;
    tod_core::log::debug_at(
        tod_core::log::Layer::Application,
        format!(
            "api request method={method} path={path} status={} duration_ms={}",
            response.status().as_u16(),
            started.elapsed().as_millis()
        ),
    );
    response
}

/// SEC-A-06: httpOnly cookie carrying the boot credential to the native
/// WebView. Set on the boot-authorized HTML response (and refreshed on
/// token rotation), sent automatically on same-origin subresource/API
/// requests, and never readable from page JavaScript — the token no
/// longer lives in the DOM. Header credentials remain accepted for the
/// native shells and non-browser clients.
pub const BOOT_COOKIE: &str = "todnet_boot";
const BOOT_HEADER: &str = "x-todnet-boot";

/// Two independent v4 UUIDs: 244 bits of OS-CSPRNG entropy (64 hex chars).
fn new_api_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

fn current_api_token(s: &AppState) -> String {
    s.api_token.lock().clone()
}

/// SEC-A-06: rotate the control-plane token (logout / account switch), so
/// a token disclosed under the previous sign-in stops authorising calls.
/// The caller hands the new value to the live page as a fresh cookie.
fn rotate_api_token(s: &Arc<AppState>) -> String {
    let token = new_api_token();
    *s.api_token.lock() = token.clone();
    #[cfg(not(target_os = "android"))]
    write_api_token_file(&token);
    token
}

fn boot_cookie_value(headers: &HeaderMap) -> String {
    let Some(raw) = headers.get("cookie").and_then(|v| v.to_str().ok()) else {
        return String::new();
    };
    for part in raw.split(';') {
        let part = part.trim();
        if let Some(v) = part.strip_prefix("todnet_boot=") {
            return v.trim().to_string();
        }
    }
    String::new()
}

/// The credential presented via `header_name` or, failing that, the boot
/// cookie. Either form proves possession of the same per-process token.
fn presented_credential(headers: &HeaderMap, header_name: &str) -> String {
    if let Some(v) = headers.get(header_name).and_then(|v| v.to_str().ok()) {
        if !v.is_empty() {
            return v.to_string();
        }
    }
    boot_cookie_value(headers)
}

fn boot_cookie_header(token: &str) -> axum::http::HeaderValue {
    axum::http::HeaderValue::from_str(&format!(
        "{BOOT_COOKIE}={token}; Path=/; HttpOnly; SameSite=Strict; Max-Age=86400"
    ))
    .unwrap_or_else(|_| axum::http::HeaderValue::from_static("todnet_boot="))
}

fn with_boot_cookie(mut res: Response, token: &str) -> Response {
    res.headers_mut()
        .insert(axum::http::header::SET_COOKIE, boot_cookie_header(token));
    res
}

/// Loopback is a network location, not an authorization boundary. A page
/// served from any origin can post to `127.0.0.1`, so the control plane also
/// requires the per-process token (header or boot cookie) and checks that
/// the request names the listener we actually bound.
async fn require_local_token(State(s): State<Arc<AppState>>, req: Request, next: Next) -> Response {
    if !req.uri().path().starts_with("/api/") {
        return next.run(req).await;
    }
    let headers = req.headers();
    let presented = presented_credential(headers, API_TOKEN_HEADER);
    if !constant_time_eq(presented.as_bytes(), current_api_token(&s).as_bytes()) {
        return api_err(StatusCode::UNAUTHORIZED, "local service token required");
    }
    // `serve()` fills this in; tests that call `router()` directly leave it
    // empty and exercise the token check only.
    let expected = s.api_host.lock().clone();
    if !expected.is_empty() {
        let host = headers
            .get("host")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if host != expected {
            return api_err(StatusCode::FORBIDDEN, "invalid local service host");
        }
        // Browsers send Origin on cross-origin requests; a same-origin fetch
        // sends the exact origin of the page, which is this listener.
        if let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) {
            if origin != format!("http://{expected}") {
                return api_err(StatusCode::FORBIDDEN, "cross-origin request refused");
            }
        }
    }
    next.run(req).await
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn handle_status(State(s): State<Arc<AppState>>) -> Response {
    api_json(s.engine.status())
}

#[derive(Debug, Default, Deserialize)]
struct StateQuery {
    /// RES-W-02: the locations revision this client already holds; when it
    /// matches the current revision, `locations` is omitted from the body.
    rev: Option<u64>,
}

async fn handle_state(
    State(s): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<StateQuery>,
) -> Response {
    let status = s.engine.status();
    let settings = s.settings.get();
    let (user, accounts_view, quota_changed) = {
        let mut inner = s.inner.lock();
        // Keep the saved account in step with the pass the tunnel is using,
        // so the sidebar card, the account switcher and the Home tile all
        // show the same remaining allowance.
        let changed = note_live_quota(&s, &mut inner, &status);
        let views = account_views(&inner.accounts, &status);
        (inner.user.clone(), views, changed)
    };
    if quota_changed {
        // CQ-W-04: serialize with other account saves and write on the
        // blocking pool from a fresh snapshot (see persist_accounts).
        let _accounts_guard = s.accounts_lock.lock().await;
        if let Err(e) = persist_accounts(&s).await {
            tod_core::log::warn_at(
                tod_core::log::Layer::Application,
                format!("saving the observed allowance failed: {e}"),
            );
        }
    }
    let (locations, locations_revision, locations_omitted) = {
        let snapshot = s.location_cache.lock();
        // RES-W-02: omit the ~33-entry list on the 1 Hz poll when the
        // client already holds this exact revision (never at revision 0,
        // where "empty" is also the legitimately-unknown state).
        let omitted = q
            .rev
            .is_some_and(|rev| rev != 0 && rev == snapshot.revision);
        (
            if omitted {
                Vec::new()
            } else {
                snapshot.locations.clone()
            },
            snapshot.revision,
            omitted,
        )
    };
    let resp = StateResponse {
        status,
        settings,
        user,
        accounts: accounts_view,
        locations,
        locations_revision,
        locations_omitted,
        settings_error: s.settings.load_error(),
        version: s.version.clone(),
        platform: s.platform.clone(),
        proxy_owned: s.engine.proxy_owned(),
        elevated: is_elevated(),
        maximized: s.window_maximized.load(Ordering::Relaxed),
        rounded: s.rounded.load(Ordering::Relaxed),
    };
    api_json(resp)
}

/// Copy the connected tunnel's allowance into the saved account, at most once
/// a minute and only when it changed. The engine's figure is anchored to
/// Guardian's ceiling and decremented by the bytes the tunnel actually
/// carried (Guardian's per-pass remaining never moves), reconciled downward
/// whenever Guardian reports less; the saved copy keeps the estimate honest
/// after a disconnect and seeds the next session's anchor.
/// Returns true when the live quota changed and the store should be
/// persisted. The caller saves it *after* dropping the state lock: `save()`
/// does synchronous file IO (accounts JSON + per-account secret files) and
/// must not run under `s.inner` on the 1 Hz `/api/state` poll path (CQ-W-04).
fn note_live_quota(s: &AppState, inner: &mut ServerInner, status: &Status) -> bool {
    if status.state != tod_core::ConnState::Connected || status.quota_unlimited {
        return false;
    }
    let (Some(left), Some(max)) = (status.quota_left, status.quota_max) else {
        return false;
    };
    if max <= 0 {
        return false;
    }
    {
        let saved = s.quota_saved.lock();
        if saved.is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(60)) {
            return false;
        }
    }
    let active = inner.accounts.active.clone();
    let changed = {
        let Some(account) = inner.accounts.find_mut(&active) else {
            // No account to update: do not consume the 60 s window.
            return false;
        };
        if account.quota_left == left && account.quota_max == max {
            false
        } else {
            account.quota_left = left;
            account.quota_max = max;
            account.quota_at = Some(Utc::now().to_rfc3339());
            true
        }
    };
    if changed {
        *s.quota_saved.lock() = Some(std::time::Instant::now());
    }
    changed
}

/// Build the account views the interface receives.
///
/// A connected tunnel knows the active account's allowance better than any
/// stored snapshot: the pass carries it at connect and again at every renewal.
/// Overlaying it here, rather than only in the saved store, keeps the sidebar
/// card and the Home tile identical even in the minute between two saves.
fn account_views(store: &AccountStore, status: &Status) -> Vec<AccountView> {
    let live = match (
        status.state,
        status.quota_left,
        status.quota_max,
        status.quota_unlimited,
    ) {
        (tod_core::ConnState::Connected, Some(left), Some(max), unlimited)
            if max > 0 || unlimited =>
        {
            Some((left, max, unlimited))
        }
        _ => None,
    };
    store
        .accounts
        .iter()
        .map(|a| {
            let is_active = a.email.eq_ignore_ascii_case(&store.active);
            let (quota_left, quota_max, quota_unlimited) = match live {
                Some((left, max, unlimited)) if is_active => (left, max, unlimited),
                _ => (a.quota_left, a.quota_max, false),
            };
            AccountView {
                email: a.email.clone(),
                label: a.label(),
                active: is_active,
                subscribed: a.subscribed,
                max_bytes: a.max_bytes,
                quota_left,
                quota_max,
                quota_at: a.quota_at.clone(),
                quota_unlimited,
                exhausted: !quota_unlimited && quota_max > 0 && quota_left <= 0,
            }
        })
        .collect()
}

#[derive(Deserialize)]
struct LoginReq {
    email: String,
    password: String,
}

async fn handle_login(State(s): State<Arc<AppState>>, Json(req): Json<LoginReq>) -> Response {
    let email = req.email.trim().to_string();
    if email.is_empty() || req.password.is_empty() {
        return api_err(StatusCode::BAD_REQUEST, "email and password are required");
    }
    {
        let mut inner = s.inner.lock();
        inner.captcha = None;
        inner.pending.clear();
        inner.pending_email.clear();
        // Invalidate any in-flight verify/captcha/connect continuations
        // of the previous attempt (see ServerInner::login_generation).
        inner.login_generation += 1;
    }
    continue_login(&s, &email, &req.password).await
}

// Stage 1: login without code; if unverified, stash pending session. A
// captcha step is returned as data, not an error, so the interface can show
// the image and call /api/login/captcha with the characters the user read.
/// Map an FxA failure to a code the UI knows, instead of the generic
/// "sign-in could not be completed" that hides a plain wrong password.
fn fxa_login_error_response(error: &tod_auth::fxa::FxaError) -> Response {
    use tod_auth::fxa::FxaError;
    match error {
        FxaError::Api { errno: 103, .. } => api_err_code(
            StatusCode::UNAUTHORIZED,
            "Incorrect email or password",
            "invalid-credentials",
        ),
        FxaError::Api { errno: 125, .. } => api_err_code(
            StatusCode::UNAUTHORIZED,
            "This account is locked",
            "account-locked",
        ),
        FxaError::Api { errno: 114, .. } => api_err_code(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many attempts; try again later",
            "too-many-attempts",
        ),
        FxaError::Captcha(_) => api_err_code(
            StatusCode::UNAUTHORIZED,
            "Firefox's anti-bot check needs another image",
            "anti-bot",
        ),
        // FxaError's Display impl is redacted (status/errno only), so this is
        // safe to forward while still giving support a useful diagnostic.
        // UX-W-02: carry a stable code so the UI can localise it.
        _ => api_err_code(StatusCode::UNAUTHORIZED, error.to_string(), "fxa-error"),
    }
}

async fn continue_login(s: &Arc<AppState>, email: &str, password: &str) -> Response {
    // SEC-W-12: in-process backoff after repeated credential failures.
    if let Some(wait) = s
        .login_throttle
        .lock()
        .retry_after(std::time::Instant::now())
    {
        return api_err_code(
            StatusCode::TOO_MANY_REQUESTS,
            format!(
                "Too many sign-in attempts; try again in {}s",
                wait.as_secs().max(1)
            ),
            "too-many-attempts",
        );
    }
    // Counter-style telemetry: no email, password, token or body is logged.
    tod_core::log::info_at(tod_core::log::Layer::Security, "sign-in attempt started");
    let resp = match tod_auth::fxa::fxa_login(email, password).await {
        Ok(login) => {
            if login.verified || login.session_token.is_empty() {
                // No verification needed — exchange for tokens directly.
                match tod_auth::fxa::fxa_oauth_token(&login.session_token).await {
                    Ok(tok) => finalize_login(s, email, &tok, &login).await,
                    Err(e) => fxa_login_error_response(&e),
                }
            } else {
                {
                    let mut inner = s.inner.lock();
                    inner.pending = login.session_token.clone();
                    inner.pending_email = email.to_string();
                }
                let body = serde_json::json!({
                    "needsVerification": true,
                    "method": login.verification_method,
                    "reason": login.verification_reason,
                    "email": email,
                });
                api_json(body)
            }
        }
        Err(tod_auth::fxa::FxaError::Captcha(pending)) => {
            tod_core::log::info_at(
                tod_core::log::Layer::Security,
                "interactive captcha presented to the user",
            );
            let image = pending.image().to_string();
            s.inner.lock().captcha = Some(*pending);
            api_json(serde_json::json!({
                "needsCaptcha": true,
                "captchaImage": image,
            }))
        }
        Err(e) => fxa_login_error_response(&e),
    };
    // SEC-W-12: feed the outcome into the backoff (200 incl. verification/
    // captcha progress resets; credential failures escalate; other errors
    // such as network failures do not punish the user).
    match resp.status() {
        StatusCode::OK => s.login_throttle.lock().record_success(),
        StatusCode::UNAUTHORIZED | StatusCode::TOO_MANY_REQUESTS => s
            .login_throttle
            .lock()
            .record_failure(std::time::Instant::now()),
        _ => {}
    }
    resp
}

#[derive(Deserialize)]
struct LoginCaptchaReq {
    email: String,
    password: String,
    answer: String,
}

async fn handle_login_captcha(
    State(s): State<Arc<AppState>>,
    Json(req): Json<LoginCaptchaReq>,
) -> Response {
    if req.answer.trim().is_empty() {
        return api_err_code(
            StatusCode::BAD_REQUEST,
            "Enter the characters in the image",
            "wrong-captcha",
        );
    }
    // Clone instead of taking: a rejected answer used to consume the pending
    // challenge, so the next attempt failed with "no pending anti-bot check"
    // and forced a full sign-in restart. Keep it until it is actually solved
    // or replaced by a rotated image.
    let (pending, generation) = {
        let inner = s.inner.lock();
        (inner.captcha.clone(), inner.login_generation)
    };
    let Some(pending) = pending else {
        return api_err(
            StatusCode::BAD_REQUEST,
            "no pending anti-bot check; sign in again",
        );
    };
    // A newer sign-in attempt (or a sign-out/switch) superseded this
    // captcha while the answer was in flight; applying it would clear or
    // replace the newer attempt's pending challenge.
    let stale = move || {
        api_err(
            StatusCode::BAD_REQUEST,
            "sign-in was restarted; sign in again",
        )
    };
    match tod_auth::fastly::submit_captcha(&pending, &req.answer).await {
        Ok(tod_auth::fastly::Progress::Solved) => {
            {
                let mut inner = s.inner.lock();
                if inner.login_generation != generation {
                    return stale();
                }
                inner.captcha = None;
            }
            continue_login(&s, req.email.trim(), &req.password).await
        }
        Ok(tod_auth::fastly::Progress::Captcha(next)) => {
            tod_core::log::info_at(
                tod_core::log::Layer::Security,
                "captcha answer accepted; a new image was requested",
            );
            let image = next.image().to_string();
            {
                let mut inner = s.inner.lock();
                if inner.login_generation != generation {
                    return stale();
                }
                inner.captcha = Some(next);
            }
            api_json(serde_json::json!({ "needsCaptcha": true, "captchaImage": image }))
        }
        Err(e) => {
            tod_core::log::warn_at(
                tod_core::log::Layer::Security,
                format!("the anti-bot captcha answer was rejected: {e}"),
            );
            api_err_code(
                StatusCode::BAD_REQUEST,
                "The characters in the image were not accepted",
                "wrong-captcha",
            )
        }
    }
}

#[derive(Deserialize)]
struct VerifyReq {
    code: String,
}

async fn resolve_pending_email(pending_email: String, access_token: &str) -> String {
    if pending_email.is_empty() {
        fetch_email(access_token).await.unwrap_or_default()
    } else {
        pending_email
    }
}

async fn handle_verify(State(s): State<Arc<AppState>>, Json(req): Json<VerifyReq>) -> Response {
    let (pending, pending_email, generation) = {
        let inner = s.inner.lock();
        (
            inner.pending.clone(),
            inner.pending_email.clone(),
            inner.login_generation,
        )
    };
    if pending.is_empty() {
        return api_err(
            StatusCode::BAD_REQUEST,
            "no pending verification; sign in again",
        );
    }
    let code = req.code.trim().to_string();
    if code.is_empty() {
        return api_err(StatusCode::BAD_REQUEST, "verification code is required");
    }
    if let Err(e) = tod_auth::fxa::fxa_verify_session(&pending, &code).await {
        return api_err(StatusCode::UNAUTHORIZED, e.to_string());
    }
    // Verified — exchange session for tokens.
    match tod_auth::fxa::fxa_oauth_token(&pending).await {
        Ok(tok) => {
            // Only consume the pending state if it is still this attempt's.
            // A newer sign-in may have replaced it while the network calls
            // were in flight; clearing it here would strand that attempt,
            // and finalizing would sign in the stale identity instead.
            {
                let mut inner = s.inner.lock();
                if inner.login_generation != generation || inner.pending != pending {
                    return api_err(
                        StatusCode::BAD_REQUEST,
                        "sign-in was restarted; sign in again",
                    );
                }
                inner.pending.clear();
                inner.pending_email.clear();
            }
            let email = resolve_pending_email(pending_email, &tok.access_token).await;
            finalize_login(&s, &email, &tok, &LoginEmail(email.clone())).await
        }
        Err(e) => api_err(StatusCode::UNAUTHORIZED, e.to_string()),
    }
}

struct LoginEmail(String);
impl From<&LoginEmail> for String {
    fn from(v: &LoginEmail) -> Self {
        v.0.clone()
    }
}

async fn handle_verify_continue(State(s): State<Arc<AppState>>) -> Response {
    // User finished verification in a browser; retry token exchange with
    // the pending session (still valid) or refresh from stored account.
    let (pending, pending_email, generation) = {
        let inner = s.inner.lock();
        (
            inner.pending.clone(),
            inner.pending_email.clone(),
            inner.login_generation,
        )
    };
    if !pending.is_empty() {
        match tod_auth::fxa::fxa_oauth_token(&pending).await {
            Ok(tok) => {
                {
                    let mut inner = s.inner.lock();
                    if inner.login_generation != generation || inner.pending != pending {
                        return api_err(
                            StatusCode::BAD_REQUEST,
                            "sign-in was restarted; sign in again",
                        );
                    }
                    inner.pending.clear();
                    inner.pending_email.clear();
                }
                let email = resolve_pending_email(pending_email, &tok.access_token).await;
                return finalize_login(&s, &email, &tok, &LoginEmail(email.clone())).await;
            }
            Err(e) => return api_err(StatusCode::UNAUTHORIZED, e.to_string()),
        }
    }
    api_err(
        StatusCode::BAD_REQUEST,
        "no pending verification; sign in again",
    )
}

async fn finalize_login(
    s: &Arc<AppState>,
    email: &str,
    tok: &tod_auth::TokenResponse,
    _login: &impl std::any::Any,
) -> Response {
    let email_resolved = if email.is_empty() {
        fetch_email(&tok.access_token).await.unwrap_or_default()
    } else {
        email.to_string()
    };
    let now = Utc::now().to_rfc3339();
    let mut account = Account {
        email: email_resolved.clone(),
        uid: 0,
        subscribed: false,
        max_bytes: 0,
        quota_left: 0,
        quota_max: 0,
        quota_at: None,
        added_at: now,
        last_used: Some(Utc::now().to_rfc3339()),
        tokens: tod_core::accounts::SavedTokens {
            access_token: tok.access_token.clone(),
            refresh_token: tok.refresh_token.clone(),
            scope: tok.scope.clone(),
            obtained_at: Some(Utc::now().to_rfc3339()),
            expires_in: tok.expires_in,
            email: Some(email_resolved.clone()),
        },
    };
    // CQ-W-04: serialize with other account saves, release `inner` before
    // the blocking write, and keep the live identity coherent while saving.
    let _accounts_guard = s.accounts_lock.lock().await;
    {
        let mut inner = s.inner.lock();
        // Preserve previously observed quota on re-login.
        if let Some(existing) = inner.accounts.find_mut(&email_resolved) {
            account.quota_left = existing.quota_left;
            account.quota_max = existing.quota_max;
            account.quota_at = existing.quota_at.clone();
            account.subscribed = existing.subscribed;
            account.max_bytes = existing.max_bytes;
            account.uid = existing.uid;
            account.added_at = existing.added_at.clone();
        }
        inner.accounts.active = email_resolved.clone();
        inner.accounts.signed_out = false;
        inner.accounts.upsert(account.clone());
        inner.auth = Some(auth_from_account(&account));
        inner.email = email_resolved.clone();
        inner.user = user_from_account(&account);
        // This sign-in supersedes any older pending attempt still in flight.
        inner.login_generation += 1;
    }
    // CQ-W-01: do not report a successful sign-in whose tokens could not
    // be persisted — the next launch would silently sign the user out
    // with the (already rotated) saved refresh token dead.
    if let Err(e) = persist_accounts(s).await {
        return account_save_err("your sign-in", &e);
    }
    drop(_accounts_guard);
    // Refresh entitlement + locations in background.
    let st = s.clone();
    let access_token = tok.access_token.clone();
    let email_resolved = email_resolved.clone();
    tokio::spawn(async move {
        if let Ok(ent) = guardian::fetch_entitlement(&access_token).await {
            let _accounts_guard = st.accounts_lock.lock().await;
            {
                let mut inner = st.inner.lock();
                // Only stamp the live user view if this account is still
                // the signed-in one: after a switch/sign-out the entitlement
                // must not resurrect fields on another account's view.
                if inner.email.eq_ignore_ascii_case(&email_resolved) {
                    inner.user.subscribed = ent.subscribed;
                    inner.user.uid = ent.uid;
                    inner.user.max_bytes = ent.max_bytes.parse().unwrap_or(0);
                }
                if let Some(acc) = inner.accounts.find_mut(&email_resolved) {
                    acc.subscribed = ent.subscribed;
                    acc.uid = ent.uid;
                    acc.max_bytes = ent.max_bytes.parse().unwrap_or(0);
                }
            }
            if let Err(e) = persist_accounts(&st).await {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Application,
                    format!("could not save entitlement refresh for {email_resolved}: {e}"),
                );
            }
        }
        let _ = refresh_locations(&st, false).await;
    });
    let body = serde_json::json!({
        "user": user_from_account(&account),
        "needsVerification": false,
    });
    api_json(body)
}

async fn fetch_email(access: &str) -> Result<String, tod_auth::fxa::FxaError> {
    tod_auth::fxa::fetch_profile_email(access).await
}

fn remove_account_inner(inner: &mut ServerInner, email: &str) -> bool {
    let was_active = inner.email.eq_ignore_ascii_case(email);
    inner.accounts.remove(email);
    if was_active {
        // `AccountStore::remove` already promoted the next saved account
        // (and cleared the signed-out flag); adopt it as the live identity.
        inner.login_generation += 1;
        if let Some(a) = inner.accounts.active_account().cloned() {
            inner.auth = Some(auth_from_account(&a));
            inner.user = user_from_account(&a);
            inner.email = a.email;
        } else {
            inner.auth = None;
            inner.email.clear();
            inner.user = UserInfo::default();
            inner.accounts.signed_out = true;
        }
    }
    was_active
}

/// Sign out: end the live session and remember the sign-out across restarts.
/// Saved accounts and their encrypted secrets are kept — forgetting an
/// account is the separate, explicit remove action. (The previous behavior
/// only cleared in-memory state, so the account silently signed back in on
/// the next launch; deleting the account instead destroyed the credential
/// and signed the next account in without asking.)
fn logout_inner(inner: &mut ServerInner) {
    inner.auth = None;
    inner.email.clear();
    inner.user = UserInfo::default();
    inner.accounts.active.clear();
    inner.accounts.signed_out = true;
    inner.pending.clear();
    inner.pending_email.clear();
    inner.captcha = None;
    inner.login_generation += 1;
}

/// SEC-W-10: best-effort FxA refresh-token revocation (bounded, never
/// blocks the local sign-out/removal outcome).
async fn revoke_refresh_tokens_best_effort(mut tokens: Vec<String>) {
    tokens.sort();
    tokens.dedup();
    for token in tokens.into_iter().filter(|t| !t.is_empty()) {
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            tod_auth::fxa::fxa_revoke_refresh_token(&token),
        )
        .await;
    }
}

async fn handle_logout(State(s): State<Arc<AppState>>) -> Response {
    // SEC-W-10: capture the live refresh token before sign-out clears it,
    // so it can be revoked at FxA (best-effort) after the local sign-out
    // is persisted. The stored secret stays for the saved account until
    // the account is removed — revocation is what makes the on-disk copy
    // useless to a later reader of the profile.
    let mut revoke_tokens: Vec<String> = Vec::new();
    {
        let inner = s.inner.lock();
        if let Some(auth) = inner.auth.as_ref() {
            if !auth.refresh_token.is_empty() {
                revoke_tokens.push(auth.refresh_token.clone());
            }
        }
        let email = inner.email.clone();
        drop(inner);
        if !email.is_empty() {
            if let Some((_, refresh)) = tod_core::secrets::load(&email) {
                revoke_tokens.push(refresh);
            }
        }
    }
    let _ = s.engine.disconnect().await;
    let _accounts_guard = s.accounts_lock.lock().await;
    {
        let mut inner = s.inner.lock();
        logout_inner(&mut inner);
    }
    // A sign-out that could not be persisted must not report success: the
    // next launch would sign the account straight back in.
    if let Err(e) = persist_accounts(&s).await {
        return api_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("could not save the sign-out: {e}"),
        );
    }
    revoke_refresh_tokens_best_effort(revoke_tokens).await;
    // SEC-A-06: sign-out rotates the control-plane token; the live page
    // receives the new one as its refreshed boot cookie.
    let token = rotate_api_token(&s);
    with_boot_cookie(api_json(serde_json::json!({ "ok": true })), &token)
}

#[derive(Deserialize)]
struct EmailReq {
    email: String,
}

#[axum::debug_handler]
async fn handle_switch_account(
    State(s): State<Arc<AppState>>,
    Json(req): Json<EmailReq>,
) -> Response {
    let email = req.email.trim().to_string();
    let _accounts_guard = s.accounts_lock.lock().await;
    let switched = {
        let mut inner = s.inner.lock();
        if inner.accounts.find_mut(&email).is_none() {
            return api_err(StatusCode::NOT_FOUND, "account not found");
        }
        inner.accounts.active = email.clone();
        inner.accounts.signed_out = false;
        inner.login_generation += 1;
        let acc = inner.accounts.active_account().cloned();
        if let Some(a) = acc {
            inner.auth = Some(auth_from_account(&a));
            inner.email = a.email.clone();
            inner.user = user_from_account(&a);
            if let Some(m) = inner.accounts.find_mut(&email) {
                m.last_used = Some(Utc::now().to_rfc3339());
            }
            true
        } else {
            false
        }
    };
    if switched {
        if let Err(e) = persist_accounts(&s).await {
            return account_save_err("the account switch", &e);
        }
    }
    drop(_accounts_guard);
    let _ = s.engine.disconnect().await;
    let mut res = api_json(serde_json::json!({ "ok": true }));
    if switched {
        // SEC-A-06: account switch rotates the control-plane token.
        let token = rotate_api_token(&s);
        res = with_boot_cookie(res, &token);
    }
    res
}

#[axum::debug_handler]
async fn handle_remove_account(
    State(s): State<Arc<AppState>>,
    Json(req): Json<EmailReq>,
) -> Response {
    let email = req.email.trim().to_string();
    // SEC-W-10: capture the removed account's refresh token for best-effort
    // FxA revocation before its secret is forgotten.
    let revoke_tokens: Vec<String> = tod_core::secrets::load(&email)
        .map(|(_, refresh)| refresh)
        .filter(|r| !r.is_empty())
        .into_iter()
        .collect();
    let _accounts_guard = s.accounts_lock.lock().await;
    // Keep the non-Send parking_lot guard strictly inside this block so the
    // async disconnect below can be Send (axum requires Send handlers).
    let was_active = {
        let mut inner = s.inner.lock();
        remove_account_inner(&mut inner, &email)
    };
    // Persist before deleting the encrypted secret: if the save fails
    // (disk full, AV lock) the account and its secret must both survive
    // so the next load cannot strand a ghost profile with no tokens.
    if let Err(e) = persist_accounts(&s).await {
        return api_err(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("could not save the account removal: {e}"),
        );
    }
    drop(_accounts_guard);
    revoke_refresh_tokens_best_effort(revoke_tokens).await;
    tod_core::accounts::AccountStore::forget_secret(&email);
    // Removing the signed-in account must tear down the tunnel, just like
    // switching accounts does; otherwise the deleted account's pass keeps
    // carrying a connection the UI no longer shows.
    if was_active {
        let _ = s.engine.disconnect().await;
    }
    api_json(serde_json::json!({ "ok": true }))
}

#[axum::debug_handler]
async fn handle_check_accounts(State(s): State<Arc<AppState>>) -> Response {
    // Force entitlement + quota refresh for all saved accounts.
    let accounts: Vec<Account> = {
        let inner = s.inner.lock();
        inner.accounts.accounts.clone()
    };
    for acc in accounts {
        if acc.tokens.access_token.is_empty() {
            continue;
        }
        ensure_valid_auth(&s, &acc.email).await;
        let token = {
            let mut inner = s.inner.lock();
            inner
                .accounts
                .find_mut(&acc.email)
                .map(|a| a.tokens.access_token.clone())
        };
        if let Some(tok) = token {
            if let Ok(ent) = guardian::fetch_entitlement(&tok).await {
                let _accounts_guard = s.accounts_lock.lock().await;
                let changed = {
                    let mut inner = s.inner.lock();
                    match inner.accounts.find_mut(&acc.email) {
                        Some(a) => {
                            a.subscribed = ent.subscribed;
                            a.uid = ent.uid;
                            a.max_bytes = ent.max_bytes.parse().unwrap_or(0);
                            true
                        }
                        None => false,
                    }
                };
                if changed {
                    if let Err(e) = persist_accounts(&s).await {
                        tod_core::log::warn_at(
                            tod_core::log::Layer::Application,
                            format!(
                                "could not save refreshed entitlement for {}: {e}",
                                acc.email
                            ),
                        );
                    }
                }
            }
        }
    }
    api_json(serde_json::json!({ "ok": true }))
}

#[derive(Deserialize)]
struct ConnectReq {
    #[serde(default, rename = "tunMode")]
    tun_mode: Option<bool>,
    #[serde(default)]
    location: Option<serde_json::Value>,
    #[serde(default, rename = "countryCode")]
    country_code: Option<String>,
    #[serde(default, rename = "cityCode")]
    city_code: Option<String>,
}

async fn handle_connect(
    State(s): State<Arc<AppState>>,
    body: Option<Json<ConnectReq>>,
) -> Response {
    let req = body.map(|j: Json<ConnectReq>| j.0).unwrap_or(ConnectReq {
        tun_mode: None,
        location: None,
        country_code: None,
        city_code: None,
    });
    match connect_impl(s, req).await {
        Ok(()) => api_json(serde_json::json!({ "ok": true })),
        Err((code, msg)) => connect_error_response(code, msg),
    }
}

/// UX-W-02/CQ-W-05: stable codes for connect failure classes. The engine
/// still returns strings (its log messages stay); classification happens
/// once at this boundary so the UI localises by code, not substrings.
fn connect_error_code(msg: &str) -> &'static str {
    let m = msg.to_ascii_lowercase();
    if m.contains("administrator") {
        "tun-needs-admin"
    } else if m.contains("quota") || m.contains("allowance") {
        "quota"
    } else if m.contains("not signed in") {
        "not-signed-in"
    } else if m.contains("already ") {
        "already-running"
    } else if m.contains("server list") || m.contains("no locations") {
        "server-list"
    } else if m.contains("timed out") || m.contains("timeout") {
        "timeout"
    } else if m.contains("cancel") {
        "cancelled"
    } else {
        "tunnel"
    }
}

fn connect_error_response(code: StatusCode, msg: String) -> Response {
    let err_code = connect_error_code(&msg);
    if err_code == "tun-needs-admin" {
        // The engine reports this as a connection conflict, but the frontend
        // needs a stable code to open the elevation flow.
        api_err_code(StatusCode::FORBIDDEN, msg, err_code)
    } else {
        api_err_code(code, msg, err_code)
    }
}

/// Connect with the saved settings (used by the tray "Connect" item).
pub async fn connect_default(s: &Arc<AppState>) -> Result<(), String> {
    connect_impl(
        s.clone(),
        ConnectReq {
            tun_mode: None,
            location: None,
            country_code: None,
            city_code: None,
        },
    )
    .await
    .map_err(|(_, msg)| msg)
}

async fn connect_impl(s: Arc<AppState>, req: ConnectReq) -> Result<(), (StatusCode, String)> {
    let settings = s.settings.get();
    // Identity epoch: if the user signs out, switches or removes the active
    // account while the awaits below are in flight, this attempt must not
    // publish a tunnel for the previous identity (the switch's disconnect
    // already ran, before the engine generation existed to cancel).
    let (identity_email, identity_generation) = {
        let inner = s.inner.lock();
        (inner.email.clone(), inner.login_generation)
    };
    // REL-W-01: a reconnect from the kill-switch-blocked state must pin
    // control-plane hosts *before* the FxA refresh below — the refresh is
    // a network fetch too, and with the blocked adapter holding the
    // default route it would otherwise be captured by the draining TUN
    // and the connect would never reach the engine's own pinning.
    #[cfg(target_os = "windows")]
    let _control_pins = if s.engine.has_blocked_tun() {
        tod_net::engine::pin_control_plane_hosts().await
    } else {
        tod_net::engine::HostPins::empty()
    };
    let auth = match ensure_valid_auth(&s, "").await {
        Some(a) => a,
        None => return Err((StatusCode::UNAUTHORIZED, "not signed in".to_string())),
    };
    let mut cached_locations = s.location_cache.lock().locations.clone();
    if cached_locations.is_empty() {
        // A connect can arrive before the startup background refresh has
        // finished. Wait for the same authoritative snapshot instead of
        // accepting an unvalidated edge or losing the saved country.
        let _ = refresh_locations(&s, false).await;
        cached_locations = s.location_cache.lock().locations.clone();
    }
    // SPD-W-01: only the TTL-aware cache may supply latency values to edge
    // selection; the snapshot copy can be older than the TTL (or loaded from
    // disk before the fix), so re-apply it here.
    tod_net::latency::apply_latency(&mut cached_locations, &s.latency);
    {
        let inner = s.inner.lock();
        if inner.login_generation != identity_generation
            || !inner.email.eq_ignore_ascii_case(&identity_email)
        {
            return Err((
                StatusCode::CONFLICT,
                "account changed; connect again".to_string(),
            ));
        }
    }
    let location = resolve_location(&req, &cached_locations, &settings)
        .map_err(|message| (StatusCode::BAD_REQUEST, message))?;
    // The saved allowance estimate from the last session seeds the engine's
    // quota anchor (Guardian's per-pass figure alone never decrements).
    let (quota_left_hint, quota_hint_at) = {
        let inner = s.inner.lock();
        match inner
            .accounts
            .accounts
            .iter()
            .find(|a| a.email.eq_ignore_ascii_case(&identity_email))
        {
            Some(account) if account.quota_max > 0 => {
                (Some(account.quota_left), account.quota_at.clone())
            }
            _ => (None, None),
        }
    };
    let country_pinned = req.location.is_some()
        || req
            .country_code
            .as_deref()
            .is_some_and(|cc| !cc.trim().is_empty())
        || !settings.country_code.trim().is_empty();
    let chosen_cc = location
        .as_ref()
        .map(|l| l.country_code.clone())
        .unwrap_or_default();
    let mut alternate_locations: Vec<Location> = cached_locations
        .iter()
        .filter(|l| !l.host.is_empty())
        .filter(|l| {
            if country_pinned {
                l.country_code.eq_ignore_ascii_case(&chosen_cc)
            } else {
                l.latency_ms.is_some()
            }
        })
        .cloned()
        .collect();
    alternate_locations.sort_by(|a, b| {
        a.latency_ms
            .unwrap_or(i64::MAX)
            .cmp(&b.latency_ms.unwrap_or(i64::MAX))
    });
    alternate_locations.truncate(32);

    let cfg = ConnectConfig {
        auth,
        location,
        transport: settings.transport.clone(),
        socks_port: settings.socks_port,
        http_port: settings.http_port,
        verify_exit: settings.verify_exit,
        direct_fallback: settings.direct_fallback,
        kill_switch: settings.kill_switch,
        set_system_proxy: settings.set_system_proxy,
        bypass_domains: settings.bypass_domains.clone(),
        bypass_processes: settings.bypass_processes.clone(),
        alternate_locations,
        country_pinned,
        tun_mode: req.tun_mode.unwrap_or(settings.tun_mode),
        doh_endpoint: settings.doh_endpoint.clone(),
        quota_left_hint,
        quota_hint_at,
        latencies: {
            let mut m = HashMap::new();
            for l in &cached_locations {
                if let Some(ms) = l.latency_ms {
                    m.insert(l.host.clone(), ms);
                }
            }
            m
        },
    };
    let eng = s.engine.clone();
    // Run connect async so cancel can abort mid-flight.
    eng.connect(cfg)
        .await
        .map_err(|e| (StatusCode::CONFLICT, e))
}

fn resolve_location(
    req: &ConnectReq,
    cached: &[Location],
    settings: &Settings,
) -> Result<Option<Location>, String> {
    if let Some(value) = req.location.as_ref() {
        let host = value
            .get("host")
            .and_then(|host| host.as_str())
            .map(str::trim)
            .filter(|host| !host.is_empty())
            .ok_or_else(|| "the selected location has no edge host".to_string())?;
        // Never trust an edge address supplied by a local API caller. The
        // proxy-pass bearer is sent to the selected edge, so accepting an
        // arbitrary host would disclose it to that host. Only an exact match
        // from Mozilla's authoritative server-list snapshot is allowed.
        return cached
            .iter()
            .find(|location| location.host.eq_ignore_ascii_case(host))
            .cloned()
            .map(Some)
            .ok_or_else(|| {
                "the selected location is not in the current Mozilla server list".to_string()
            });
    }

    let requested_country = req
        .country_code
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let requested_city = req
        .city_code
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let country = requested_country
        .or_else(|| {
            let saved = settings.country_code.trim();
            (!saved.is_empty()).then_some(saved)
        })
        .map(str::to_ascii_uppercase);

    let Some(country) = country else {
        // Auto-select uses the already loaded list. Fetching the same server
        // list again during connect was the largest avoidable startup delay.
        return Ok(tod_net::latency::fastest_location(cached));
    };
    let city = requested_city
        .or_else(|| {
            let saved = settings.city_code.trim();
            (!saved.is_empty()).then_some(saved)
        })
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let country_candidates: Vec<Location> = cached
        .iter()
        .filter(|location| location.country_code.eq_ignore_ascii_case(&country))
        .cloned()
        .collect();
    if country_candidates.is_empty() {
        return Ok(None);
    }
    if !city.is_empty() {
        let city_candidates: Vec<Location> = country_candidates
            .iter()
            .filter(|location| location.city_code.eq_ignore_ascii_case(&city))
            .cloned()
            .collect();
        if !city_candidates.is_empty() {
            return Ok(tod_net::latency::fastest_location(&city_candidates));
        }
    }
    // The saved city may have disappeared from Mozilla's list. Preserve the
    // user's country and choose its fastest remaining edge instead of
    // silently moving the connection to another country.
    Ok(tod_net::latency::fastest_location(&country_candidates))
}

async fn handle_cancel(State(s): State<Arc<AppState>>) -> Response {
    s.engine.cancel().await;
    api_json(serde_json::json!({ "ok": true }))
}

async fn handle_disconnect(State(s): State<Arc<AppState>>) -> Response {
    s.engine.disconnect().await;
    api_json(serde_json::json!({ "ok": true }))
}

#[derive(Deserialize)]
struct OpenUrlReq {
    url: String,
}

async fn handle_open_url(Json(req): Json<OpenUrlReq>) -> Response {
    let url = req.url.trim();
    // Case-insensitive scheme check: HTTPS:// is a valid URL. Reject embedded
    // NULs too, because Windows APIs treat them as string terminators and
    // would open a different URL than the one validated here.
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) {
        return api_err(
            StatusCode::BAD_REQUEST,
            "url must start with http:// or https://",
        );
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return api_err(
            StatusCode::BAD_REQUEST,
            "url contains whitespace or control characters",
        );
    }
    if url.len() > 2048 {
        return api_err(StatusCode::BAD_REQUEST, "url too long");
    }
    if let Err(e) = open_url(url) {
        return api_err(StatusCode::INTERNAL_SERVER_ERROR, e);
    }
    api_json(serde_json::json!({ "ok": true }))
}

fn open_url(url: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = std::ffi::OsStr::new(url)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let r = unsafe {
            windows::Win32::UI::Shell::ShellExecuteW(
                None,
                windows::core::w!("open"),
                windows::core::PCWSTR(wide.as_ptr()),
                windows::core::PCWSTR::null(),
                windows::core::PCWSTR::null(),
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL,
            )
        };
        if r.0.is_null() || r.0 as usize <= 32 {
            return Err("ShellExecuteW failed".to_string());
        }
        Ok(())
    }
    #[cfg(target_os = "android")]
    {
        jni_open_url(url)
    }
    #[cfg(not(any(target_os = "windows", target_os = "android")))]
    {
        Err("open-url is not available on this platform".to_string())
    }
}

/// Initialize the ndk-context globals (VM + Activity) used by
/// `jni_open_url`. The Android host calls this once from JNI startup.
/// Without it `android_context()` panics and, with panic=abort, kills the
/// app the first time an external link is tapped.
///
/// # Safety
/// `vm` must be the process-lifetime `JavaVM` pointer and `activity` a
/// **global** reference (never a local ref, which becomes invalid when the
/// JNI call returns) kept alive by the caller for the process lifetime.
#[cfg(target_os = "android")]
static ANDROID_CONTEXT_READY: AtomicBool = AtomicBool::new(false);

/// # Safety
/// `vm` must be a valid process-lifetime `JavaVM*`, and `activity` must be a
/// valid JNI global reference kept alive by the caller for the process lifetime.
#[cfg(target_os = "android")]
pub unsafe fn init_android_context(vm: *mut std::ffi::c_void, activity: *mut std::ffi::c_void) {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        // SAFETY: `vm` is the process-lifetime JavaVM pointer and `activity`
        // must be a GlobalRef kept alive by the caller for the process.
        // CQ-A-03: the caller stores that GlobalRef exactly once and never
        // replaces it, so the pointer ndk-context keeps is stable for the
        // process lifetime (replacing it would dangle this stored raw ptr).
        unsafe { ndk_context::initialize_android_context(vm, activity) };
        ANDROID_CONTEXT_READY.store(true, Ordering::SeqCst);
    });
}

/// CQ-A-08: clear + log a pending Java exception left by a failed JNI call.
#[cfg(target_os = "android")]
fn clear_open_url_jni_exception(env: &mut jni::JNIEnv, ctx: &str) {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
        tod_core::log::warn_at(
            tod_core::log::Layer::Platform,
            format!("android JNI exception cleared during open-url ({ctx})"),
        );
    }
}

/// Open `url` with the system browser from the running activity.
#[cfg(target_os = "android")]
fn jni_open_url(url: &str) -> Result<(), String> {
    use jni::objects::{JObject, JValue};

    // CQ-A-03: never call android_context() uninitialized (it panics, and
    // panic=abort kills the process). Missing context is a clean error.
    if !ANDROID_CONTEXT_READY.load(Ordering::SeqCst) {
        return Err("android context not initialized".to_string());
    }
    let ctx = ndk_context::android_context();
    let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }.map_err(|e| e.to_string())?;
    let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;

    // CQ-A-08: isolate the fallible JNI sequence and clear any pending Java
    // exception before returning to the Tokio worker (never let it leak
    // into the next protect/secret call on the same pooled thread).
    let result = (|| -> Result<(), String> {
        let url_j = env.new_string(url).map_err(|e| e.to_string())?;
        let uri = env
            .call_static_method(
                "android/net/Uri",
                "parse",
                "(Ljava/lang/String;)Landroid/net/Uri;",
                &[(&url_j).into()],
            )
            .and_then(|v| v.l())
            .map_err(|e| e.to_string())?;
        let action = env
            .new_string("android.intent.action.VIEW")
            .map_err(|e| e.to_string())?;
        let intent = env
            .new_object(
                "android/content/Intent",
                "(Ljava/lang/String;Landroid/net/Uri;)V",
                &[(&action).into(), (&uri).into()],
            )
            .map_err(|e| e.to_string())?;
        env.call_method(
            &intent,
            "addFlags",
            "(I)Landroid/content/Intent;",
            &[JValue::Int(0x1000_0000)],
        )
        .map_err(|e| e.to_string())?;

        // `ndk_context` holds the Activity global ref for the running app.
        let activity = unsafe { JObject::from_raw(ctx.context() as jni::sys::jobject) };
        env.call_method(
            &activity,
            "startActivity",
            "(Landroid/content/Intent;)V",
            &[(&intent).into()],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    })();
    if result.is_err() {
        clear_open_url_jni_exception(&mut env, "open-url");
    }
    result
}

async fn handle_settings_get(State(s): State<Arc<AppState>>) -> Response {
    api_json(s.settings.get())
}

/// Partial update: clone current, overwrite present fields, save.
async fn handle_settings_post(
    State(s): State<Arc<AppState>>,
    Json(patch): Json<serde_json::Value>,
) -> Response {
    // Held across the whole read-modify-write (including the autostart
    // rollback), so concurrent POSTs cannot base on the same snapshot and
    // silently clobber each other.
    let _settings_guard = s.settings_lock.lock().await;
    let previous = s.settings.get();
    let mut next = previous.clone();
    let obj = match patch.as_object() {
        Some(o) => o.clone(),
        None => {
            return api_err_code(
                StatusCode::BAD_REQUEST,
                "settings must be an object",
                "invalid-settings",
            )
        }
    };
    if let Err(msg) = validate_settings_patch(&obj, &previous) {
        return api_err_code(StatusCode::BAD_REQUEST, msg, "invalid-settings");
    }
    apply_patch(&mut next, &obj);

    // Apply the runtime logging switches only after validation, and restore
    // the previous state if persisting the new settings fails.
    let file_changed = next.save_logs_to_file != previous.save_logs_to_file;
    if file_changed {
        let path = tod_core::appdir::path("app.log");
        let path_text = path.to_string_lossy().to_string();
        if let Err(e) = tod_core::log::set_file_logging(next.save_logs_to_file, &path_text) {
            tod_core::log::error_at(
                tod_core::log::Layer::Platform,
                format!("could not change file logging: {e}"),
            );
            return api_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("could not change file logging: {e}"),
            );
        }
        if next.save_logs_to_file {
            tod_core::log::info_at(
                tod_core::log::Layer::Platform,
                format!("file logging enabled path={path_text}"),
            );
        } else {
            tod_core::log::info_at(tod_core::log::Layer::Platform, "file logging disabled");
        }
    }

    // Persist first: changing the registry before the file write succeeds
    // used to leave autostart on while the UI reported the change failed.
    if let Err(e) = persist_settings(s.settings.clone(), next.clone()).await {
        if file_changed {
            let path = tod_core::appdir::path("app.log");
            let _ = tod_core::log::set_file_logging(
                previous.save_logs_to_file,
                &path.to_string_lossy(),
            );
        }
        return api_err(StatusCode::BAD_REQUEST, e.to_string());
    }

    // Apply autostart changes to the platform immediately, including turning
    // it off. If that fails, roll the saved settings and the registry back.
    let launch_change = obj
        .get("launchAtStartup")
        .and_then(|v| v.as_bool())
        .filter(|v| *v != previous.launch_at_startup);
    if let Some(enabled) = launch_change {
        // Release the hook mutex before the rollback path tries to lock it again.
        let failure = {
            let hook = s.hooks.on_launch_at_startup.lock();
            hook.as_ref().and_then(|apply| apply(enabled).err())
        };
        if let Some(e) = failure {
            tod_core::log::error_at(
                tod_core::log::Layer::Platform,
                format!("could not apply launch-at-startup={enabled}: {e}; rolling back"),
            );
            let _ = persist_settings(s.settings.clone(), previous.clone()).await;
            if file_changed {
                let path = tod_core::appdir::path("app.log");
                let _ = tod_core::log::set_file_logging(
                    previous.save_logs_to_file,
                    &path.to_string_lossy(),
                );
            }
            if let Some(hook) = s.hooks.on_launch_at_startup.lock().as_ref() {
                let _ = hook(previous.launch_at_startup);
            }
            return api_err(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("could not update launch at startup: {e}"),
            );
        }
    }

    // Per-app bypass applies to the next flow without a reconnect: unlike
    // domain pins (OS routes), the decision is made per flow in userspace.
    if s.settings.get().bypass_processes != previous.bypass_processes {
        s.engine
            .set_bypass_processes(&s.settings.get().bypass_processes);
    }

    // REL-W-12: domain bypass + kill-switch/direct-fallback are pushed
    // live (teardown blocking and the dialer fallback follow the current
    // preference, not the connect-time snapshot). Structural changes
    // (TUN mode, ports, transport, DoH endpoint) still need a reconnect —
    // reported via `requireReconnect` below so the UI can say so instead
    // of a misleading bare "Saved".
    let current = s.settings.get();
    if current.bypass_domains != previous.bypass_domains {
        s.engine.set_bypass_domains(&current.bypass_domains);
    }
    if current.kill_switch != previous.kill_switch
        || current.direct_fallback != previous.direct_fallback
    {
        s.engine
            .set_live_kill_switch(current.kill_switch, current.direct_fallback);
    }
    let live_state = s.engine.status().state;
    let require_reconnect = matches!(
        live_state,
        tod_core::ConnState::Connected | tod_core::ConnState::Connecting
    ) && (current.tun_mode != previous.tun_mode
        || current.kill_switch != previous.kill_switch
        || current.socks_port != previous.socks_port
        || current.http_port != previous.http_port
        || current.transport != previous.transport
        || current.doh_endpoint != previous.doh_endpoint
        // REL-A-08: bypass pins/exclusions are connect-time state.
        || current.bypass_domains != previous.bypass_domains
        || (s.platform == "android"
            && current.bypass_processes != previous.bypass_processes));

    tod_core::log::set_verbose(s.settings.get().verbose_logs);
    if !file_changed && s.settings.get().verbose_logs != previous.verbose_logs {
        tod_core::log::info_at(
            tod_core::log::Layer::Application,
            format!("verbose logging enabled={}", s.settings.get().verbose_logs),
        );
    }
    // Settings fields at top level (existing clients read them directly),
    // plus the REL-W-12 reconnect flag.
    let mut body = serde_json::to_value(s.settings.get()).unwrap_or_else(|_| serde_json::json!({}));
    if let Some(obj) = body.as_object_mut() {
        obj.insert(
            "requireReconnect".to_string(),
            serde_json::Value::Bool(require_reconnect),
        );
    }
    api_json(body)
}

fn validate_settings_patch(
    patch: &serde_json::Map<String, serde_json::Value>,
    current: &Settings,
) -> Result<(), String> {
    if let Some(v) = patch.get("theme") {
        let s = v
            .as_str()
            .ok_or_else(|| "theme must be a string".to_string())?;
        if !matches!(s, "system" | "light" | "dark") {
            return Err(format!("invalid theme: {s}"));
        }
    }
    if let Some(v) = patch.get("language") {
        let s = v
            .as_str()
            .ok_or_else(|| "language must be a string".to_string())?;
        if !matches!(s, "en" | "fa") {
            return Err(format!("invalid language: {s}"));
        }
    }
    if let Some(v) = patch.get("transport") {
        let s = v
            .as_str()
            .ok_or_else(|| "transport must be a string".to_string())?;
        // CQ-W-12: h3 is not implemented in this build — reject at
        // validation (400 invalid-settings) instead of failing at connect.
        if !matches!(s, "auto" | "h2") {
            return Err(format!(
                "invalid transport: {s} (this build implements HTTP/2 only)"
            ));
        }
    }
    let parse_port = |key: &str| -> Result<Option<u16>, String> {
        let Some(v) = patch.get(key) else {
            return Ok(None);
        };
        let n = v
            .as_u64()
            .ok_or_else(|| format!("{key} must be an integer between 1 and 65535"))?;
        if n == 0 || n > u16::MAX as u64 {
            return Err(format!("{key} must be between 1 and 65535"));
        }
        Ok(Some(n as u16))
    };
    let socks = parse_port("socksPort")?.unwrap_or(current.socks_port);
    let http = parse_port("httpPort")?.unwrap_or(current.http_port);
    if socks == http {
        return Err("socksPort and httpPort must be different".to_string());
    }
    Ok(())
}

fn apply_patch(next: &mut Settings, patch: &serde_json::Map<String, serde_json::Value>) {
    let get_str = |k: &str| patch.get(k).and_then(|v| v.as_str()).map(|s| s.to_string());
    let get_bool = |k: &str| patch.get(k).and_then(|v| v.as_bool());
    // Reject out-of-range values instead of truncating (65537 must not
    // silently become port 1).
    let get_u16 = |k: &str| {
        patch
            .get(k)
            .and_then(|v| v.as_u64())
            .and_then(|n| u16::try_from(n).ok())
    };
    if let Some(v) = get_str("theme") {
        next.theme = v;
    }
    if let Some(v) = get_str("language") {
        next.language = v;
    }
    if let Some(v) = get_str("countryCode") {
        next.country_code = v;
    }
    if let Some(v) = get_str("cityCode") {
        next.city_code = v;
    }
    if let Some(v) = get_str("dohEndpoint") {
        next.doh_endpoint = v;
    }
    if let Some(v) = get_str("transport") {
        next.transport = v;
    }
    if let Some(v) = get_bool("verifyExit") {
        next.verify_exit = v;
    }
    if let Some(v) = get_u16("socksPort") {
        next.socks_port = v;
    }
    if let Some(v) = get_u16("httpPort") {
        next.http_port = v;
    }
    if let Some(v) = get_bool("setSystemProxy") {
        next.set_system_proxy = v;
    }
    if let Some(v) = get_bool("tunMode") {
        next.tun_mode = v;
    }
    if let Some(v) = get_bool("directFallback") {
        next.direct_fallback = v;
    }
    if let Some(v) = get_bool("killSwitch") {
        next.kill_switch = v;
    }
    if let Some(arr) = patch.get("bypassDomains").and_then(|v| v.as_array()) {
        next.bypass_domains = arr
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect();
    }
    if let Some(arr) = patch.get("bypassProcesses").and_then(|v| v.as_array()) {
        next.bypass_processes = arr
            .iter()
            .filter_map(|v| v.as_str().map(|s| s.to_string()))
            .collect();
    }
    if let Some(v) = get_bool("launchAtStartup") {
        next.launch_at_startup = v;
    }
    if let Some(v) = get_bool("startMinimized") {
        next.start_minimized = v;
    }
    if let Some(v) = get_bool("verboseLogs") {
        next.verbose_logs = v;
    }
    if let Some(v) = get_bool("saveLogsToFile") {
        next.save_logs_to_file = v;
    }
    if let Some(v) = get_bool("autoConnect") {
        next.auto_connect = v;
    }
    if let Some(v) = get_bool("closeToTray") {
        next.close_to_tray = v;
    }
    // Both flags being set would let traffic escape during the rebuild
    // window while the UI still claims the kill switch is active.
    if next.kill_switch && next.direct_fallback {
        tod_core::log::warn_at(
            tod_core::log::Layer::Application,
            "direct fallback was disabled because the kill switch is enabled",
        );
        next.direct_fallback = false;
    }
}

#[derive(Deserialize)]
struct LocationsQuery {
    #[serde(default)]
    refresh: Option<String>,
}

#[derive(Serialize)]
struct ProcessInfo {
    /// Exe basename, for display.
    name: String,
    /// Human-friendly app name derived from the exe basename.
    #[serde(rename = "friendlyName")]
    friendly_name: String,
    /// Full exe path. This is what `bypassProcesses` stores.
    path: String,
    pid: u32,
    /// Instances of this exe currently running.
    count: u32,
    /// True for Windows OS/system executables and non-window background helpers
    /// hidden by default in the picker (still searchable and addable).
    #[serde(rename = "isSystem")]
    is_system: bool,
    /// True when at least one running instance owns a visible titled window.
    #[serde(rename = "hasWindow")]
    has_window: bool,
    /// Install directory used to offer helper processes in the same app folder.
    /// Always `None` for shared/system folders (Windows, System32, Program Files, etc.).
    #[serde(rename = "groupDir", skip_serializing_if = "Option::is_none")]
    group_dir: Option<String>,
    /// Cached `data:image/png;base64,...` icon extracted from the executable.
    #[serde(skip_serializing_if = "Option::is_none")]
    icon: Option<String>,
}

/// Derive a clean display label from an exe basename (e.g. `anydesk.exe` -> `Anydesk`,
/// `GoogleChrome.exe` -> `GoogleChrome`, `ms-teams.exe` -> `Ms Teams`).
#[cfg(any(target_os = "windows", test))]
fn friendly_exe_name(name: &str) -> String {
    let stem = name
        .strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".EXE"))
        .unwrap_or(name)
        .trim();
    if stem.is_empty() {
        return name.to_string();
    }
    if stem.contains('-') || stem.contains('_') {
        return stem
            .split(['-', '_'])
            .filter(|part| !part.is_empty())
            .map(|part| {
                let mut chars = part.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
    }
    let mut chars = stem.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => name.to_string(),
    }
}

/// True when `path` resides in a Windows OS/system directory that should be
/// hidden unless the user enables "Show system processes".
#[cfg(any(target_os = "windows", test))]
fn is_system_process_path(path: &str) -> bool {
    let norm = path.trim().replace('/', "\\").to_ascii_lowercase();
    const SYSTEM_MARKERS: [&str; 6] = [
        "\\windows\\system32\\",
        "\\windows\\syswow64\\",
        "\\windows\\winsxs\\",
        "\\windows\\servicing\\",
        "\\windows\\systemapps\\",
        "\\windows\\immersivecontrolpanel\\",
    ];
    if SYSTEM_MARKERS.iter().any(|m| norm.contains(m)) {
        return true;
    }
    if let Some(after_drive) = norm.get(2..) {
        if after_drive.starts_with("\\windows\\") && !after_drive.contains("\\temp\\") {
            let depth = after_drive.matches('\\').count();
            if depth <= 2 {
                return true;
            }
        }
    }
    false
}

/// Returns the parent directory of `path` only when it is safe to group
/// helper executables from the same install folder. Never groups by shared
/// roots like `System32`, `Windows`, `Program Files`, `AppData\Local`, etc.
#[cfg(any(target_os = "windows", test))]
fn safe_group_dir(path: &str) -> Option<String> {
    let norm = path.trim().replace('/', "\\");
    let (dir, _) = norm.rsplit_once('\\')?;
    let dir_lower = dir.to_ascii_lowercase();
    if is_system_process_path(&norm) {
        return None;
    }
    // Reject bare drive roots ("C:", "C:\") and shallow shared roots.
    let trimmed = dir_lower.trim_end_matches('\\');
    if trimmed.len() <= 3 {
        return None;
    }
    const SHARED_DIRS: [&str; 12] = [
        "\\windows",
        "\\windows\\system32",
        "\\windows\\syswow64",
        "\\program files",
        "\\program files (x86)",
        "\\programdata",
        "\\users",
        "\\appdata",
        "\\appdata\\local",
        "\\appdata\\roaming",
        "\\appdata\\local\\temp",
        "\\downloads",
    ];
    if SHARED_DIRS.iter().any(|suffix| trimmed.ends_with(suffix)) {
        return None;
    }
    Some(dir.to_string())
}

async fn handle_processes() -> Response {
    // ToolHelp enumeration plus a path lookup per PID can take tens of
    // milliseconds; keep it off the async workers.
    let processes = tokio::task::spawn_blocking(list_running_exes)
        .await
        .unwrap_or_default();
    api_json(processes)
}

#[derive(serde::Deserialize)]
struct ProcessIconsRequest {
    #[serde(default)]
    paths: Vec<String>,
}

async fn handle_processes_icons(Json(req): Json<ProcessIconsRequest>) -> Response {
    let paths: Vec<String> = req
        .paths
        .into_iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty() && p.len() <= 512)
        .take(64)
        .collect();
    if paths.is_empty() {
        return api_json(serde_json::json!({ "icons": {} }));
    }
    let icons = tokio::task::spawn_blocking(move || {
        #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
        let mut map = serde_json::Map::new();
        #[cfg(target_os = "windows")]
        for path in paths {
            if let Some(icon) = lookup_saved_exe_icon(&path) {
                map.insert(path, serde_json::Value::String(icon));
            }
        }
        #[cfg(not(target_os = "windows"))]
        let _ = paths;
        map
    })
    .await
    .unwrap_or_default();
    api_json(serde_json::json!({ "icons": icons }))
}

#[cfg(target_os = "windows")]
fn lookup_saved_exe_icon(path: &str) -> Option<String> {
    let lower = path.to_ascii_lowercase();
    if !lower.ends_with(".exe") {
        return None;
    }
    // Avoid probing UNC/device paths when a user saved a remote or special path.
    if path.starts_with("\\\\") {
        return None;
    }
    if !std::path::Path::new(path).is_file() {
        return None;
    }
    cached_exe_icon(path)
}

async fn handle_processes_browse(State(s): State<Arc<AppState>>) -> Response {
    let has_hook = s.hooks.on_browse_exe.lock().is_some();
    if !has_hook {
        return api_err(
            StatusCode::NOT_IMPLEMENTED,
            "native file browser is unavailable on this platform",
        );
    }
    let hooks = s.hooks.clone();
    let result = tokio::task::spawn_blocking(move || {
        let guard = hooks.on_browse_exe.lock();
        let Some(hook) = guard.as_ref() else {
            return Ok(None);
        };
        hook()
    })
    .await
    .map_err(|e| format!("browse task failed: {e}"))
    .and_then(|r| r);
    match result {
        Ok(path) => api_json(serde_json::json!({ "path": path })),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

/// Running processes grouped by exe path, sorted by exe name. Todnet
/// itself is excluded: it can never be bypassed (see `SharedProcessBypass`).
fn list_running_exes() -> Vec<ProcessInfo> {
    #[cfg(target_os = "windows")]
    {
        list_running_exes_windows()
    }
    #[cfg(not(target_os = "windows"))]
    {
        Vec::new()
    }
}

#[cfg(any(target_os = "windows", test))]
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Minimal zero-dependency RGBA PNG encoder (uncompressed deflate stored block).
/// Used only for small 32x32 cached app icons (~4.1 KB each).
#[cfg(any(target_os = "windows", test))]
fn encode_rgba_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &byte in data {
            crc ^= byte as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }
    fn adler32(data: &[u8]) -> u32 {
        let (mut s1, mut s2) = (1u32, 0u32);
        for &b in data {
            s1 = (s1 + b as u32) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        (s2 << 16) | s1
    }
    fn push_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(tag);
        out.extend_from_slice(data);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }

    let stride = (width as usize) * 4;
    let mut raw = Vec::with_capacity((stride + 1) * height as usize);
    for y in 0..height as usize {
        raw.push(0); // filter type None
        let row_start = y * stride;
        raw.extend_from_slice(&rgba[row_start..row_start + stride]);
    }
    // zlib stream with single/multiple uncompressed deflate blocks (max 65535 bytes each).
    let mut zlib = Vec::with_capacity(raw.len() + 32);
    zlib.push(0x78);
    zlib.push(0x01);
    let mut offset = 0usize;
    while offset < raw.len() {
        let remaining = raw.len() - offset;
        let len = remaining.min(65535);
        let is_last = offset + len == raw.len();
        zlib.push(if is_last { 0x01 } else { 0x00 });
        zlib.extend_from_slice(&(len as u16).to_le_bytes());
        zlib.extend_from_slice(&(!(len as u16)).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..offset + len]);
        offset += len;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 64);
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]); // 8-bit RGBA
    push_chunk(&mut png, b"IHDR", &ihdr);
    push_chunk(&mut png, b"IDAT", &zlib);
    push_chunk(&mut png, b"IEND", &[]);
    png
}

#[cfg(target_os = "windows")]
fn cached_exe_icon(path: &str) -> Option<String> {
    static CACHE: std::sync::OnceLock<Mutex<HashMap<String, Option<String>>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = path.replace('/', "\\").to_lowercase();
    if let Some(hit) = cache.lock().get(&key) {
        return hit.clone();
    }
    let extracted = extract_exe_icon_data_uri(path);
    cache.lock().insert(key, extracted.clone());
    extracted
}

#[cfg(target_os = "windows")]
fn extract_exe_icon_data_uri(path: &str) -> Option<String> {
    use std::ffi::c_void;
    const SHGFI_ICON: u32 = 0x0000_0100;
    const SHGFI_LARGEICON: u32 = 0x0000_0000;
    const DI_NORMAL: u32 = 0x0003;
    const BI_RGB: u32 = 0;
    const DIB_RGB_COLORS: u32 = 0;
    const SIZE: i32 = 32;

    #[repr(C)]
    #[allow(non_snake_case)]
    struct ShFileInfoW {
        hIcon: isize,
        iIcon: i32,
        dwAttributes: u32,
        szDisplayName: [u16; 260],
        szTypeName: [u16; 80],
    }
    #[repr(C)]
    #[allow(non_snake_case)]
    struct BitmapInfoHeader {
        biSize: u32,
        biWidth: i32,
        biHeight: i32,
        biPlanes: u16,
        biBitCount: u16,
        biCompression: u32,
        biSizeImage: u32,
        biXPelsPerMeter: i32,
        biYPelsPerMeter: i32,
        biClrUsed: u32,
        biClrImportant: u32,
    }
    #[repr(C)]
    #[allow(non_snake_case)]
    struct BitmapInfo {
        bmiHeader: BitmapInfoHeader,
        bmiColors: [u32; 1],
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHGetFileInfoW(
            psz_path: *const u16,
            dw_file_attributes: u32,
            psfi: *mut ShFileInfoW,
            cb_file_info: u32,
            u_flags: u32,
        ) -> usize;
    }
    #[link(name = "user32")]
    extern "system" {
        fn DestroyIcon(hicon: isize) -> i32;
        fn DrawIconEx(
            hdc: isize,
            x_left: i32,
            y_top: i32,
            h_icon: isize,
            cx_width: i32,
            cy_width: i32,
            istep_if_ani_cur: u32,
            hbr_flicker_free_draw: isize,
            di_flags: u32,
        ) -> i32;
    }
    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: isize) -> isize;
        fn DeleteDC(hdc: isize) -> i32;
        fn SelectObject(hdc: isize, h: isize) -> isize;
        fn DeleteObject(ho: isize) -> i32;
        fn CreateDIBSection(
            hdc: isize,
            pbmi: *const BitmapInfo,
            usage: u32,
            ppv_bits: *mut *mut c_void,
            h_section: isize,
            offset: u32,
        ) -> isize;
    }

    let wide: Vec<u16> = path.encode_utf16().chain(std::iter::once(0)).collect();
    let mut sfi = ShFileInfoW {
        hIcon: 0,
        iIcon: 0,
        dwAttributes: 0,
        szDisplayName: [0; 260],
        szTypeName: [0; 80],
    };
    let ok = unsafe {
        SHGetFileInfoW(
            wide.as_ptr(),
            0,
            &mut sfi,
            std::mem::size_of::<ShFileInfoW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if ok == 0 || sfi.hIcon == 0 {
        return None;
    }
    let hicon = sfi.hIcon;
    let out = unsafe {
        let hdc = CreateCompatibleDC(0);
        if hdc == 0 {
            DestroyIcon(hicon);
            return None;
        }
        let bmi = BitmapInfo {
            bmiHeader: BitmapInfoHeader {
                biSize: std::mem::size_of::<BitmapInfoHeader>() as u32,
                biWidth: SIZE,
                biHeight: -SIZE, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            bmiColors: [0],
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let hbmp = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, 0, 0);
        if hbmp == 0 || bits.is_null() {
            if hbmp != 0 {
                DeleteObject(hbmp);
            }
            DeleteDC(hdc);
            DestroyIcon(hicon);
            return None;
        }
        let old = SelectObject(hdc, hbmp);
        let pixel_bytes = (SIZE * SIZE * 4) as usize;
        std::ptr::write_bytes(bits.cast::<u8>(), 0, pixel_bytes);
        DrawIconEx(hdc, 0, 0, hicon, SIZE, SIZE, 0, 0, DI_NORMAL);
        let bgra = std::slice::from_raw_parts(bits.cast::<u8>(), pixel_bytes);
        let mut rgba = Vec::with_capacity(pixel_bytes);
        let mut has_alpha = false;
        for px in bgra.as_chunks::<4>().0 {
            if px[3] != 0 {
                has_alpha = true;
            }
            rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
        }
        if !has_alpha {
            // Some legacy icons omit alpha; keep visible pixels opaque.
            for px in rgba.as_chunks_mut::<4>().0 {
                if px[0] != 0 || px[1] != 0 || px[2] != 0 {
                    px[3] = 255;
                }
            }
        }
        let any_visible = rgba.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
        SelectObject(hdc, old);
        DeleteObject(hbmp);
        DeleteDC(hdc);
        DestroyIcon(hicon);
        if !any_visible {
            return None;
        }
        let png = encode_rgba_png(SIZE as u32, SIZE as u32, &rgba);
        Some(format!("data:image/png;base64,{}", encode_base64(&png)))
    };
    out
}

/// True when a process runs in Windows Session 0 (non-interactive background
/// services such as Armsvc, svchost, spoolsv, etc.). User-facing apps run in
/// interactive sessions (SessionId >= 1).
#[cfg(any(target_os = "windows", test))]
fn is_background_service_session(session_id: Option<u32>) -> bool {
    session_id == Some(0)
}

/// True when `path` looks like a user-installed application directory rather
/// than a shared Common Files background updater or OS helper folder.
#[cfg(any(target_os = "windows", test))]
fn is_installed_app_path(path: &str) -> bool {
    let norm = path.trim().replace('/', "\\").to_ascii_lowercase();
    if norm.contains("\\common files\\") {
        return false;
    }
    norm.contains("\\program files\\")
        || norm.contains("\\program files (x86)\\")
        || norm.contains("\\appdata\\local\\programs\\")
}

/// Classifies whether an executable belongs under "Show system processes".
/// Visible-window apps and user-installed apps stay visible by default; OS
/// system binaries, Session 0 services, and other background helpers are
/// grouped under "Show system processes" (while staying searchable/addable).
#[cfg(any(target_os = "windows", test))]
fn classify_is_system(path: &str, is_service: bool, has_window: bool) -> bool {
    if is_system_process_path(path) || is_service {
        return true;
    }
    if has_window {
        return false;
    }
    !is_installed_app_path(path)
}

#[cfg(target_os = "windows")]
fn visible_window_pids() -> std::collections::HashSet<u32> {
    use std::collections::HashSet;
    #[link(name = "user32")]
    extern "system" {
        fn EnumWindows(
            lp_enum_func: unsafe extern "system" fn(isize, isize) -> i32,
            l_param: isize,
        ) -> i32;
        fn IsWindowVisible(hwnd: isize) -> i32;
        fn GetWindowTextLengthW(hwnd: isize) -> i32;
        fn GetWindowThreadProcessId(hwnd: isize, lpdw_process_id: *mut u32) -> u32;
    }
    unsafe extern "system" fn callback(hwnd: isize, lparam: isize) -> i32 {
        if IsWindowVisible(hwnd) != 0 && GetWindowTextLengthW(hwnd) > 0 {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid > 4 {
                let set = &mut *(lparam as *mut HashSet<u32>);
                set.insert(pid);
            }
        }
        1
    }
    let mut pids = HashSet::new();
    unsafe {
        EnumWindows(callback, (&mut pids as *mut HashSet<u32>) as isize);
    }
    pids
}

#[cfg(target_os = "windows")]
fn process_session_id(pid: u32) -> Option<u32> {
    #[link(name = "kernel32")]
    extern "system" {
        fn ProcessIdToSessionId(dw_process_id: u32, p_session_id: *mut u32) -> i32;
    }
    let mut session_id = 0u32;
    let ok = unsafe { ProcessIdToSessionId(pid, &mut session_id) };
    (ok != 0).then_some(session_id)
}

#[cfg(target_os = "windows")]
fn list_running_exes_windows() -> Vec<ProcessInfo> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let own = std::env::current_exe()
        .map(|p| p.to_string_lossy().replace('/', "\\").to_lowercase())
        .unwrap_or_default();
    let exe_path = |pid: u32| -> Option<String> {
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buf = vec![0u16; 1024];
            let mut len = buf.len() as u32;
            let result = QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_FORMAT(0),
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .ok()
            .map(|_| String::from_utf16_lossy(&buf[..len as usize]));
            let _ = CloseHandle(handle);
            result
        }
    };

    let window_pids = visible_window_pids();
    let mut grouped: HashMap<String, ProcessInfo> = HashMap::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return Vec::new();
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut has = Process32FirstW(snapshot, &mut entry).is_ok();
        while has {
            let pid = entry.th32ProcessID;
            if pid > 4 {
                if let Some(path) = exe_path(pid) {
                    let key = path.replace('/', "\\").to_lowercase();
                    if key != own {
                        let name = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_string();
                        let friendly_name = friendly_exe_name(&name);
                        let is_service = is_background_service_session(process_session_id(pid));
                        let has_window = window_pids.contains(&pid);
                        let is_system = classify_is_system(&path, is_service, has_window);
                        let group_dir = safe_group_dir(&path);
                        let icon = cached_exe_icon(&path);
                        grouped
                            .entry(key)
                            .and_modify(|info| {
                                info.count += 1;
                                if has_window {
                                    info.has_window = true;
                                }
                                // Keep the app visible if any instance has a visible window
                                // or runs interactively as an installed app.
                                let merged_sys = classify_is_system(
                                    &info.path,
                                    is_service && info.is_system,
                                    info.has_window,
                                );
                                if !merged_sys {
                                    info.is_system = false;
                                }
                            })
                            .or_insert(ProcessInfo {
                                name,
                                friendly_name,
                                path,
                                pid,
                                count: 1,
                                is_system,
                                has_window,
                                group_dir,
                                icon,
                            });
                    }
                }
            }
            has = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    let mut out: Vec<ProcessInfo> = grouped.into_values().collect();
    out.sort_by(|a, b| {
        b.has_window
            .cmp(&a.has_window)
            .then_with(|| a.is_system.cmp(&b.is_system))
            .then_with(|| {
                a.friendly_name
                    .to_lowercase()
                    .cmp(&b.friendly_name.to_lowercase())
            })
    });
    out
}

async fn handle_locations(
    State(s): State<Arc<AppState>>,
    Query(q): Query<LocationsQuery>,
) -> Response {
    let force = q.refresh.as_deref() == Some("1") || q.refresh.as_deref() == Some("true");
    let cached = s.location_cache.lock().locations.clone();
    if let Err(e) = refresh_locations(&s, force).await {
        if cached.is_empty() {
            return api_err(StatusCode::BAD_GATEWAY, e);
        }
        // A forced or stale refresh can fail because the network is briefly
        // unavailable. The last complete snapshot is still useful, so serve
        // it instead of turning a transient outage into an empty Locations
        // page.
        tod_core::log::warn_at(
            tod_core::log::Layer::Application,
            format!("refreshing locations failed; serving the cached snapshot: {e}"),
        );
    }

    let (locs, revision) = {
        let mut snapshot = s.location_cache.lock();
        apply_snapshot_latency(&mut snapshot, &s.latency);
        (snapshot.locations.clone(), snapshot.revision)
    };
    if locs.is_empty() {
        return api_err(
            StatusCode::BAD_GATEWAY,
            "could not load the server list; check your connection and try again",
        );
    }

    // Kick off latency probing in the background for unknown edges. The list
    // is already usable; the measurements appear on the next poll.
    schedule_location_latency_probes(&s);

    // The Go frontend expects a raw array. Accepting an object here was the
    // only difference between a working Locations page and an empty one.
    let mut response = api_json(locs);
    if let Ok(value) = axum::http::HeaderValue::from_str(&revision.to_string()) {
        response.headers_mut().insert("x-locations-revision", value);
    }
    response
}

/// The server list as it is kept on disk between runs.
///
/// Fetching it is the app's first outbound name resolution, which on some
/// machines freezes the process for seconds. Keeping the last answer means a
/// launch can paint the location names straight from disk: the window is
/// usable before anything is sent to the network, and a machine that is
/// offline still shows the locations it saw last time.
#[derive(Serialize, Deserialize)]
struct SavedLocations {
    #[serde(default)]
    revision: u64,
    // RFC 3339 rather than `DateTime<Utc>`: this crate does not enable
    // chrono's serde feature, and the exact type has no business in the file.
    #[serde(rename = "refreshedAt", default)]
    refreshed_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    etag: Option<String>,
    #[serde(default)]
    locations: Vec<Location>,
}

/// Applies the live TTL cache to the authoritative snapshot. Returns true
/// when any displayed latency changed; the revision only advances on a real
/// change so 1 Hz state polls are not invalidated for nothing.
fn apply_snapshot_latency(snapshot: &mut LocationSnapshot, cache: &LatencyCache) -> bool {
    let before: Vec<Option<i64>> = snapshot
        .locations
        .iter()
        .map(|location| location.latency_ms)
        .collect();
    tod_net::latency::apply_latency(&mut snapshot.locations, cache);
    let changed = snapshot
        .locations
        .iter()
        .zip(before)
        .any(|(location, old)| location.latency_ms != old);
    if changed {
        snapshot.revision = snapshot.revision.saturating_add(1);
    }
    changed
}

fn load_location_snapshot() -> LocationSnapshot {
    load_location_snapshot_from(&tod_core::appdir::path("locations.json"))
}

fn load_location_snapshot_from(path: &std::path::Path) -> LocationSnapshot {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return LocationSnapshot::default(),
        Err(e) => {
            tod_core::log::warn_at(
                tod_core::log::Layer::Application,
                format!("the saved server list could not be read: {e}"),
            );
            return LocationSnapshot::default();
        }
    };
    match serde_json::from_str::<SavedLocations>(&text) {
        Ok(mut saved) if !saved.locations.is_empty() => {
            // SPD-W-01: persisted latency has no timestamp and can outlive
            // the 300 s TTL across restarts. Never trust it; measurements
            // come only from the live cache.
            for location in &mut saved.locations {
                location.latency_ms = None;
            }
            LocationSnapshot {
                locations: saved.locations,
                refreshed_at: saved
                    .refreshed_at
                    .and_then(|at| DateTime::parse_from_rfc3339(&at).ok())
                    .map(|at| at.with_timezone(&Utc)),
                etag: saved.etag,
                revision: saved.revision,
            }
        }
        Ok(_) => LocationSnapshot::default(),
        Err(e) => {
            tod_core::log::warn_at(
                tod_core::log::Layer::Application,
                format!("the saved server list is not readable, starting empty: {e}"),
            );
            LocationSnapshot::default()
        }
    }
}

fn save_location_snapshot(snapshot: &LocationSnapshot) {
    save_location_snapshot_to(&tod_core::appdir::path("locations.json"), snapshot);
}

fn save_location_snapshot_to(path: &std::path::Path, snapshot: &LocationSnapshot) {
    // SPD-W-01: latency is volatile (TTL cache only); strip it so the disk
    // copy cannot be mistaken for a fresh measurement on the next launch.
    let locations: Vec<Location> = snapshot
        .locations
        .iter()
        .cloned()
        .map(|mut location| {
            location.latency_ms = None;
            location
        })
        .collect();
    let saved = SavedLocations {
        revision: snapshot.revision,
        refreshed_at: snapshot.refreshed_at.map(|at| at.to_rfc3339()),
        etag: snapshot.etag.clone(),
        locations,
    };
    let bytes = match serde_json::to_vec(&saved) {
        Ok(bytes) => bytes,
        Err(e) => {
            tod_core::log::warn_at(
                tod_core::log::Layer::Application,
                format!("the server list could not be serialized: {e}"),
            );
            return;
        }
    };
    // Reuse the shared atomic writer: plain std::fs::rename cannot replace an
    // existing file on Windows, and a fixed ".tmp" name collided between
    // writers. Backup-and-restore keeps the previous copy on failure.
    if let Err(e) = tod_core::atomic::write(path, &bytes) {
        tod_core::log::warn_at(
            tod_core::log::Layer::Application,
            format!("the server list could not be saved: {e}"),
        );
    }
}

fn locations_from_countries(countries: &[serverlist::Country]) -> Vec<Location> {
    let mut out = Vec::new();
    let mut seen_hosts = std::collections::HashSet::new();
    for c in countries {
        for city in &c.cities {
            for srv in &city.servers {
                let host = if srv.port == 443 {
                    srv.hostname.clone()
                } else {
                    format!("{}:{}", srv.hostname, srv.port)
                };
                if host.is_empty() || !seen_hosts.insert(host.clone()) {
                    continue;
                }
                out.push(Location {
                    country_name: c.name.clone(),
                    country_code: c.code.clone(),
                    city_name: city.name.clone(),
                    city_code: city.code.clone(),
                    host,
                    latency_ms: None,
                });
            }
        }
    }
    out.sort_by(|a, b| {
        a.country_name
            .cmp(&b.country_name)
            .then_with(|| a.city_name.cmp(&b.city_name))
            .then_with(|| a.host.cmp(&b.host))
    });
    out
}

async fn refresh_locations(s: &Arc<AppState>, force: bool) -> Result<(), String> {
    // Wait for an existing refresh to finish. The old boolean guard returned
    // immediately, which made a concurrent startup request publish (and serve)
    // an empty location list.
    let _refresh = s.location_refresh.lock().await;
    s.metric_location_refresh
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    let (has_locations, age, if_none_match) = {
        let snapshot = s.location_cache.lock();
        let has = !snapshot.locations.is_empty();
        let age = snapshot.refreshed_at.map(|at| Utc::now() - at);
        let etag = if has { snapshot.etag.clone() } else { None };
        (has, age, etag)
    };
    if !force && has_locations && age.is_some_and(|d| d < chrono::Duration::minutes(15)) {
        return Ok(());
    }

    let started = std::time::Instant::now();
    let outcome = tokio::time::timeout(
        Duration::from_secs(45),
        serverlist::fetch_server_list_if_modified(if_none_match.as_deref()),
    )
    .await
    .map_err(|_| "fetching server list: timed out".to_string())?
    .map_err(|e| format!("fetching server list: {e}"))?;
    let (countries, etag) = match outcome {
        serverlist::FetchOutcome::NotModified => {
            let published = {
                let mut snapshot = s.location_cache.lock();
                snapshot.refreshed_at = Some(Utc::now());
                snapshot.clone()
            };
            save_location_snapshot(&published);
            tod_core::log::debug_at(
                tod_core::log::Layer::Application,
                format!(
                    "server list unchanged (304 Not Modified); kept {} cached locations",
                    published.locations.len()
                ),
            );
            schedule_location_latency_probes(s);
            return Ok(());
        }
        serverlist::FetchOutcome::Modified { countries, etag } => (countries, etag),
    };
    let mut locations = locations_from_countries(&countries);
    if locations.is_empty() {
        return Err("the server list contained no usable locations".to_string());
    }
    tod_net::latency::apply_latency(&mut locations, &s.latency);

    // Publish the country data and its flattened view together. Readers now
    // see either the previous complete snapshot or this complete snapshot.
    let published = {
        let mut snapshot = s.location_cache.lock();
        snapshot.locations = locations;
        snapshot.refreshed_at = Some(Utc::now());
        snapshot.etag = etag;
        snapshot.revision = snapshot.revision.saturating_add(1);
        snapshot.clone()
    };
    // Keep the next launch's first frame free of a network call.
    save_location_snapshot(&published);
    tod_core::log::info_at(
        tod_core::log::Layer::Application,
        format!(
            "loaded {} locations in {} ms",
            published.locations.len(),
            started.elapsed().as_millis()
        ),
    );
    schedule_location_latency_probes(s);
    Ok(())
}

fn schedule_location_latency_probes(s: &Arc<AppState>) {
    // In TUN mode the default route captures these direct TCP probes and the
    // tunnel carries them to the edge, which refuses CONNECT to other edges
    // with 502. Their measurements would be wrong and they flood the log.
    let status = s.engine.status();
    if status.state == ConnState::Connected && status.mode.as_deref() == Some("tun") {
        return;
    }
    let hosts: Vec<String> = s
        .location_cache
        .lock()
        .locations
        .iter()
        .map(|location| location.host.clone())
        .collect();
    if hosts.is_empty() {
        return;
    }
    let latency = s.latency.clone();
    let state = s.clone();
    tokio::spawn(async move {
        // Skip when a batch is already in flight, and hold the guard until
        // this batch finishes so repeated Locations visits cannot fan out.
        let Ok(_guard) = state.probe_lock.try_lock() else {
            return;
        };
        state
            .metric_probe_batches
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _ = tod_net::latency::measure_latencies(&hosts, &latency).await;
        // Copy the measurements back into the authoritative snapshot. The
        // next connect reads this list, so a probe that finished after the
        // response was built still improves edge selection.
        let mut snapshot = state.location_cache.lock();
        apply_snapshot_latency(&mut snapshot, &latency);
    });
}

#[derive(Deserialize)]
struct LogsQuery {
    #[serde(default)]
    since: Option<String>,
}

async fn handle_logs(Query(q): Query<LogsQuery>) -> Response {
    let since: i64 = q.since.as_deref().unwrap_or("0").parse().unwrap_or(0);
    let recs = tod_core::log::since(since);
    let out: Vec<serde_json::Value> = recs
        .into_iter()
        .map(|r| serde_json::json!({ "seq": r.seq, "entry": r.entry }))
        .collect();
    api_json(serde_json::json!({ "logs": out }))
}

/// Lightweight, rate-limited counters for support diagnosing a slow UI or a
/// probe storm. No emails, tokens, hosts or payloads are included.
async fn handle_metrics(State(s): State<Arc<AppState>>) -> Response {
    {
        let mut last = s.metrics_last_read.lock();
        let now = std::time::Instant::now();
        if last.is_some_and(|at| now.duration_since(at) < std::time::Duration::from_secs(1)) {
            return api_err(
                StatusCode::TOO_MANY_REQUESTS,
                "metrics are rate limited to once per second",
            );
        }
        *last = Some(now);
    }
    let status = s.engine.status();
    api_json(serde_json::json!({
        "uptimeSecs": s.started_at.elapsed().as_secs(),
        "state": status.state,
        "activeConns": status.active_conns,
        "totalConns": status.total_conns,
        "locationRefresh": s.metric_location_refresh.load(std::sync::atomic::Ordering::Relaxed),
        "probeBatches": s.metric_probe_batches.load(std::sync::atomic::Ordering::Relaxed),
        "hookTimeouts": s.metric_hook_timeouts.load(std::sync::atomic::Ordering::Relaxed),
    }))
}

async fn handle_diagnostics(State(s): State<Arc<AppState>>) -> Response {
    let status = s.engine.status();
    let (fxa, guardian_e, serverlist_e) = tod_auth::endpoints::diagnostics();
    let (limited_bandwidth, served_by) = tod_auth::guardian::diagnostics_snapshot();
    let (exit_colo, exit_tls) = tod_net::engine::exit_trace_diagnostics();
    let app_log = tod_core::log::file_path();
    let file_enabled = tod_core::log::file_enabled();
    let file_error = tod_core::log::file_error();
    let limited_label = match limited_bandwidth {
        Some(true) => "true",
        Some(false) => "false",
        None => "(unknown)",
    };
    #[cfg(target_os = "windows")]
    let nrpt_label = match tod_net::tun::netcfg::nrpt_diagnostics() {
        (Some(true), _) => "installed".to_string(),
        (Some(false), Some(err)) => format!("NOT installed (SMHNR may leak): {err}"),
        (Some(false), None) => "NOT installed (SMHNR may leak)".to_string(),
        (None, _) => "(not active)".to_string(),
    };
    #[cfg(not(target_os = "windows"))]
    let nrpt_label = "(n/a)".to_string();
    let text = format!(
        "Todnet diagnostics\nversion: {}\nplatform: {}\nstate: {:?}\nproxyOwned: {}\nelevated: {}\nfxa: {}\nguardian: {}\nserverlist: {}\nlimitedBandwidth: {}\nxServedBy: {}\nexitColo: {}\nexitTls: {}\nnrptRule: {}\napp.log: {}\nfile logging: {}\nfile logging error: {}\nproxy-restore: {}\n",
        s.version,
        s.platform,
        status.state,
        s.engine.proxy_owned(),
        is_elevated(),
        fxa,
        guardian_e,
        serverlist_e,
        limited_label,
        served_by.as_deref().unwrap_or("(none)"),
        exit_colo.as_deref().unwrap_or("(none)"),
        exit_tls.as_deref().unwrap_or("(none)"),
        nrpt_label,
        if app_log.is_empty() { "(none)" } else { &app_log },
        file_enabled,
        file_error.as_deref().unwrap_or("(none)"),
        tod_core::appdir::path("proxy-restore.json").display(),
    );
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    (StatusCode::OK, headers, text).into_response()
}

async fn handle_show(State(s): State<Arc<AppState>>) -> Response {
    {
        let guard = s.hooks.on_show.lock();
        if let Some(f) = guard.as_ref() {
            f();
        }
    }
    api_json(serde_json::json!({ "ok": true }))
}

async fn handle_ready(State(s): State<Arc<AppState>>) -> Response {
    if let Some(f) = s.hooks.on_ready.lock().as_ref() {
        f();
    }
    api_json(serde_json::json!({ "ok": true }))
}

async fn handle_quit(State(s): State<Arc<AppState>>) -> Response {
    if let Some(f) = s.hooks.on_quit.lock().as_ref() {
        f();
    }
    api_json(serde_json::json!({ "ok": true }))
}

async fn handle_elevate(State(s): State<Arc<AppState>>) -> Response {
    // Already an administrator: nothing to do, TUN mode works.
    if is_elevated() {
        return api_json(serde_json::json!({ "ok": true, "elevated": true }));
    }
    let outcome = s
        .hooks
        .on_elevate
        .lock()
        .as_ref()
        .map(|f| f())
        .unwrap_or_else(|| Err("elevation is not available".to_string()));
    match outcome {
        Ok(()) => api_json(serde_json::json!({ "ok": true })),
        Err(e) => api_err(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

async fn handle_window(State(s): State<Arc<AppState>>, Json(req): Json<WindowRequest>) -> Response {
    if let Err(e) = req.validate() {
        return api_err(StatusCode::BAD_REQUEST, e);
    }
    let hook = s.hooks.on_window.lock();
    let Some(f) = hook.as_ref() else {
        return api_err(
            StatusCode::BAD_REQUEST,
            "native window actions are not available on this platform",
        );
    };
    match f(req) {
        Ok(reply) => api_json(reply),
        Err(e) => {
            tod_core::log::error_at(
                tod_core::log::Layer::Platform,
                format!("native window action failed: {e}"),
            );
            api_err(StatusCode::INTERNAL_SERVER_ERROR, e)
        }
    }
}

#[derive(Deserialize)]
struct TrayNoticeReq {
    title: String,
    text: String,
}

async fn handle_tray_notice(
    State(s): State<Arc<AppState>>,
    Json(req): Json<TrayNoticeReq>,
) -> Response {
    *s.tray_notice.lock() = (req.title.clone(), req.text.clone());
    if let Some(f) = s.hooks.on_tray_notice.lock().as_ref() {
        f();
    }
    api_json(serde_json::json!({ "ok": true }))
}

pub fn api_token(s: &Arc<AppState>) -> String {
    current_api_token(s)
}

pub fn tray_notice(s: &Arc<AppState>) -> (String, String) {
    s.tray_notice.lock().clone()
}

async fn serve_static(
    State(s): State<Arc<AppState>>,
    headers: HeaderMap,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
) -> Response {
    // The served page carries the API token, so the static route must hold
    // the same Host line as `/api/*`: a DNS-rebound origin that can read
    // this response must not learn the credential it needs. The boot-header
    // gate below is what keeps the token from any local process that does
    // not already hold it (SEC-W-01); a browser origin never gets it.
    let expected_host = s.api_host.lock().clone();
    if !expected_host.is_empty() {
        let host = headers
            .get("host")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if host != expected_host {
            return api_err(StatusCode::FORBIDDEN, "invalid local service host");
        }
    }
    // `/` maps to index.html; the fallback route carries no `{path}`
    // parameter, so a `Path` extractor would reject every request here.
    let path = uri.path().trim_start_matches('/');
    let target = if path.is_empty() { "index.html" } else { path };
    let served =
        crate::static_files::lookup(target).or_else(|| crate::static_files::lookup("index.html"));
    if let Some((data, mime)) = served {
        // Loopback is shared with every local process (on Windows incl.
        // other users'), so never serve any UI file to an unauthenticated
        // GET — on any platform. The native hosts send
        // `X-Todnet-Boot: <token>` on the initial navigation (Android via
        // WebView.loadUrl headers, Windows via wry `with_headers`); anyone
        // else gets an empty 403. SEC-W-01, extended to assets by SEC-A-06:
        // a port scan previously distinguished Todnet by its freely served
        // JS/CSS/fonts. Subresources of the authorized page carry the boot
        // cookie set below.
        let presented = presented_credential(&headers, BOOT_HEADER);
        let token = current_api_token(&s);
        if !constant_time_eq(presented.as_bytes(), token.as_bytes()) {
            // Empty body: a distinctive JSON error would let any local
            // app fingerprint that Todnet is running on this port.
            let mut res = StatusCode::FORBIDDEN.into_response();
            add_minor_security_headers(res.headers_mut());
            return res;
        }
        // SEC-A-06: the served HTML is token-less; the credential travels
        // only as the httpOnly boot cookie on this response.
        let body: axum::body::Bytes = match data {
            std::borrow::Cow::Borrowed(bytes) => axum::body::Bytes::from_static(bytes),
            std::borrow::Cow::Owned(vec) => axum::body::Bytes::from(vec),
        };
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::CONTENT_TYPE,
            axum::http::HeaderValue::from_str(mime).unwrap_or_else(|_| {
                axum::http::HeaderValue::from_static("application/octet-stream")
            }),
        );
        // HTML is never cached. Credential-gated bundle assets
        // (css/js/fonts/svg) get a day of private caching — they only
        // change when the binary is rebuilt, and WebViews revalidate after
        // that window. Previously everything was no-store, re-downloading
        // the 133KB font and scripts on every launch.
        let cache_control = if mime.starts_with("text/html") {
            "no-store"
        } else {
            "private, max-age=86400"
        };
        headers.insert(
            axum::http::header::CACHE_CONTROL,
            axum::http::HeaderValue::from_static(cache_control),
        );
        add_minor_security_headers(&mut headers);
        // Defense in depth: the page holds a localhost API token, so even an
        // injection should not be able to send it off-box. The bundled page
        // has no inline scripts (external module only), so script-src needs
        // no 'unsafe-inline'; inline style attributes keep theirs.
        if mime.starts_with("text/html") {
            headers.insert(
                axum::http::header::CONTENT_SECURITY_POLICY,
                axum::http::HeaderValue::from_static(
                    "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; connect-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'",
                ),
            );
            // SEC-A-06: hand the credential to the WebView as an httpOnly
            // cookie (subresources + same-origin API fetches carry it);
            // the HTML itself stays token-less.
            headers.insert(axum::http::header::SET_COOKIE, boot_cookie_header(&token));
        }
        return (StatusCode::OK, headers, body).into_response();
    }
    api_err(StatusCode::NOT_FOUND, "not found")
}

/// Ensure a valid auth for the active (or given) account, refreshing when
/// needed. Returns the auth to use for Guardian calls.
pub async fn ensure_valid_auth(s: &Arc<AppState>, email_hint: &str) -> Option<Auth> {
    ensure_valid_auth_with(s, email_hint, |token: String| async move {
        tod_auth::fxa::fxa_refresh_token(&token).await
    })
    .await
}

/// Same flow as `ensure_valid_auth`, with the network refresh injectable for
/// failure-injection and concurrency tests. Production always uses FxA.
async fn ensure_valid_auth_with<F, Fut>(
    s: &Arc<AppState>,
    email_hint: &str,
    refresh: F,
) -> Option<Auth>
where
    F: Fn(String) -> Fut,
    Fut:
        std::future::Future<Output = Result<tod_auth::fxa::TokenResponse, tod_auth::fxa::FxaError>>,
{
    // One refresh at a time, per process. The validity re-check happens while
    // holding this lock, so a second caller sees the freshly rotated token
    // and skips its own refresh.
    let _refresh_guard = s.refresh_lock.lock().await;
    let (auth, email) = {
        let mut inner = s.inner.lock();
        let email = if email_hint.is_empty() {
            inner.email.clone()
        } else {
            email_hint.to_string()
        };
        let auth = if email.is_empty() {
            inner.auth.clone()
        } else {
            inner
                .accounts
                .find_mut(&email)
                .map(|a| auth_from_account(a))
        };
        (auth, email)
    };
    let mut auth = auth?;
    if auth.valid() {
        return Some(auth);
    }
    if auth.refresh_token.is_empty() {
        return None;
    }
    let refresh_token = auth.refresh_token.clone();
    match refresh(refresh_token).await {
        Ok(tok) => {
            let _accounts_guard = s.accounts_lock.lock().await;
            // The account may have been removed (or signed out and the
            // store replaced) while the refresh was in flight. Returning
            // the pre-refresh auth here would hand the caller expired
            // credentials for an account that no longer exists.
            {
                let mut inner = s.inner.lock();
                let acc = inner.accounts.find_mut(&email)?;
                tod_core::accounts::apply_token_fields(
                    acc,
                    &tok.access_token,
                    &tok.refresh_token,
                    &tok.scope,
                    tok.expires_in,
                );
                auth = auth_from_account(acc);
                if inner.email.eq_ignore_ascii_case(&email) {
                    inner.auth = Some(auth.clone());
                }
            }
            // CQ-W-01: the refresh token has already rotated server-side;
            // losing this save means the next launch cannot sign in. Keep
            // the (working) in-memory session, but surface the failure in
            // the log and the engine status instead of discarding it.
            if let Err(e) = persist_accounts(s).await {
                tod_core::log::error_at(
                    tod_core::log::Layer::Security,
                    format!(
                        "could not save rotated tokens for {email}: {e}; \
                         the sign-in will not survive a restart"
                    ),
                );
                s.engine.update_status(|st| {
                    st.error = Some(
                        "could not save your sign-in; you may need to sign in again".to_string(),
                    );
                });
            }
            Some(auth)
        }
        Err(e) => {
            // CQ-W-05: keep the failure kind in the log (Display is
            // redacted: status/errno only) instead of collapsing every
            // refresh failure into an indistinguishable "not signed in".
            tod_core::log::warn_at(
                tod_core::log::Layer::Security,
                format!("token refresh failed for {email}: {e}"),
            );
            None
        }
    }
}

pub fn is_elevated() -> bool {
    static CACHED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CACHED.get_or_init(|| {
        #[cfg(target_os = "windows")]
        {
            unsafe {
                let mut token = windows::Win32::Foundation::HANDLE::default();
                let cur = windows::Win32::System::Threading::GetCurrentProcess();
                let ok = windows::Win32::System::Threading::OpenProcessToken(
                    cur,
                    windows::Win32::Security::TOKEN_QUERY,
                    &mut token,
                );
                if ok.is_err() {
                    return false;
                }
                // TokenElevation: check whether elevated.
                let mut elevation = windows::Win32::Security::TOKEN_ELEVATION::default();
                let mut ret = 0u32;
                let r = windows::Win32::Security::GetTokenInformation(
                    token,
                    windows::Win32::Security::TokenElevation,
                    Some(&mut elevation as *mut _ as *mut std::ffi::c_void),
                    std::mem::size_of::<windows::Win32::Security::TOKEN_ELEVATION>() as u32,
                    &mut ret,
                );
                let _ = windows::Win32::Foundation::CloseHandle(token);
                r.is_ok() && elevation.TokenIsElevated != 0
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    })
}

pub async fn maybe_auto_connect(s: &Arc<AppState>) {
    if !s.settings.get().auto_connect {
        return;
    }
    {
        let inner = s.inner.lock();
        if inner.auth.is_none() || inner.email.is_empty() {
            return;
        }
    }

    // Do not hold up native-window creation while an OAuth refresh or edge
    // handshake is in flight. The same connect path as the button is used,
    // so the saved country/city and measured latency are respected.
    let state = s.clone();
    tokio::spawn(async move {
        // PLT-W-04: never silently downgrade a configured TUN auto-connect
        // to proxy mode at logon. Surface the elevation need as an Error
        // (the UI's tun error actions offer Elevate) plus a tray notice.
        #[cfg(target_os = "windows")]
        if state.settings.get().tun_mode && !is_elevated() {
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                "auto-connect skipped: All-apps (TUN) mode is configured but this logon instance is not elevated; refusing a silent proxy-mode downgrade",
            );
            *state.tray_notice.lock() = (
                "Todnet needs administrator rights".to_string(),
                "All-apps mode cannot start at logon without elevation — use Elevate to restart as administrator.".to_string(),
            );
            state.engine.set_state(
                tod_core::ConnState::Error,
                Some("TUN mode requires administrator rights".to_string()),
            );
            return;
        }
        // Windows needs elevation for TUN; Android gets it from the
        // VpnService permission flow instead.
        let tun_mode =
            state.settings.get().tun_mode && (is_elevated() || cfg!(target_os = "android"));
        let _ = connect_impl(
            state,
            ConnectReq {
                tun_mode: Some(tun_mode),
                location: None,
                country_code: None,
                city_code: None,
            },
        )
        .await;
    });
}

/// Bind the control server on 127.0.0.1 and return (addr, handle).
///
/// The API token is never written to disk here (SEC-W-01): the native
/// hosts receive it in-process (Android over JNI, Windows via the
/// `AppState` the shell already holds) and present it as the boot header
/// on the initial navigation. The one exception is the explicitly
/// operator-invoked headless diagnostics mode (`serve_publishing_token_file`),
/// whose same-user operator script reads the file to drive `/api/quit`.
pub async fn serve(
    state: Arc<AppState>,
    port: u16,
) -> anyhow::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    serve_inner(state, port, false).await
}

/// Like [`serve`], but also publishes the per-process token to the
/// `api-token` file. Reserved for the Windows `--headless` diagnostics
/// service, which has no native WebView to carry the boot header and is
/// only ever started explicitly by the operator (or the smoke script).
#[cfg(not(target_os = "android"))]
pub async fn serve_publishing_token_file(
    state: Arc<AppState>,
    port: u16,
) -> anyhow::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    serve_inner(state, port, true).await
}

async fn serve_inner(
    state: Arc<AppState>,
    port: u16,
    publish_token_file: bool,
) -> anyhow::Result<(SocketAddr, tokio::task::JoinHandle<()>)> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let addr = listener.local_addr()?;
    *state.api_host.lock() = addr.to_string();
    #[cfg(not(target_os = "android"))]
    if publish_token_file {
        write_api_token_file(&current_api_token(&state));
    }
    #[cfg(target_os = "android")]
    let _ = publish_token_file;
    let app = router(state);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((addr, handle))
}

/// Published only by the explicit `--headless` diagnostics service (see
/// `serve_publishing_token_file`), so its operator script can drive the
/// local API. The GUI never publishes it: the token reaches the WebView
/// as the boot header, and a second GUI copy focuses the first through
/// its native window instead (SEC-W-01).
#[cfg(not(target_os = "android"))]
fn write_api_token_file(token: &str) {
    let path = tod_core::appdir::path(API_TOKEN_FILE);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = tod_core::atomic::write(&path, token.as_bytes()) {
        tod_core::log::warn_at(
            tod_core::log::Layer::Application,
            format!("could not publish the local service token: {e}"),
        );
    }
    // SEC-W-10: owner-only DACL on the published token file (Windows).
    tod_core::appdir::restrict_path(&path);
}

/// Remove the token file on a clean shutdown, mirroring the port file.
pub fn remove_api_token_file() {
    let _ = std::fs::remove_file(tod_core::appdir::path(API_TOKEN_FILE));
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    fn ensure_test_appdir() -> std::path::PathBuf {
        static TEST_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
        TEST_DIR
            .get_or_init(|| {
                let d = std::env::temp_dir()
                    .join(format!("tod-api-test-appdir-{}", std::process::id()));
                let _ = std::fs::create_dir_all(&d);
                tod_core::appdir::set_dir(&d);
                d
            })
            .clone()
    }

    fn test_state(hooks: HostHooks) -> Arc<AppState> {
        let test_dir = ensure_test_appdir();
        let settings_path = test_dir.join(format!(
            "tod-api-test-settings-{}-{}.json",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        Arc::new(AppState {
            engine: Engine::new(),
            settings: Arc::new(Store::with_path(settings_path)),
            inner: Mutex::new(ServerInner {
                accounts: AccountStore::default(),
                auth: None,
                email: String::new(),
                user: UserInfo::default(),
                pending: String::new(),
                pending_email: String::new(),
                login_generation: 0,
                captcha: None,
            }),
            hooks,
            latency: Arc::new(LatencyCache::default()),
            window_maximized: AtomicBool::new(false),
            tray_notice: Mutex::new((String::new(), String::new())),
            version: "test".to_string(),
            platform: "test".to_string(),
            rounded: AtomicBool::new(false),
            location_cache: Mutex::new(LocationSnapshot::default()),
            location_refresh: tokio::sync::Mutex::new(()),
            refresh_lock: tokio::sync::Mutex::new(()),
            probe_lock: tokio::sync::Mutex::new(()),
            settings_lock: tokio::sync::Mutex::new(()),
            accounts_lock: tokio::sync::Mutex::new(()),
            metric_location_refresh: std::sync::atomic::AtomicU64::new(0),
            metric_probe_batches: std::sync::atomic::AtomicU64::new(0),
            metric_hook_timeouts: std::sync::atomic::AtomicU64::new(0),
            metrics_last_read: Mutex::new(None),
            started_at: std::time::Instant::now(),
            quota_saved: Mutex::new(None),
            api_token: Mutex::new("test-token".to_string()),
            login_throttle: Mutex::new(LoginThrottle::default()),
            api_host: Mutex::new(String::new()),
        })
    }

    async fn post_window(app: Router, body: serde_json::Value) -> Response {
        app.oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/window")
                .header("content-type", "application/json")
                .header(API_TOKEN_HEADER, "test-token")
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn metrics_are_rate_limited_and_token_guarded() {
        let app = router(test_state(HostHooks::default()));
        let req = || {
            Request::builder()
                .uri("/api/metrics")
                .header(API_TOKEN_HEADER, "test-token")
                .body(Body::empty())
                .unwrap()
        };
        let first = app.clone().oneshot(req()).await.unwrap();
        assert_eq!(first.status(), StatusCode::OK);
        let second = app.clone().oneshot(req()).await.unwrap();
        assert_eq!(second.status(), StatusCode::TOO_MANY_REQUESTS);
        let anon = app
            .oneshot(
                Request::builder()
                    .uri("/api/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(anon.status(), StatusCode::UNAUTHORIZED);
    }

    #[test]
    fn login_throttle_escalates_and_resets() {
        // SEC-W-12: first two failures are free, then 2s doubling to 60s cap.
        let t0 = std::time::Instant::now();
        let mut th = LoginThrottle::default();
        th.record_failure(t0);
        th.record_failure(t0);
        assert_eq!(th.retry_after(t0), None);
        th.record_failure(t0);
        assert_eq!(th.retry_after(t0), Some(Duration::from_secs(2)));
        th.record_failure(t0 + Duration::from_secs(2));
        assert_eq!(
            th.retry_after(t0 + Duration::from_secs(2)),
            Some(Duration::from_secs(4))
        );
        for _ in 0..6 {
            th.record_failure(t0);
        }
        assert_eq!(th.retry_after(t0), Some(Duration::from_secs(60)));
        th.record_success();
        assert_eq!(th.retry_after(t0), None);
        assert_eq!(th.failures, 0);
    }

    #[tokio::test]
    async fn oversize_body_rejected_and_blocked_login_backs_off() {
        // SEC-W-12: >256 KiB JSON never reaches the handler (413); a
        // throttled client gets 429 locally without touching FxA.
        let state = test_state(HostHooks::default());
        let app = router(state.clone());
        let big = format!(
            "{{\"email\":\"a@b.c\",\"password\":\"{}\"}}",
            "x".repeat(300 * 1024)
        );
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/login")
                    .header("content-type", "application/json")
                    .header(API_TOKEN_HEADER, "test-token")
                    .body(Body::from(big))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);

        {
            let mut th = state.login_throttle.lock();
            th.failures = 5;
            th.blocked_until = Some(std::time::Instant::now() + Duration::from_secs(30));
        }
        let blocked = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/login")
                    .header("content-type", "application/json")
                    .header(API_TOKEN_HEADER, "test-token")
                    .body(Body::from(r#"{"email":"a@b.c","password":"pw"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(blocked.status(), StatusCode::TOO_MANY_REQUESTS);
    }

    #[test]
    fn boot_cookie_parsing_and_header_shape() {
        // SEC-A-06: the cookie is httpOnly + SameSite=Strict, and parsing
        // finds todnet_boot among other cookies without matching lookalikes.
        let value = boot_cookie_header("abc123").to_str().unwrap().to_string();
        assert!(value.starts_with("todnet_boot=abc123;"));
        assert!(value.contains("HttpOnly"));
        assert!(value.contains("SameSite=Strict"));
        let mut headers = HeaderMap::new();
        headers.insert(
            "cookie",
            axum::http::HeaderValue::from_static("other=1; todnet_boot=abc123; x=y"),
        );
        assert_eq!(boot_cookie_value(&headers), "abc123");
        headers.insert(
            "cookie",
            axum::http::HeaderValue::from_static("todnet_bootx=zzz"),
        );
        assert_eq!(boot_cookie_value(&headers), "");
        headers.insert(
            "cookie",
            axum::http::HeaderValue::from_static("todnet_boot="),
        );
        assert_eq!(boot_cookie_value(&headers), "");
    }

    #[tokio::test]
    async fn api_accepts_boot_cookie_and_rotation_invalidates_old_token() {
        // SEC-A-06: /api/* accepts the httpOnly cookie; after rotation the
        // old token (header or cookie) is dead and the new cookie works.
        let state = test_state(HostHooks::default());
        let app = router(state.clone());
        let with_cookie = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/state")
                    .header("cookie", "todnet_boot=test-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(with_cookie.status(), StatusCode::OK);

        let new_token = rotate_api_token(&state);
        assert_ne!(new_token, "test-token");
        let stale = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/state")
                    .header(API_TOKEN_HEADER, "test-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(stale.status(), StatusCode::UNAUTHORIZED);
        let fresh = app
            .oneshot(
                Request::builder()
                    .uri("/api/state")
                    .header("cookie", format!("todnet_boot={new_token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(fresh.status(), StatusCode::OK);
        remove_api_token_file();
    }

    #[test]
    fn settings_patch_rejects_h3_transport() {
        // CQ-W-12: h3 must fail validation (400 invalid-settings upstream),
        // not save cleanly and fail minutes later at connect.
        let current = Settings::default();
        let patch = |v: &str| {
            let mut m = serde_json::Map::new();
            m.insert("transport".into(), serde_json::json!(v));
            validate_settings_patch(&m, &current)
        };
        let err = patch("h3").unwrap_err();
        assert!(err.contains("HTTP/2 only"), "{err}");
        assert!(patch("auto").is_ok());
        assert!(patch("h2").is_ok());
        assert!(patch("h4").is_err());
    }

    #[test]
    fn settings_patch_disables_fallback_when_kill_switch_is_on() {
        let mut settings = Settings::default();
        let mut patch = serde_json::Map::new();
        patch.insert("killSwitch".to_string(), serde_json::json!(true));
        patch.insert("directFallback".to_string(), serde_json::json!(true));
        apply_patch(&mut settings, &patch);
        assert!(settings.kill_switch);
        assert!(!settings.direct_fallback);
    }

    #[test]
    fn settings_patch_does_not_truncate_out_of_range_ports() {
        let mut settings = Settings::default();
        let mut patch = serde_json::Map::new();
        patch.insert("socksPort".to_string(), serde_json::json!(65537));
        patch.insert("httpPort".to_string(), serde_json::json!(-1));
        apply_patch(&mut settings, &patch);
        assert_eq!(settings.socks_port, 1080);
        assert_eq!(settings.http_port, 8080);
    }

    #[tokio::test]
    async fn state_poll_does_not_wait_for_slow_account_save() {
        // CQ-W-04: while a slow accounts.json/DPAPI save is blocked, the
        // 1 Hz `/api/state` poll must still acquire the state lock and answer.
        let state = test_state(HostHooks::default());
        let email = "slow-save@example.invalid";
        {
            let mut inner = state.inner.lock();
            inner.accounts.accounts.push(stored_account(email, 5, 100));
            inner.accounts.active = email.to_string();
        }
        let gate = std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let (started_tx, started_rx) = tokio::sync::oneshot::channel::<()>();
        let started_tx = std::sync::Mutex::new(Some(started_tx));
        let gate_for_hook = gate.clone();
        let _hook_guard = ACCOUNTS_SAVE_HOOK_LOCK.lock().await;
        *ACCOUNTS_SAVE_HOOK.lock() = Some(std::sync::Arc::new(move || {
            if let Some(tx) = started_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let (lock, cv) = &*gate_for_hook;
            let mut released = lock.lock().unwrap();
            while !*released {
                released = cv.wait(released).unwrap();
            }
            Ok(())
        }));

        let handler_state = state.clone();
        let handler = tokio::spawn(async move {
            handle_switch_account(
                State(handler_state),
                Json(EmailReq {
                    email: "slow-save@example.invalid".to_string(),
                }),
            )
            .await
        });

        let started = tokio::time::timeout(std::time::Duration::from_secs(5), started_rx)
            .await
            .is_ok();
        let state_resp = if started {
            let app = router(state.clone());
            Some(
                tokio::time::timeout(
                    std::time::Duration::from_secs(2),
                    app.oneshot(
                        Request::builder()
                            .uri("/api/state")
                            .header(API_TOKEN_HEADER, "test-token")
                            .body(Body::empty())
                            .unwrap(),
                    ),
                )
                .await,
            )
        } else {
            None
        };

        // Release the blocked save before asserting so cleanup always runs.
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        *ACCOUNTS_SAVE_HOOK.lock() = None;
        let switched = handler.await.unwrap();

        assert!(started, "account save never started");
        assert_eq!(switched.status(), StatusCode::OK);
        let state_resp = state_resp
            .expect("started")
            .expect("state poll timed out while account save was blocked");
        assert_eq!(state_resp.unwrap().status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn account_save_failure_maps_to_a_stable_save_failed_code() {
        // CQ-W-01: token-bearing save failures surface as a distinct,
        // mappable 500 instead of a silent sign-in that cannot persist.
        let app = router(test_state(HostHooks::default()));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/accounts/switch")
                    .header(API_TOKEN_HEADER, "test-token")
                    .header("content-type", "application/json")
                    .method("POST")
                    .body(Body::from(r#"{"email":"nobody@example.com"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);

        let response = account_save_err("your sign-in", &anyhow::anyhow!("disk full"));
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["code"], "save-failed");
        assert!(value["error"]
            .as_str()
            .unwrap()
            .contains("could not save your sign-in"));
    }

    #[tokio::test]
    async fn api_requires_the_local_token() {
        let app = router(test_state(HostHooks::default()));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/state")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        let app = router(test_state(HostHooks::default()));
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/state")
                    .header(API_TOKEN_HEADER, "wrong-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn state_omits_locations_when_revision_matches() {
        // RES-W-02: the 1 Hz poll must not re-ship the whole location list
        // when the client's revision is still current.
        let state = test_state(HostHooks::default());
        {
            let mut cache = state.location_cache.lock();
            cache.revision = 7;
            cache.locations = vec![Location {
                country_name: "Germany".to_string(),
                country_code: "DE".to_string(),
                city_name: "Frankfurt".to_string(),
                city_code: "fra".to_string(),
                host: "edge.example.invalid:2499".to_string(),
                latency_ms: Some(42),
            }];
        }
        let app = router(state);
        let get = |uri: &'static str| {
            let app = app.clone();
            async move {
                let response = app
                    .oneshot(
                        Request::builder()
                            .uri(uri)
                            .header(API_TOKEN_HEADER, "test-token")
                            .body(Body::empty())
                            .unwrap(),
                    )
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::OK);
                let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                serde_json::from_slice::<serde_json::Value>(&body).unwrap()
            }
        };
        // No revision presented: full list, not omitted.
        let full = get("/api/state").await;
        assert_eq!(full["locations"].as_array().unwrap().len(), 1);
        assert_ne!(full["locationsOmitted"], true);
        // Stale revision: full list again.
        let stale = get("/api/state?rev=3").await;
        assert_eq!(stale["locations"].as_array().unwrap().len(), 1);
        assert_ne!(stale["locationsOmitted"], true);
        // Current revision: omitted, empty, revision echoed.
        let omitted = get("/api/state?rev=7").await;
        assert_eq!(omitted["locationsOmitted"], true);
        assert_eq!(omitted["locations"].as_array().unwrap().len(), 0);
        assert_eq!(omitted["locationsRevision"], 7);
    }

    #[tokio::test]
    async fn settings_change_while_connected_reports_require_reconnect() {
        // REL-W-12: kill-switch/TUN/port changes made while connected must
        // say so; the same change while disconnected must not.
        let state = test_state(HostHooks::default());
        state.engine.set_state(tod_core::ConnState::Connected, None);
        let app = router(state.clone());
        let post_settings = |app: Router, body: &'static str| async move {
            let response = app
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/settings")
                        .header(API_TOKEN_HEADER, "test-token")
                        .header("content-type", "application/json")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()
        };
        let while_connected = post_settings(app.clone(), r#"{"killSwitch":true}"#).await;
        assert_eq!(while_connected["requireReconnect"], true);
        assert_eq!(while_connected["killSwitch"], true);

        state
            .engine
            .set_state(tod_core::ConnState::Disconnected, None);
        let while_disconnected = post_settings(app, r#"{"killSwitch":false}"#).await;
        assert_ne!(while_disconnected["requireReconnect"], true);
    }

    #[tokio::test]
    async fn api_rejects_a_different_origin_and_a_rebound_host() {
        let state = test_state(HostHooks::default());
        *state.api_host.lock() = "127.0.0.1:4321".to_string();
        let app = router(state);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/state")
                    .header(API_TOKEN_HEADER, "test-token")
                    .header("host", "127.0.0.1:4321")
                    .header("origin", "https://attacker.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/state")
                    .header(API_TOKEN_HEADER, "test-token")
                    .header("host", "localhost.example:4321")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn served_page_requires_the_boot_header_on_every_platform() {
        // SEC-W-01: the token-bearing page must never be served to an
        // unauthenticated loopback client — on any platform, via `/`, an
        // unknown path fallback, or the `/api` miss (which the `/api/`
        // middleware prefix does not cover). Only the native host, which
        // sends `X-Todnet-Boot`, may receive it.
        let app = router(test_state(HostHooks::default()));
        for uri in ["/", "/anything", "/api"] {
            let response = app
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "uri={uri}");
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            assert!(
                !String::from_utf8_lossy(&body).contains("test-token"),
                "uri={uri}"
            );
        }

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header("x-todnet-boot", "test-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        // SEC-A-06: the HTML is token-less; the credential arrives only as
        // the httpOnly boot cookie on this response.
        let set_cookie = response
            .headers()
            .get("set-cookie")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        assert!(
            set_cookie.starts_with("todnet_boot=test-token;"),
            "{set_cookie}"
        );
        assert!(set_cookie.contains("HttpOnly"));
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let html = String::from_utf8(body.to_vec()).unwrap();
        assert!(!html.contains("test-token"), "token must not be in the DOM");
        assert!(!html.contains("todnet-api-token"));

        // SEC-A-06: assets are credential-gated too (no free fingerprint).
        let anon = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/js/api.js")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(anon.status(), StatusCode::FORBIDDEN);
        let authed = app
            .oneshot(
                Request::builder()
                    .uri("/js/api.js")
                    .header("cookie", "todnet_boot=test-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(authed.status(), StatusCode::OK);
        let body = axum::body::to_bytes(authed.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(!String::from_utf8_lossy(&body).contains("test-token"));
    }

    #[tokio::test]
    async fn static_route_refuses_a_foreign_host() {
        // The page dispenses the API token, so a rebound origin's Host must
        // not receive it (the /api/* middleware already enforced this).
        let state = test_state(HostHooks::default());
        *state.api_host.lock() = "127.0.0.1:4242".to_string();
        let app = router(state);
        let rebound = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header("host", "attacker.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rebound.status(), StatusCode::FORBIDDEN);
        let own = app
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header("host", "127.0.0.1:4242")
                    .header("x-todnet-boot", "test-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(own.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn window_resize_uses_flat_edge() {
        let hooks = HostHooks::default();
        let seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
        let captured = seen.clone();
        *hooks.on_window.lock() = Some(Box::new(move |request| {
            captured.lock().push(request);
            Ok(WindowReply {
                ok: true,
                maximized: false,
            })
        }));
        let app = router(test_state(hooks));

        for wire in [
            "left",
            "right",
            "top",
            "top-left",
            "top-right",
            "bottom",
            "bottom-left",
            "bottom-right",
        ] {
            let response = post_window(
                app.clone(),
                serde_json::json!({"action": "resize", "edge": wire}),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK, "edge {wire}");
        }

        let seen = seen.lock();
        let edges: Vec<Option<ResizeEdge>> = seen.iter().map(|request| request.edge).collect();
        assert_eq!(
            edges,
            vec![
                Some(ResizeEdge::Left),
                Some(ResizeEdge::Right),
                Some(ResizeEdge::Top),
                Some(ResizeEdge::TopLeft),
                Some(ResizeEdge::TopRight),
                Some(ResizeEdge::Bottom),
                Some(ResizeEdge::BottomLeft),
                Some(ResizeEdge::BottomRight),
            ]
        );
    }

    #[tokio::test]
    async fn window_rejects_invalid_action() {
        let app = router(test_state(HostHooks::default()));
        let response = post_window(app, serde_json::json!({"action": "bogus"})).await;
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    #[tokio::test]
    async fn window_resize_requires_edge() {
        let app = router(test_state(HostHooks::default()));
        let response = post_window(app, serde_json::json!({"action": "resize"})).await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["error"], "a resize action needs an edge");
    }

    #[tokio::test]
    async fn window_rejects_unknown_and_nested_extras() {
        let app = router(test_state(HostHooks::default()));
        for payload in [
            serde_json::json!({"action": "resize", "edge": "left", "extra": true}),
            serde_json::json!({"action": "resize", "edge": {"value": "left"}}),
            serde_json::json!({"action": "resize", "edge": "left", "params": {"edge": "left"}}),
        ] {
            let response = post_window(app.clone(), payload).await;
            assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        }
    }

    #[tokio::test]
    async fn window_rejects_edge_for_non_resize_action() {
        let app = router(test_state(HostHooks::default()));
        let response = post_window(
            app,
            serde_json::json!({"action": "minimize", "edge": "left"}),
        )
        .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn locations_response_is_a_raw_array() {
        let state = test_state(HostHooks::default());
        *state.location_cache.lock() = LocationSnapshot {
            locations: vec![Location {
                country_name: "Testland".to_string(),
                country_code: "TS".to_string(),
                city_name: "Test City".to_string(),
                city_code: "test-city".to_string(),
                host: "127.0.0.1:1".to_string(),
                latency_ms: None,
            }],
            refreshed_at: Some(Utc::now()),
            etag: None,
            revision: 1,
        };
        let app = router(state);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/locations")
                    .header(API_TOKEN_HEADER, "test-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers().get("x-locations-revision").unwrap(), "1");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(body.is_array(), "locations must be a raw array: {body}");
        assert_eq!(body[0]["countryCode"], "TS");
    }

    #[test]
    fn snapshot_latency_comes_only_from_the_live_ttl_cache() {
        let cache = LatencyCache::new(Duration::from_secs(300));
        cache.set("fresh.example.invalid:2499", 37);
        let mut snapshot = LocationSnapshot {
            locations: vec![
                location("TS", "one", "fresh.example.invalid:2499", Some(999)),
                location("TS", "two", "stale.example.invalid:2499", Some(500)),
            ],
            refreshed_at: None,
            etag: None,
            revision: 4,
        };
        assert!(apply_snapshot_latency(&mut snapshot, &cache));
        assert_eq!(snapshot.locations[0].latency_ms, Some(37));
        assert_eq!(snapshot.locations[1].latency_ms, None);
        assert_eq!(snapshot.revision, 5);
        // Nothing changed on a second pass; the revision must stay put.
        assert!(!apply_snapshot_latency(&mut snapshot, &cache));
        assert_eq!(snapshot.revision, 5);

        // An expired measurement is cleared, not shown for the session.
        let short = LatencyCache::new(Duration::from_millis(1));
        short.set("fresh.example.invalid:2499", 37);
        std::thread::sleep(Duration::from_millis(10));
        assert!(apply_snapshot_latency(&mut snapshot, &short));
        assert_eq!(snapshot.locations[0].latency_ms, None);
        assert_eq!(snapshot.revision, 6);
    }

    #[test]
    fn persisted_locations_never_carry_latency() {
        let path = std::env::temp_dir().join(format!(
            "tod-api-test-locations-{}-{}.json",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        let snapshot = LocationSnapshot {
            locations: vec![location("TS", "one", "edge.example.invalid:2499", Some(42))],
            refreshed_at: Some(Utc::now()),
            etag: None,
            revision: 3,
        };
        save_location_snapshot_to(&path, &snapshot);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("latencyMs"),
            "saved file leaked latency: {text}"
        );
        let saved: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert!(saved["locations"][0].get("latencyMs").is_none());

        // Files written by older builds may still carry latencyMs; loading
        // must discard it rather than trust a value with no timestamp.
        let legacy = serde_json::json!({
            "revision": 3,
            "refreshedAt": Utc::now().to_rfc3339(),
            "locations": [{
                "countryName": "TS",
                "countryCode": "TS",
                "cityName": "one",
                "cityCode": "one",
                "host": "edge.example.invalid:2499",
                "latencyMs": 1234
            }]
        });
        std::fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let loaded = load_location_snapshot_from(&path);
        assert_eq!(loaded.locations.len(), 1);
        assert_eq!(loaded.locations[0].latency_ms, None);
        let _ = std::fs::remove_file(&path);
    }

    fn location(
        country_code: &str,
        city_code: &str,
        host: &str,
        latency_ms: Option<i64>,
    ) -> Location {
        Location {
            country_name: country_code.to_string(),
            country_code: country_code.to_string(),
            city_name: city_code.to_string(),
            city_code: city_code.to_string(),
            host: host.to_string(),
            latency_ms,
        }
    }

    #[test]
    fn stale_saved_city_falls_back_to_the_fastest_edge_in_the_same_country() {
        let settings = Settings {
            country_code: "CA".to_string(),
            city_code: "removed-city".to_string(),
            ..Settings::default()
        };
        let cached = vec![
            location("CA", "old-city", "ca-old.test:2499", Some(40)),
            location("CA", "new-city", "ca-new.test:2499", Some(7)),
            location("US", "us-city", "us.test:2499", Some(1)),
        ];
        let request = ConnectReq {
            tun_mode: None,
            location: None,
            country_code: None,
            city_code: None,
        };
        let selected = resolve_location(&request, &cached, &settings)
            .unwrap()
            .unwrap();
        assert_eq!(selected.country_code, "CA");
        assert_eq!(selected.host, "ca-new.test:2499");
    }

    #[test]
    fn explicit_edge_host_must_match_the_authoritative_snapshot() {
        let settings = Settings::default();
        let cached = vec![location("CA", "CA", "ca.test:2499", Some(3))];
        let trusted = ConnectReq {
            tun_mode: None,
            location: Some(serde_json::json!({"host": "ca.test:2499"})),
            country_code: None,
            city_code: None,
        };
        let selected = resolve_location(&trusted, &cached, &settings)
            .unwrap()
            .unwrap();
        assert_eq!(selected.host, "ca.test:2499");

        let untrusted = ConnectReq {
            tun_mode: None,
            location: Some(serde_json::json!({"host": "attacker.test:2499"})),
            country_code: None,
            city_code: None,
        };
        assert!(resolve_location(&untrusted, &cached, &settings).is_err());
    }

    #[tokio::test]
    async fn tun_permission_error_has_a_stable_code() {
        let response = connect_error_response(
            StatusCode::CONFLICT,
            "TUN mode requires administrator rights".to_string(),
        );
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["code"], "tun-needs-admin");
    }

    #[tokio::test]
    async fn connect_errors_carry_stable_codes() {
        // UX-W-02/CQ-W-05: every connect failure class gets a stable code
        // the UI can localise, instead of bare English strings.
        for (msg, expected_code) in [
            ("quota exceeded (HTTP 429)", "quota"),
            ("TLS handshake timed out", "timeout"),
            ("already connecting", "already-running"),
            ("not signed in", "not-signed-in"),
            ("no locations available", "server-list"),
            (
                "the proxy pass expired before the edge could be reached",
                "tunnel",
            ),
        ] {
            let response = connect_error_response(StatusCode::CONFLICT, msg.to_string());
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(value["code"], expected_code, "msg={msg}");
        }
    }

    fn stored_account(email: &str, quota_left: i64, quota_max: i64) -> Account {
        Account {
            email: email.to_string(),
            uid: 0,
            subscribed: false,
            max_bytes: 0,
            quota_left,
            quota_max,
            quota_at: Some("2026-11-08T00:00:00Z".to_string()),
            added_at: "2026-11-08T00:00:00Z".to_string(),
            last_used: None,
            tokens: tod_core::accounts::SavedTokens::default(),
        }
    }

    #[test]
    fn connected_tunnel_overlays_the_live_allowance_on_the_active_account() {
        let store = AccountStore {
            active: "me@example.test".to_string(),
            accounts: vec![
                stored_account("me@example.test", 10, 20),
                stored_account("other@example.test", 30, 40),
            ],
            ..Default::default()
        };
        let mut status = Status {
            state: tod_core::ConnState::Connected,
            quota_left: Some(50_000_000),
            quota_max: Some(100_000_000),
            ..Status::default()
        };

        // The pass carries the true allowance; a saved snapshot that has not
        // been refreshed yet must not reach the sidebar card.
        let views = account_views(&store, &status);
        assert_eq!(views[0].quota_left, 50_000_000);
        assert_eq!(views[0].quota_max, 100_000_000);
        // The snapshot's timestamp is kept until the next save rewrites it.
        assert_eq!(views[0].quota_at.as_deref(), Some("2026-11-08T00:00:00Z"));
        assert!(!views[0].exhausted);
        // Only the active account rides this tunnel.
        assert_eq!(views[1].quota_left, 30);
        assert_eq!(views[1].quota_max, 40);

        // Disconnected: the saved snapshot is all that is known.
        status.state = tod_core::ConnState::Disconnected;
        let views = account_views(&store, &status);
        assert_eq!(views[0].quota_left, 10);
        assert_eq!(views[0].quota_max, 20);

        // The active address matches case-insensitively, as Go's does.
        let mixed_case = AccountStore {
            active: "ME@Example.test".to_string(),
            accounts: vec![stored_account("me@example.test", 10, 20)],
            ..Default::default()
        };
        status.state = tod_core::ConnState::Connected;
        assert_eq!(
            account_views(&mixed_case, &status)[0].quota_left,
            50_000_000
        );

        // A used-up live allowance has to read as exhausted even when the
        // stored copy still has data.
        status.state = tod_core::ConnState::Connected;
        status.quota_left = Some(0);
        assert!(account_views(&store, &status)[0].exhausted);
    }

    /// FxA rotates refresh tokens on use; two concurrent refreshes with the
    /// same token would invalidate each other.
    #[tokio::test]
    async fn concurrent_refreshes_share_one_rotation() {
        let state = test_state(HostHooks::default());
        let dir = ensure_test_appdir().join(format!(
            "concurrent-refresh-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let accounts_file = dir.join("accounts.json");
        let saved_to_temp = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let saved_flag = saved_to_temp.clone();
        let state_for_hook = state.clone();
        let accounts_file_for_hook = accounts_file.clone();
        // Wait if another test holds ACCOUNTS_SAVE_HOOK temporarily.
        let _hook_guard = ACCOUNTS_SAVE_HOOK_LOCK.lock().await;
        *ACCOUNTS_SAVE_HOOK.lock() = Some(std::sync::Arc::new(move || {
            let snapshot = state_for_hook.inner.lock().accounts.clone();
            snapshot.save_at(&accounts_file_for_hook)?;
            saved_flag.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        }));
        struct ClearHook;
        impl Drop for ClearHook {
            fn drop(&mut self) {
                *ACCOUNTS_SAVE_HOOK.lock() = None;
            }
        }
        let _clear_hook = ClearHook;
        {
            let mut inner = state.inner.lock();
            inner.email = "user@example.com".to_string();
            let mut account = stored_account("user@example.com", 0, 0);
            account.tokens = tod_core::accounts::SavedTokens::new(
                "old-access".to_string(),
                "old-refresh".to_string(),
                "scope".to_string(),
                60,
            );
            inner.accounts.accounts.push(account);
        }

        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for _ in 0..2 {
            let state = state.clone();
            let calls = calls.clone();
            tasks.push(tokio::spawn(async move {
                ensure_valid_auth_with(&state, "user@example.com", move |_token: String| {
                    let calls = calls.clone();
                    async move {
                        calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                        Ok::<_, tod_auth::fxa::FxaError>(tod_auth::fxa::TokenResponse {
                            access_token: "new-access".to_string(),
                            refresh_token: "rotated-refresh".to_string(),
                            expires_in: 3600,
                            scope: "scope".to_string(),
                            token_type: "Bearer".to_string(),
                        })
                    }
                })
                .await
            }));
        }
        for task in tasks {
            assert!(task.await.unwrap().is_some());
        }
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(saved_to_temp.load(std::sync::atomic::Ordering::SeqCst));
        assert!(accounts_file.is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn logout_clears_active_account_and_pending_state() {
        let state = test_state(HostHooks::default());
        let dir = std::env::temp_dir().join(format!(
            "tod-logout-test-{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let accounts_file = dir.join("accounts.json");

        {
            let mut inner = state.inner.lock();
            let a = stored_account("first@example.invalid", 10, 100);
            let b = stored_account("second@example.invalid", 20, 100);
            inner.accounts.accounts = vec![a.clone(), b];
            inner.accounts.active = a.email.clone();
            inner.auth = Some(auth_from_account(&a));
            inner.email = a.email.clone();
            inner.user = user_from_account(&a);
            inner.pending = "pending-tok".to_string();
            inner.pending_email = "third@example.invalid".to_string();

            // Sign-out ends the live session and is remembered, but it is
            // NOT account removal: both saved accounts (and their secrets)
            // stay, and no other account is silently signed in.
            logout_inner(&mut inner);
            assert!(inner.email.is_empty());
            assert!(inner.auth.is_none());
            assert!(!inner.user.signed_in);
            assert_eq!(inner.accounts.accounts.len(), 2);
            assert!(inner.accounts.active.is_empty());
            assert!(inner.accounts.signed_out);
            assert!(inner.pending.is_empty());
            assert!(inner.pending_email.is_empty());
            assert!(inner.captcha.is_none());
            inner.accounts.save_at(&accounts_file).unwrap();
        }

        // The sign-out survives a reload: normalize must not re-activate
        // the first saved account.
        let reloaded = AccountStore::load_from(&accounts_file).unwrap();
        assert_eq!(reloaded.accounts.len(), 2);
        assert!(reloaded.active.is_empty());
        assert!(reloaded.signed_out);
        assert!(reloaded.active_account().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "windows")]
    #[tokio::test]
    async fn unelevated_tun_auto_connect_refuses_instead_of_downgrading() {
        // PLT-W-04: a logon (unelevated) TUN auto-connect must surface the
        // elevation need, never silently connect in proxy mode. Runners
        // that are elevated skip (the branch is unreachable there).
        if is_elevated() {
            return;
        }
        let state = test_state(HostHooks::default());
        {
            let mut inner = state.inner.lock();
            let account = stored_account("user@example.com", 10, 100);
            inner.email = account.email.clone();
            inner.auth = Some(auth_from_account(&account));
        }
        {
            let mut settings = state.settings.get();
            settings.tun_mode = true;
            settings.auto_connect = true;
            state.settings.save(settings).unwrap();
        }
        maybe_auto_connect(&state).await;
        let mut last = tod_core::ConnState::Disconnected;
        for _ in 0..100 {
            last = state.engine.status().state;
            if last == tod_core::ConnState::Error {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(last, tod_core::ConnState::Error);
        let status = state.engine.status();
        assert!(status
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("administrator"));
        assert!(!state.tray_notice.lock().0.is_empty());
    }

    #[tokio::test]
    async fn resolve_pending_email_prefers_pending_over_active() {
        let resolved = resolve_pending_email("new@example.com".to_string(), "unused-token").await;
        assert_eq!(resolved, "new@example.com");
    }

    #[tokio::test]
    async fn diagnostics_includes_upstream_metadata_without_secrets() {
        tod_auth::guardian::set_diagnostics_limited_bandwidth(true);
        tod_auth::guardian::set_diagnostics_served_by(Some("cache-osl6550-OSL".to_string()));
        tod_net::engine::set_exit_trace_diagnostics(
            Some("ARN".to_string()),
            Some("TLSv1.3".to_string()),
        );
        let state = test_state(HostHooks::default());
        let app = router(state);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/api/diagnostics")
                    .header(API_TOKEN_HEADER, "test-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("limitedBandwidth: true"), "got: {text}");
        assert!(text.contains("xServedBy: cache-osl6550-OSL"), "got: {text}");
        assert!(text.contains("exitColo: ARN"), "got: {text}");
        assert!(text.contains("exitTls: TLSv1.3"), "got: {text}");
    }

    #[test]
    fn process_metadata_classifies_system_and_never_groups_shared_dirs() {
        assert_eq!(friendly_exe_name("anydesk.exe"), "Anydesk");
        assert_eq!(friendly_exe_name("ms-teams.exe"), "Ms Teams");
        assert!(is_system_process_path(r"C:\Windows\System32\svchost.exe"));
        assert!(is_system_process_path(r"C:\Windows\explorer.exe"));
        assert!(!is_system_process_path(
            r"C:\Program Files\AnyDesk\AnyDesk.exe"
        ));

        // Never group shared/system roots
        assert!(safe_group_dir(r"C:\Windows\System32\svchost.exe").is_none());
        assert!(safe_group_dir(r"C:\Program Files\foo.exe").is_none());
        assert!(safe_group_dir(r"C:\Users\Alice\AppData\Local\foo.exe").is_none());
        assert!(safe_group_dir(r"C:\foo.exe").is_none());

        // Safe app-specific install folder IS groupable
        assert_eq!(
            safe_group_dir(r"C:\Program Files\AnyDesk\AnyDesk.exe").as_deref(),
            Some(r"C:\Program Files\AnyDesk")
        );

        // Session 0 = non-interactive Windows background service (e.g. Armsvc)
        assert!(is_background_service_session(Some(0)));
        assert!(!is_background_service_session(Some(1)));
        assert!(!is_background_service_session(None));

        assert!(is_installed_app_path(
            r"C:\Program Files\Mozilla Firefox\firefox.exe"
        ));
        assert!(is_installed_app_path(
            r"C:\Users\me\AppData\Local\Programs\App\app.exe"
        ));
        assert!(!is_installed_app_path(
            r"C:\Program Files (x86)\Common Files\Adobe\ARM\1.0\armsvc.exe"
        ));

        assert!(!classify_is_system(r"C:\Temp\mytool.exe", false, true)); // visible window
        assert!(!classify_is_system(
            r"C:\Program Files\App\app.exe",
            false,
            false
        )); // installed app
        assert!(classify_is_system(r"C:\Temp\helper.exe", false, false)); // background helper
        assert!(classify_is_system(
            r"C:\Program Files\App\svc.exe",
            true,
            false
        )); // session 0 service
        assert!(classify_is_system(
            r"C:\Windows\System32\svchost.exe",
            false,
            false
        )); // system path
    }

    #[test]
    fn png_and_base64_encoders_produce_valid_header() {
        let rgba = [255u8, 0, 0, 255, 0, 255, 0, 255];
        let png = encode_rgba_png(2, 1, &rgba);
        assert_eq!(&png[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(&png[12..16], b"IHDR");
        let b64 = encode_base64(b"Todnet");
        assert_eq!(b64, "VG9kbmV0");
    }
}
