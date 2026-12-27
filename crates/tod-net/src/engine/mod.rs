//! Tunnel engine: connect/disconnect/cancel state machine, proxy-pass
//! renewal, exit-IP verification, location picking.
//!
//! Mirrors Go `internal/engine/engine.go` + `controller.go` semantics:
//! connect resolves location -> fetches proxy pass (Guardian) -> dials
//! MASQUE session -> binds SOCKS5/HTTP listeners -> optional TUN ->
//! optional system proxy -> optional exit verification. Disconnect order
//! is upstream first so in-flight CONNECTs fail immediately.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;

use tod_auth::{guardian, serverlist};
use tod_core::{Auth, ConnState, Location, RouteEvent, Status};

use crate::bypass::SharedBypass;
use crate::httpproxy::HttpProxyServer;
use crate::masque::{dial_h2, MasqueError, MasqueSession};
use crate::process_bypass::{ProcessResolver, SharedProcessBypass};
use crate::socks5::SocksServer;
use crate::stats::Stats;

/// CQ-W-16: rebuild-budget/renewal helpers extracted to a submodule.
pub(crate) mod rebuild;
pub(crate) use rebuild::{
    cap_phase_timeout, jittered_rebuild_delay, next_renewal_at, rebuild_remaining, REBUILD_BUDGET,
    REBUILD_FIRST_DELAY, REBUILD_MAX_DELAY, REBUILD_MIN_ATTEMPT_REMAINING, REBUILD_SLEEP_SLICE,
};

pub trait TunnelStream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> TunnelStream for T {}
pub type AnyStream = Box<dyn TunnelStream>;

/// Invoked with the authority when repeated egress timeouts trigger an
/// edge rotation (see `Dialer::note_egress_timeout`).
type TimeoutHook = Arc<dyn Fn(String) + Send + Sync>;

/// Optional callback supplied by `tod-api` to refresh the active FxA OAuth
/// token during long-lived sessions, pass renewals, rebuilds, and
/// intended-config auto-retries.
pub type AuthRefreshHook = Arc<
    dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Auth>> + Send>>
        + Send
        + Sync,
>;

/// Dials destinations through the live MASQUE session, honouring bypass
/// and direct-fallback. Owned by the proxy listeners.
pub struct Dialer {
    session: Arc<Mutex<Option<Arc<MasqueSession>>>>,
    bypass: Arc<SharedBypass>,
    process_bypass: Arc<SharedProcessBypass>,
    resolver: Arc<ProcessResolver>,
    direct_fallback: AtomicBool,
    /// Set while a kill-switch block is active: no non-bypass flow may go
    /// direct, even if stale listeners or a late task still carry the old
    /// fallback policy.
    blocked: AtomicBool,
    /// Bounded diagnostic trail of recent route decisions.
    events: Mutex<std::collections::VecDeque<RouteEvent>>,
    /// Bumped every time a new upstream session is published, so the DNS
    /// relay can tell a session replacement from endpoint failures and
    /// clear its benches instead of punishing healthy endpoints for the
    /// replacement window.
    session_gen: AtomicU64,
    /// Per-authority egress-timeout counts (windowed), for edge rotation.
    egress_timeouts: Mutex<std::collections::HashMap<String, (std::time::Instant, u32)>>,
    /// REL-W-11: aggregate count across authorities — in TUN mode the
    /// per-authority key is a bare IP:port, so one broken PoP egress
    /// fragments across destinations and never reaches the threshold.
    egress_timeouts_total: Mutex<(std::time::Instant, u32)>,
    /// Invoked (outside the counter lock) when one authority keeps timing
    /// out at the edge; the engine rotates the session to another edge.
    timeout_hook: Mutex<Option<TimeoutHook>>,
    /// REL-W-06: per-authority Destination-IP/Port-Prohibited counts
    /// (windowed like egress timeouts) + the short negative cache.
    prohibited: Mutex<std::collections::HashMap<String, (std::time::Instant, u32)>>,
    prohibited_until: Mutex<std::collections::HashMap<String, std::time::Instant>>,
    /// (authority, reason) surfacing hook for prohibited refusals.
    #[allow(clippy::type_complexity)]
    prohibited_hook: Mutex<Option<Arc<dyn Fn(String, String) + Send + Sync>>>,
    /// SEC-W-05: invoked with the authority whenever direct fallback
    /// actually egresses physically.
    #[allow(clippy::type_complexity)]
    fallback_hook: Mutex<Option<Arc<dyn Fn(String) + Send + Sync>>>,
}

/// REL-W-06: how long a prohibited destination fails fast from the
/// negative cache instead of paying a CONNECT round trip per retry.
const PROHIBITED_CACHE_TTL: Duration = Duration::from_secs(60);

/// How many Fastly `connection_timeout` failures to one authority within
/// the window trigger an edge rotation, and how long that window is.
#[cfg(test)]
const EGRESS_TIMEOUT_THRESHOLD: u32 = 4;
const EGRESS_TIMEOUT_WINDOW: Duration = Duration::from_secs(600);
/// REL-W-11: aggregate threshold across all authorities in the window.
const EGRESS_AGGREGATE_THRESHOLD: u32 = 8;

/// True when the edge itself reported that it timed out reaching the
/// destination (as opposed to refusing it by policy). Only these failures
/// are rotation-worthy: a policy refusal follows us to every edge.
fn is_egress_timeout(error: &MasqueError) -> bool {
    match error {
        MasqueError::ConnectRejected { body, .. } => {
            body.to_ascii_lowercase().contains("connection_timeout")
        }
        _ => false,
    }
}

/// REL-W-06: edge egress-policy refusal ("Destination IP/Port
/// Prohibited"). Policy *may* be uniform across edges, but counting +
/// one rotation + surfacing + negative caching is still strictly better
/// than silent per-flow drops. Never direct-fallback on these.
fn is_ip_prohibited(error: &MasqueError) -> bool {
    match error {
        MasqueError::ConnectRejected { body, .. } => {
            let body = body.to_ascii_lowercase();
            body.contains("destination ip prohibited")
                || body.contains("destination port prohibited")
        }
        _ => false,
    }
}

fn prohibited_reason(error: &MasqueError) -> String {
    match error {
        MasqueError::ConnectRejected { body, .. } => body
            .lines()
            .next()
            .unwrap_or("Destination Prohibited")
            .trim()
            .chars()
            .take(120)
            .collect(),
        _ => "Destination Prohibited".to_string(),
    }
}

impl Dialer {
    pub fn new(
        session: Arc<Mutex<Option<Arc<MasqueSession>>>>,
        bypass: Arc<SharedBypass>,
        direct_fallback: bool,
    ) -> Self {
        Self::with_process_bypass(
            session,
            bypass,
            Arc::new(SharedProcessBypass::new(&[])),
            direct_fallback,
        )
    }

    pub fn with_process_bypass(
        session: Arc<Mutex<Option<Arc<MasqueSession>>>>,
        bypass: Arc<SharedBypass>,
        process_bypass: Arc<SharedProcessBypass>,
        direct_fallback: bool,
    ) -> Self {
        Self {
            session,
            bypass,
            process_bypass,
            resolver: Arc::new(ProcessResolver::new()),
            direct_fallback: AtomicBool::new(direct_fallback),
            blocked: AtomicBool::new(false),
            events: Mutex::new(std::collections::VecDeque::new()),
            egress_timeouts: Mutex::new(std::collections::HashMap::new()),
            egress_timeouts_total: Mutex::new((std::time::Instant::now(), 0)),
            timeout_hook: Mutex::new(None),
            prohibited: Mutex::new(std::collections::HashMap::new()),
            prohibited_until: Mutex::new(std::collections::HashMap::new()),
            prohibited_hook: Mutex::new(None),
            fallback_hook: Mutex::new(None),
            session_gen: AtomicU64::new(0),
        }
    }

    pub fn session_generation(&self) -> u64 {
        self.session_gen.load(Ordering::Relaxed)
    }

    pub fn note_session_published(&self) {
        self.session_gen.fetch_add(1, Ordering::Relaxed);
    }

    /// Ask the live upstream session (if any) to send an immediate debounced
    /// HTTP/2 PING so a silently stalled edge connection is detected quickly.
    pub fn request_liveness_probe(&self) {
        if let Some(s) = self.session.lock().clone() {
            if s.is_alive() {
                s.request_liveness_probe();
            }
        }
    }

    /// Android: re-protect the live edge socket after the VpnService TUN
    /// comes up (the resolver warm-up dials through it before Connected).
    #[cfg(target_os = "android")]
    pub fn protect_live_session(&self) {
        if let Some(s) = self.session.lock().clone() {
            s.protect_edge_socket();
        }
    }

    pub fn set_timeout_hook(&self, hook: TimeoutHook) {
        *self.timeout_hook.lock() = Some(hook);
    }

    pub fn set_prohibited_hook(&self, hook: Arc<dyn Fn(String, String) + Send + Sync>) {
        *self.prohibited_hook.lock() = Some(hook);
    }

    pub fn set_fallback_hook(&self, hook: Arc<dyn Fn(String) + Send + Sync>) {
        *self.fallback_hook.lock() = Some(hook);
    }

    fn note_direct_fallback(&self, authority: &str) {
        if let Some(hook) = self.fallback_hook.lock().clone() {
            hook(authority.to_string());
        }
    }

    /// REL-W-06: true while `authority` is inside its negative-cache TTL.
    pub fn prohibited_cached(&self, authority: &str) -> bool {
        self.prohibited_until
            .lock()
            .get(authority)
            .is_some_and(|until| *until > std::time::Instant::now())
    }

    fn note_prohibited(&self, authority: &str, reason: String) {
        self.prohibited_until.lock().insert(
            authority.to_string(),
            std::time::Instant::now() + PROHIBITED_CACHE_TTL,
        );
        if let Some(hook) = self.prohibited_hook.lock().clone() {
            hook(authority.to_string(), reason);
        }
        // Destination IP/Port Prohibited is an egress-policy refusal that
        // should fail fast from the negative cache, NOT rotate the user's
        // selected country/server.
        let _ = &self.prohibited;
    }

    /// Count one egress timeout for `authority`. Single-destination timeouts
    /// on an alive session must not rotate a healthy server away from the
    /// user's chosen location; only aggregate timeouts across destinations
    /// invoke the rotation hook (and `pick_alternate` still enforces
    /// `country_pinned`).
    fn note_egress_timeout(&self, authority: &str) {
        {
            let mut map = self.egress_timeouts.lock();
            map.retain(|_, (at, _)| at.elapsed() <= EGRESS_TIMEOUT_WINDOW);
            let now = std::time::Instant::now();
            let entry = map.entry(authority.to_string()).or_insert((now, 0));
            if entry.0.elapsed() > EGRESS_TIMEOUT_WINDOW {
                *entry = (now, 0);
            }
            entry.1 += 1;
        }
        let session_alive = self.session.lock().as_ref().is_some_and(|s| s.is_alive());
        let aggregate_triggered = {
            let mut total = self.egress_timeouts_total.lock();
            let now = std::time::Instant::now();
            if total.0.elapsed() > EGRESS_TIMEOUT_WINDOW {
                *total = (now, 0);
            }
            total.1 += 1;
            if total.1 >= EGRESS_AGGREGATE_THRESHOLD {
                total.1 = 0;
                true
            } else {
                false
            }
        };
        if aggregate_triggered && !session_alive {
            if let Some(hook) = self.timeout_hook.lock().clone() {
                hook(authority.to_string());
            }
        }
    }

    fn note_connect_error(&self, authority: &str, error: &MasqueError) {
        if is_egress_timeout(error) {
            self.note_egress_timeout(authority);
        } else if is_ip_prohibited(error) {
            self.note_prohibited(authority, prohibited_reason(error));
        }
    }

    fn cached_prohibited_error(&self, authority: &str) -> Option<String> {
        self.prohibited_cached(authority)
            .then(|| format!("Destination Prohibited (cached): {authority}"))
    }

    /// Update the fallback policy for the next connection. The dialer is
    /// shared by the proxy listeners and the TUN stack, so the setting has to
    /// live there rather than in a value captured when the listener is bound.
    /// Bypass patterns for TUN mode, which pins their resolved addresses to
    /// the physical gateway when the adapter comes up.
    pub fn bypass_hosts(&self) -> Vec<String> {
        self.bypass.patterns()
    }

    pub fn set_direct_fallback(&self, enabled: bool) {
        self.direct_fallback.store(enabled, Ordering::Relaxed);
    }

    /// While blocked, non-bypass traffic must fail rather than go direct.
    pub fn set_blocked(&self, blocked: bool) {
        self.blocked.store(blocked, Ordering::Relaxed);
    }

    fn can_fallback(&self) -> bool {
        !self.blocked.load(Ordering::Relaxed) && self.direct_fallback_enabled()
    }

    /// Replace the per-app bypass list live (settings edits take effect on
    /// the next flow, without a reconnect).
    pub fn set_bypass_processes(&self, paths: &[String]) {
        self.process_bypass.rebuild(paths);
    }

    pub fn has_process_bypass(&self) -> bool {
        !self.process_bypass.is_empty()
    }

    pub fn is_blocked(&self) -> bool {
        self.blocked.load(Ordering::Relaxed)
    }

    /// Owning exe path for a flow tuple, but only when the lookup can
    /// matter (a bypass entry exists). `None` means "route normally".
    pub fn exe_for_tuple(&self, local: SocketAddr, remote: SocketAddr) -> Option<String> {
        if self.process_bypass.is_empty() {
            return None;
        }
        self.resolver.exe_for_tuple(local, remote)
    }

    pub fn is_process_bypassed(&self, exe_path: &str) -> bool {
        self.process_bypass.matches_exe(exe_path)
    }

    /// Direct dial for a TUN flow whose owning process is bypassed. The
    /// caller must have pinned the destination off the tunnel first (see
    /// tun::DestPins); direct_dial itself only resolves and connects.
    pub async fn dial_direct_bypass(
        &self,
        authority: String,
        flow_id: u64,
        exe_path: &str,
    ) -> Result<AnyStream, String> {
        tod_core::log::debug_at(
            tod_core::log::Layer::Network,
            format!("flow={flow_id} route=direct-process-bypass target={authority} exe={exe_path}"),
        );
        self.record("direct-process-bypass", flow_id, &authority, exe_path);
        #[cfg(not(target_os = "android"))]
        {
            direct_dial(&authority)
                .await
                .map(|s| Box::new(s) as AnyStream)
                .map_err(|e| e.to_string())
        }
        #[cfg(target_os = "android")]
        {
            // No route pinning on Android: protect the socket so it
            // egresses physically instead of looping into the TUN.
            use std::os::fd::AsRawFd;
            let (host, port) = crate::bypass::split_authority(&authority, 0)
                .ok_or("invalid destination authority")?;
            let lookup_host = if host.contains(':') {
                format!("[{host}]")
            } else {
                host.clone()
            };
            let addrs: Vec<SocketAddr> = crate::addressing::ipv4_first(
                tokio::net::lookup_host(format!("{lookup_host}:{port}"))
                    .await
                    .map_err(|e| e.to_string())?,
            );
            let task = tokio::task::spawn_blocking(move || {
                let mut last: Option<std::io::Error> = None;
                for addr in &addrs {
                    let domain = if addr.is_ipv6() {
                        socket2::Domain::IPV6
                    } else {
                        socket2::Domain::IPV4
                    };
                    let sock = match socket2::Socket::new(
                        domain,
                        socket2::Type::STREAM,
                        Some(socket2::Protocol::TCP),
                    ) {
                        Ok(s) => s,
                        Err(e) => {
                            last = Some(e);
                            continue;
                        }
                    };
                    if crate::process_bypass::protect_registered()
                        && !crate::process_bypass::protect_socket(sock.as_raw_fd())
                    {
                        last = Some(std::io::Error::other(
                            "socket could not be protected from the VPN tunnel",
                        ));
                        continue;
                    }
                    match sock
                        .connect_timeout(&socket2::SockAddr::from(*addr), Duration::from_secs(10))
                    {
                        Ok(()) => return Ok(std::net::TcpStream::from(sock)),
                        Err(e) => last = Some(e),
                    }
                }
                Err(last.unwrap_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::AddrNotAvailable,
                        "destination did not resolve",
                    )
                }))
            });
            match task.await {
                Ok(Ok(stream)) => tokio::net::TcpStream::from_std(stream)
                    .map(|s| Box::new(s) as AnyStream)
                    .map_err(|e| e.to_string()),
                Ok(Err(e)) => Err(e.to_string()),
                Err(e) => Err(format!("direct dial task failed: {e}")),
            }
        }
    }

    fn record(&self, route: &str, flow_id: u64, target: &str, reason: &str) {
        let event = RouteEvent {
            flow_id,
            target: target.to_string(),
            route: route.to_string(),
            reason: reason.to_string(),
            at: chrono::Utc::now().to_rfc3339(),
        };
        let mut events = self.events.lock();
        if events.len() >= 12 {
            events.pop_front();
        }
        events.push_back(event);
    }

    /// Snapshot for `/api/state`; never exposed to other origins by the API.
    pub fn recent_events(&self) -> Vec<RouteEvent> {
        self.events.lock().iter().rev().cloned().collect()
    }

    fn direct_fallback_enabled(&self) -> bool {
        self.direct_fallback.load(Ordering::Relaxed)
    }

    pub async fn dial(&self, authority: String, flow_id: u64) -> Result<AnyStream, String> {
        self.dial_for_process(authority, flow_id, None).await
    }

    /// Like `dial`, with the owning process's exe path (proxy mode, where
    /// the accepted socket can be attributed). A bypassed process goes
    /// direct — unless the kill switch is blocked, which wins: process
    /// attribution is heuristic, so it must never punch through a block.
    pub async fn dial_for_process(
        &self,
        authority: String,
        flow_id: u64,
        exe: Option<String>,
    ) -> Result<AnyStream, String> {
        let started = std::time::Instant::now();
        if self.blocked.load(Ordering::Relaxed) {
            self.record("blocked", flow_id, &authority, "kill switch active");
            return Err("blocked by kill switch".to_string());
        }
        if self.bypass.matches(&authority) {
            tod_core::log::debug_at(
                tod_core::log::Layer::Network,
                format!("flow={flow_id} route=direct-bypass target={authority}"),
            );
            self.record(
                "direct-bypass",
                flow_id,
                &authority,
                "bypass pattern matched",
            );
            return direct_dial(&authority)
                .await
                .map(|s| Box::new(s) as AnyStream)
                .map_err(|e| e.to_string());
        }
        if let Some(exe_path) = exe.as_deref() {
            if self.is_process_bypassed(exe_path) {
                if self.blocked.load(Ordering::Relaxed) {
                    self.record("blocked", flow_id, &authority, "kill switch active");
                    return Err("blocked by kill switch".to_string());
                }
                tod_core::log::debug_at(
                    tod_core::log::Layer::Network,
                    format!(
                        "flow={flow_id} route=direct-process-bypass target={authority} exe={exe_path}"
                    ),
                );
                self.record("direct-process-bypass", flow_id, &authority, exe_path);
                return direct_dial(&authority)
                    .await
                    .map(|s| Box::new(s) as AnyStream)
                    .map_err(|e| e.to_string());
            }
        }
        // REL-W-06: fail fast from the negative cache (bypass flows above
        // already returned direct and are unaffected).
        if let Some(cached) = self.cached_prohibited_error(&authority) {
            self.record("failed", flow_id, &authority, &cached);
            return Err(cached);
        }
        let session = self.session.lock().clone();
        match session {
            Some(s) if s.is_alive() => match s.open_tunnel(&authority, flow_id).await {
                Ok(t) => {
                    tod_core::log::debug_at(
                        tod_core::log::Layer::Transport,
                        format!(
                            "flow={flow_id} route=tunnel target={authority} established_ms={}",
                            started.elapsed().as_millis()
                        ),
                    );
                    self.record("tunnel", flow_id, &authority, "");
                    Ok(Box::new(t) as AnyStream)
                }
                Err(e) => {
                    self.note_connect_error(&authority, &e);
                    if self.can_fallback() && should_fallback(&e) {
                        tod_core::log::warn_at(
                            tod_core::log::Layer::Session,
                            format!("flow={flow_id} route=direct-fallback target={authority} reason={e}"),
                        );
                        self.note_direct_fallback(&authority);
                        self.record("direct-fallback", flow_id, &authority, &e.to_string());
                        return direct_dial(&authority)
                            .await
                            .map(|s| Box::new(s) as AnyStream)
                            .map_err(|err| err.to_string());
                    }
                    self.record("failed", flow_id, &authority, &e.to_string());
                    Err(e.to_string())
                }
            },
            _ => {
                if self.can_fallback() {
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Session,
                        format!("flow={flow_id} route=direct-fallback target={authority} reason=no-usable-session"),
                    );
                    self.note_direct_fallback(&authority);
                    self.record("direct-fallback", flow_id, &authority, "no-usable-session");
                    return direct_dial(&authority)
                        .await
                        .map(|s| Box::new(s) as AnyStream)
                        .map_err(|e| e.to_string());
                }
                self.record(
                    if self.blocked.load(Ordering::Relaxed) {
                        "blocked"
                    } else {
                        "failed"
                    },
                    flow_id,
                    &authority,
                    "no usable upstream proxy session",
                );
                Err("no usable upstream proxy session".to_string())
            }
        }
    }

    /// Dials through the live MASQUE session, ignoring the bypass list and
    /// the direct fallback.
    ///
    /// The TUN uses this for everything it carries. In TUN mode the
    /// destination is an IP, and a direct dial would be captured by the
    /// tunnel's own default route and routed straight back in — a loop that
    /// ends with the connection hanging instead of failing.
    pub async fn dial_tunnel(&self, authority: String) -> Result<AnyStream, String> {
        self.dial_tunnel_flow(authority, tod_core::log::next_flow_id())
            .await
    }

    /// Dial through the tunnel with a caller-supplied flow identifier so
    /// transport, MASQUE and TUN records can be correlated end to end.
    pub async fn dial_tunnel_flow(
        &self,
        authority: String,
        flow_id: u64,
    ) -> Result<AnyStream, String> {
        let started = std::time::Instant::now();
        // REL-W-06: negative cache — retrying apps stop paying a CONNECT
        // round trip per attempt for a just-refused destination.
        if let Some(cached) = self.cached_prohibited_error(&authority) {
            self.record("failed", flow_id, &authority, &cached);
            return Err(cached);
        }
        let session = self.session.lock().clone();
        match session {
            Some(s) if s.is_alive() => s
                .open_tunnel(&authority, flow_id)
                .await
                .map(|t| {
                    tod_core::log::debug_at(
                        tod_core::log::Layer::Transport,
                        format!(
                            "flow={flow_id} route=tun target={authority} established_ms={}",
                            started.elapsed().as_millis()
                        ),
                    );
                    self.record("tun", flow_id, &authority, "");
                    Box::new(t) as AnyStream
                })
                .map_err(|e| {
                    self.note_connect_error(&authority, &e);
                    self.record("failed", flow_id, &authority, &e.to_string());
                    e.to_string()
                }),
            _ => {
                self.record(
                    if self.blocked.load(Ordering::Relaxed) {
                        "blocked"
                    } else {
                        "failed"
                    },
                    flow_id,
                    &authority,
                    "no usable upstream proxy session",
                );
                Err("no usable upstream proxy session".to_string())
            }
        }
    }

    /// Whether the user configured any bypass domains.
    pub fn has_bypass(&self) -> bool {
        !self.bypass.is_empty()
    }

    /// Configured bypass domain patterns (for Android TUN IP pinning).
    pub fn bypass_patterns(&self) -> Vec<String> {
        self.bypass.patterns()
    }
}

async fn direct_dial(authority: &str) -> std::io::Result<tokio::net::TcpStream> {
    let resolve_started = std::time::Instant::now();
    let (host, port) = crate::bypass::split_authority(authority, 0).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid destination authority",
        )
    })?;
    let lookup_host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    let lookup = format!("{lookup_host}:{port}");
    let addresses: Vec<SocketAddr> =
        crate::addressing::ipv4_first(tokio::net::lookup_host(&lookup).await.map_err(|error| {
            std::io::Error::new(
                std::io::ErrorKind::AddrNotAvailable,
                format!("cannot resolve destination: {error}"),
            )
        })?);
    if addresses.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            "destination did not resolve",
        ));
    }
    // Refuse the whole name when any answer is local. Selecting only a public
    // answer would still leave a DNS-rebinding path to loopback or RFC1918.
    if addresses
        .iter()
        .any(|address| crate::bypass::is_private_ip(address.ip()))
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "destination resolves to a private address",
        ));
    }
    tod_core::log::debug_at(
        tod_core::log::Layer::Network,
        format!(
            "direct route target={authority} resolved={:?} dns_ms={}",
            addresses,
            resolve_started.elapsed().as_millis()
        ),
    );
    // Try each resolved address instead of giving up on the first one: a
    // single stale A/AAAA record must not fail an otherwise reachable name.
    let mut last_error = None;
    for addr in addresses.iter().take(8) {
        let connect_started = std::time::Instant::now();
        match tokio::time::timeout(Duration::from_secs(5), tokio::net::TcpStream::connect(addr))
            .await
        {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                tod_core::log::debug_at(
                    tod_core::log::Layer::Transport,
                    format!(
                        "direct TCP connected peer={addr} connect_ms={}",
                        connect_started.elapsed().as_millis()
                    ),
                );
                return Ok(stream);
            }
            Ok(Err(e)) => last_error = Some(e),
            Err(_) => {
                last_error = Some(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "direct dial timed out",
                ));
            }
        }
    }
    Err(last_error.unwrap_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            "destination did not resolve",
        )
    }))
}

fn should_fallback(e: &MasqueError) -> bool {
    // Every CONNECT rejection is an explicit answer from the edge. It may be
    // an authentication failure or an egress-policy refusal (for example a
    // 400 or 502 "Destination IP Prohibited"), and direct fallback would
    // bypass that decision. Only transport-level failures may fall back.
    !matches!(e, MasqueError::ConnectRejected { .. })
}

#[derive(Debug, Clone)]
pub struct ConnectConfig {
    pub auth: Auth,
    pub location: Option<Location>,
    pub transport: String, // "auto" | "h2" | "h3"
    pub socks_port: u16,
    pub http_port: u16,
    pub verify_exit: bool,
    pub direct_fallback: bool,
    pub kill_switch: bool,
    pub set_system_proxy: bool,
    pub bypass_domains: Vec<String>,
    /// Exe paths dialed direct instead of through the tunnel (see
    /// `process_bypass`). Snapshotted at connect like bypass domains, but
    /// also updatable live via `Engine::set_bypass_processes`.
    pub bypass_processes: Vec<String>,
    /// Alternate edges for egress-timeout rotation. When `country_pinned` is
    /// true, only same-country alternates are ever used. When false
    /// (Auto-select), only latency-measured alternates are used (lowest RTT
    /// first, never alphabetical).
    pub alternate_locations: Vec<Location>,
    /// True when the user explicitly selected a country/location. A pinned
    /// country is never changed automatically by rotation, failed rebuilds,
    /// pass renewal, network changes, sleep/wake, or restarts.
    pub country_pinned: bool,
    pub tun_mode: bool,
    /// Optional DoH hostname override for TUN mode (empty = Mozilla default).
    pub doh_endpoint: String,
    pub latencies: std::collections::HashMap<String, i64>,
    /// Saved allowance estimate from a previous session (bytes remaining,
    /// and when it was saved). Guardian's per-pass remaining figure does
    /// not move between issuances — every fresh pass reports the full plan
    /// ceiling — so the engine anchors to the lower of this hint and the
    /// fresh Guardian figure, then subtracts locally transferred bytes.
    /// A hint saved before the current allowance period's reset is ignored.
    pub quota_left_hint: Option<i64>,
    pub quota_hint_at: Option<String>,
}

pub struct Engine {
    status: Mutex<Status>,
    session: Arc<Mutex<Option<Arc<MasqueSession>>>>,
    stats: Arc<Stats>,
    generation: Mutex<u64>,
    connect_cancel: Mutex<Option<(u64, tokio::sync::watch::Sender<bool>)>>,
    socks: Mutex<Option<SocksServer>>,
    http: Mutex<Option<HttpProxyServer>>,
    /// REL-W-09: generation that published the current listener slots;
    /// scoped teardown only closes slots its owner published, so a stale
    /// cancel/teardown can never close a newer generation's listeners.
    listeners_gen: Mutex<u64>,
    tun: Mutex<Option<crate::tun::TunHandle>>,
    /// A TUN adapter held back by the kill switch after a tunnel failure:
    /// routes and address stay in force, but the forwarder is stopped so
    /// packets are dropped. Released on an explicit disconnect or reconnect.
    blocked_tun: Mutex<Option<crate::tun::TunHandle>>,
    /// Competing default routes suppressed by the kill switch, transferred
    /// out of a blocked adapter that is being closed for a reconnect. The
    /// routes stay suppressed in the OS table; these records are the only
    /// way back, held here until a replacement adapter is proven up (then
    /// restored) or the user disconnects (then restored). Without them,
    /// closing the blocked adapter would reopen a physical default route
    /// while the status still claims traffic is blocked.
    blocked_routes: Mutex<Vec<crate::tun::SuppressedRoute>>,
    bypass: Arc<SharedBypass>,
    process_bypass: Arc<SharedProcessBypass>,
    dialer: Arc<Dialer>,
    proxy_owned: Mutex<bool>,
    sysproxy: Mutex<crate::sysproxy::SystemProxy>,
    /// The configuration of the live connection. The edge closes idle
    /// sessions after a few minutes, so the engine has to be able to open a
    /// replacement without asking the user to connect again.
    last_config: Mutex<Option<ConnectConfig>>,
    /// The config of the last *successful* connect, retained across an
    /// edge-failure teardown (which clears `last_config`) so a network
    /// return / retry loop can re-connect without the user pressing
    /// Connect again (REL-W-02). Cleared only by an explicit disconnect
    /// or a fresh user connect attempt.
    intended_config: Mutex<Option<ConnectConfig>>,
    /// REL-W-10: last terminal Guardian pass failure (quota/token/
    /// rate-limit) from a rebuild dial — fails the rebuild fast instead
    /// of cycling edges, and becomes the teardown status message.
    last_guardian_error: Mutex<Option<String>>,
    /// REL-W-12: live kill-switch preference pushed from settings while a
    /// session is up; teardown decisions consult it over the connect-time
    /// snapshot so enabling the kill switch mid-session actually blocks.
    live_kill_switch: Mutex<Option<bool>>,
    /// Single-flight guard for the intended-config retry loop.
    intended_retry_running: AtomicBool,
    /// Captured Tokio runtime handle so non-reactor OS threads (Windows
    /// netwatch, Android NetworkCallback JNI) can schedule intended-config
    /// retries without panicking in `tokio::spawn` under `panic = "abort"`.
    runtime: Mutex<Option<tokio::runtime::Handle>>,
    /// Edge to use for the next rebuild, set by egress-timeout rotation.
    next_rebuild_location: Mutex<Option<Location>>,
    /// IPs resolved for the pending rotation target while the old session
    /// was still alive (see `request_edge_rotation`).
    next_rebuild_ips: Mutex<Option<(String, Vec<std::net::IpAddr>)>>,
    /// Pinned IPs for the active edge host, recorded on initial connect (or
    /// fresh resolution) so a TUN rebuild does not re-resolve through the
    /// dead tunnel's DNS relay.
    last_edge_ips: Mutex<Option<(String, Vec<std::net::IpAddr>)>>,
    last_rotation: Mutex<Option<std::time::Instant>>,
    /// Replacements whose new session died almost immediately. Reset by any
    /// session that lives for longer than [`RAPID_DEATH_WINDOW`] so a single
    /// unlucky reconnect cannot exhaust the budget.
    rapid_deaths: AtomicU32,
    /// False while the OS reports no default network (Android onLost):
    /// session rebuilds pause instead of burning their whole budget
    /// against a dead network (airplane mode, prolonged outage).
    network_available: AtomicBool,
    /// The proxy pass of the live connection. Keeping it lets a rebuild
    /// re-dial the edge without a Guardian round trip, which matters because
    /// that control-plane request must not be routed into the dead tunnel.
    last_pass: Mutex<Option<tod_auth::ProxyPassInfo>>,
    /// Background task that renews the proxy pass shortly before expiry.
    pass_renewal: Mutex<Option<tokio::task::AbortHandle>>,
    /// CQ-W-11: stored handles for the other background spawns (previously
    /// fire-and-forget): abort-before-spawn on replacement, aborted on
    /// disconnect — a wedged watcher can no longer leak with the Arc<Engine>.
    session_watch: Mutex<Option<tokio::task::AbortHandle>>,
    exit_verify: Mutex<Option<tokio::task::AbortHandle>>,
    edge_rotation: Mutex<Option<tokio::task::AbortHandle>>,
    /// Allowance anchor: (bytes remaining, transferred-bytes counter at
    /// anchor time). Guardian reports the plan ceiling on every pass, not
    /// a decremented remaining figure, so the displayed allowance is this
    /// anchor minus what the tunnel has actually carried since. Re-anchored
    /// only downward, when Guardian reports less than the local estimate.
    quota_anchor: Mutex<Option<(i64, i64)>>,
    /// Optional hook to refresh the active FxA OAuth access token when it
    /// expires during a long-lived session or auto-retry.
    auth_refresh: Mutex<Option<AuthRefreshHook>>,
}

/// REL-W-09: overall ceiling for one connect attempt. Generous vs the
/// per-phase caps (slow-but-working machines), but bounded well under
/// the UI's 120 s client abort so a dead resolver/edge names its phase
/// instead of hanging past the user's own timeout.
const CONNECT_BUDGET: Duration = Duration::from_secs(100);

/// REL-W-17: drop the previous session's verified exit identity whenever a
/// session dies or a replacement publishes — until the new exit probe
/// lands, the old IP/country/latency must not be shown (or copied) as if
/// it belonged to the new upstream.
/// REL-A-01: on-disk "intended connected" marker (Android), written at
/// publication and cleared only on explicit disconnect / OS revoke, so a
/// process death or system (Always-on) restart can restore the tunnel —
/// with the kill switch the block must not evaporate with the process.
/// New file (no settings-schema change); content is just the kill flag.
#[cfg(any(target_os = "android", test))]
const INTENDED_MARKER_FILE: &str = "intended-connected.json";

#[cfg(any(target_os = "android", test))]
fn write_intended_marker_at(dir: &std::path::Path, kill_switch: bool) -> anyhow::Result<()> {
    let data = serde_json::json!({ "v": 1, "killSwitch": kill_switch }).to_string();
    tod_core::atomic::write(&dir.join(INTENDED_MARKER_FILE), data.as_bytes())
}

#[cfg(any(target_os = "android", test))]
fn read_intended_marker_at(dir: &std::path::Path) -> Option<bool> {
    let data = std::fs::read(dir.join(INTENDED_MARKER_FILE)).ok()?;
    let value: serde_json::Value = serde_json::from_slice(&data).ok()?;
    Some(
        value
            .get("killSwitch")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
    )
}

#[cfg(any(target_os = "android", test))]
fn clear_intended_marker_at(dir: &std::path::Path) {
    let _ = std::fs::remove_file(dir.join(INTENDED_MARKER_FILE));
}

#[cfg(target_os = "android")]
fn write_intended_marker(kill_switch: bool) {
    if let Ok(dir) = tod_core::appdir::dir() {
        if let Err(e) = write_intended_marker_at(&dir, kill_switch) {
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                format!("could not persist intended-connected marker: {e}"),
            );
        }
    }
}

#[cfg(target_os = "android")]
fn clear_intended_marker() {
    if let Ok(dir) = tod_core::appdir::dir() {
        clear_intended_marker_at(&dir);
    }
}

/// The persisted intended-connected kill-switch flag, if a marker exists
/// (Android boot honours it regardless of the auto-connect preference).
#[cfg(target_os = "android")]
pub fn intended_marker() -> Option<bool> {
    tod_core::appdir::dir()
        .ok()
        .and_then(|dir| read_intended_marker_at(&dir))
}

fn clear_stale_exit_fields(status: &mut tod_core::Status) {
    status.exit_ip = None;
    status.exit_country = None;
    status.exit_latency_ms = None;
    status.exit_error = None;
}

/// A replacement session that dies within this window counts as a rapid
/// death; after [`MAX_RAPID_DEATHS`] the engine stops reconnecting.
const RAPID_DEATH_WINDOW: Duration = Duration::from_secs(15);

/// How many replacements may die right after being published before the
/// engine gives up instead of flapping forever.
const MAX_RAPID_DEATHS: u32 = 3;

impl Engine {
    pub fn new() -> Arc<Self> {
        let engine = Arc::new(Self::new_inner());
        let weak = Arc::downgrade(&engine);
        engine.dialer.set_timeout_hook(Arc::new(move |authority| {
            if let Some(engine) = weak.upgrade() {
                engine.request_edge_rotation(authority);
            }
        }));
        // SEC-W-05: surface actual direct-fallback egress in status.
        let weak_fb = Arc::downgrade(&engine);
        engine.dialer.set_fallback_hook(Arc::new(move |_authority| {
            if let Some(engine) = weak_fb.upgrade() {
                engine.update_status(|st| st.unprotected = true);
            }
        }));
        // Expected per-flow edge egress-policy refusals (e.g. port 5228 or
        // 21116) must NOT hijack `st.error`: doing so turns a healthy,
        // verified tunnel amber with "Connected — exit check failed". Keep
        // them logged at INFO for diagnostics without degrading status.
        let _ = &engine.dialer;
        #[cfg(target_os = "windows")]
        register_network_watcher(engine.clone());
        engine
    }

    /// REL-W-14 / SEC-W-11: `ipv6_unprotected` depends on whether a physical
    /// adapter currently holds a global IPv6 address, which can appear after
    /// connect (DHCPv6, new interface) or disappear. Recompute it whenever
    /// the OS reports a network or address change.
    #[cfg(target_os = "windows")]
    fn refresh_ipv6_unprotected(&self) {
        let unprotected = self
            .tun
            .lock()
            .as_ref()
            .is_some_and(|tun| tun.ipv6_unprotected());
        self.update_status(|st| st.ipv6_unprotected = unprotected);
    }

    /// REL-W-14: whether a Windows TUN sinkhole currently owns `::/0`
    /// (either the live tunnel or a kill-switch-blocked adapter). While it
    /// does, IPv6 edge addresses cannot reach the physical network and must
    /// not be dialled.
    #[cfg(target_os = "windows")]
    fn tun_sinkhole_active(&self) -> bool {
        self.tun
            .lock()
            .as_ref()
            .is_some_and(|tun| tun.ipv6_sinkholed())
            || self
                .blocked_tun
                .lock()
                .as_ref()
                .is_some_and(|tun| tun.ipv6_sinkholed())
    }

    /// OS reported a network change (Wi-Fi/Ethernet switch, DHCP renewal):
    /// re-pin TUN routes through the current physical gateway and force a
    /// liveness probe. Debounced inside (DHCP can burst several events).
    #[cfg(target_os = "windows")]
    fn on_network_changed(self: &Arc<Self>) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static LAST_CHANGE_MS: AtomicU64 = AtomicU64::new(0);
        // Refresh the IPv6 warning state before the debounce gate: a late
        // DHCPv6 address arriving right after an interface change must not
        // be dropped as a duplicate event.
        self.refresh_ipv6_unprotected();
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        // Debounce without stamping suppressed events (REL-W-02): swapping
        // the timestamp before returning let a steady event stream push
        // the *final* change past the debounce forever.
        let last = LAST_CHANGE_MS.load(Ordering::Relaxed);
        if now_ms.saturating_sub(last) < 1000 {
            return;
        }
        LAST_CHANGE_MS.store(now_ms, Ordering::Relaxed);
        tod_core::log::info_at(
            tod_core::log::Layer::Network,
            "OS network changed; refreshing TUN routes and probing the edge session",
        );
        if let Some(tun) = self.tun.lock().as_ref() {
            tun.refresh_physical_routes();
        }
        // REL-W-02: Windows never set this flag (Android-only before), so
        // rebuilds burned their budget against a dead network. Derive it
        // from the raw physical default route: no gateway ⇒ unavailable
        // (rebuilds pause), gateway back ⇒ available (they resume).
        let available =
            crate::tun::netcfg::has_physical_default_route(crate::tun::netcfg::ADAPTER_NAME);
        self.set_network_available(available);
        if available {
            self.request_probe();
            // A network return after a teardown also gets an immediate
            // intended-config retry instead of waiting for the loop tick.
            self.maybe_spawn_intended_retry();
        }
    }

    /// Rotate the live session onto a different edge after repeated
    /// egress timeouts to one destination (e.g. a PoP whose upstream
    /// cannot reach that host). Same-country alternates come first;
    /// rotations are rate-limited so a single dead destination cannot
    /// flap the whole tunnel.
    fn request_edge_rotation(self: &Arc<Self>, authority: String) {
        // CQ-W-11(b): abort-before-spawn — a second rotation request
        // supersedes any still-resolving previous one (cooldown re-checks
        // inside also bound duplicates).
        Self::stop_task(&self.edge_rotation);
        let engine = self.clone();
        let handle = tokio::spawn(async move {
            let (alternate, tun_mode) = {
                let Some(cfg) = engine.last_config.lock().clone() else {
                    return;
                };
                let Some(alternate) = pick_alternate(&cfg) else {
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Session,
                        format!(
                            "egress to {authority} keeps failing and no alternate edge is available; staying on the current edge"
                        ),
                    );
                    return;
                };
                (alternate, cfg.tun_mode)
            };
            #[cfg(not(target_os = "windows"))]
            let _ = tun_mode;
            // Cooldown *check* only here (cheap suppression); the stamp
            // moves to the actual session close below (REL-W-11) so an
            // aborted rotation does not burn 10 minutes of cooldown.
            {
                let last = engine.last_rotation.lock();
                if let Some(at) = *last {
                    if at.elapsed() < Duration::from_secs(600) {
                        return;
                    }
                }
            }
            tod_core::log::warn_at(
                tod_core::log::Layer::Session,
                format!(
                    "egress to {authority} keeps failing; rotating the upstream session to {} ({})",
                    alternate.host, alternate.country_name
                ),
            );
            // Resolve and (on Windows TUN) pin the new edge BEFORE closing
            // the live session. Afterwards, DNS resolves through the dead
            // tunnel relay and the unpinned new edge IP routes back into
            // the adapter — the rebuild dial would loop into the very
            // session it is trying to replace and time out.
            let mut ips: Vec<std::net::IpAddr> = Vec::new();
            if let Ok(edge) = crate::masque::normalize_proxy_url(&alternate.host).await {
                ips = edge.ips.clone();
                #[cfg(target_os = "windows")]
                if tun_mode {
                    if let Some(tun) = engine.tun.lock().as_ref() {
                        for ip in &ips {
                            if let std::net::IpAddr::V4(v4) = ip {
                                tun.pin_host(*v4);
                            }
                        }
                    }
                }
            }
            // Abort if the alternate could not be resolved to any global IP:
            // closing the live session here would strand the rebuild dialling
            // through the dead tunnel's DNS relay with an empty cache.
            if !ips
                .iter()
                .any(|ip| ip.is_ipv4() && crate::addressing::is_global(*ip))
            {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Session,
                    format!(
                        "egress rotation to {} aborted: no global IPv4 resolved; staying on the current edge",
                        alternate.host
                    ),
                );
                return;
            }
            // REL-W-11: stamp the cooldown only now that the rotation is
            // actually happening (re-check: a concurrent rotation may
            // have stamped while we resolved).
            {
                let mut last = engine.last_rotation.lock();
                if let Some(at) = *last {
                    if at.elapsed() < Duration::from_secs(600) {
                        return;
                    }
                }
                *last = Some(std::time::Instant::now());
            }
            *engine.next_rebuild_ips.lock() = Some((alternate.host.clone(), ips));
            *engine.next_rebuild_location.lock() = Some(alternate);
            if let Some(session) = engine.session.lock().clone() {
                session.close();
            }
        });
        Self::replace_task(&self.edge_rotation, handle.abort_handle());
    }

    fn new_inner() -> Self {
        let stats = Arc::new(Stats::new());
        let session: Arc<Mutex<Option<Arc<MasqueSession>>>> = Arc::new(Mutex::new(None));
        let bypass = Arc::new(SharedBypass::new(&[]));
        let process_bypass = Arc::new(SharedProcessBypass::new(&[]));
        let dialer = Arc::new(Dialer::with_process_bypass(
            session.clone(),
            bypass.clone(),
            process_bypass.clone(),
            false,
        ));
        Self {
            status: Mutex::new(Status {
                state: ConnState::Disconnected,
                ..Default::default()
            }),
            session,
            stats,
            generation: Mutex::new(0),
            connect_cancel: Mutex::new(None),
            socks: Mutex::new(None),
            listeners_gen: Mutex::new(0),
            http: Mutex::new(None),
            tun: Mutex::new(None),
            blocked_tun: Mutex::new(None),
            blocked_routes: Mutex::new(Vec::new()),
            bypass,
            process_bypass,
            dialer,
            proxy_owned: Mutex::new(false),
            sysproxy: Mutex::new(crate::sysproxy::SystemProxy::new()),
            last_config: Mutex::new(None),
            intended_config: Mutex::new(None),
            last_guardian_error: Mutex::new(None),
            live_kill_switch: Mutex::new(None),
            intended_retry_running: AtomicBool::new(false),
            runtime: Mutex::new(tokio::runtime::Handle::try_current().ok()),
            next_rebuild_location: Mutex::new(None),
            next_rebuild_ips: Mutex::new(None),
            last_edge_ips: Mutex::new(None),
            last_rotation: Mutex::new(None),
            rapid_deaths: AtomicU32::new(0),
            network_available: AtomicBool::new(true),
            last_pass: Mutex::new(None),
            pass_renewal: Mutex::new(None),
            session_watch: Mutex::new(None),
            exit_verify: Mutex::new(None),
            edge_rotation: Mutex::new(None),
            quota_anchor: Mutex::new(None),
            auth_refresh: Mutex::new(None),
        }
    }

    /// Install the FxA auth-refresh hook used by long-lived sessions,
    /// rebuilds, and intended-config auto-retries.
    pub fn set_auth_refresh_hook(&self, hook: AuthRefreshHook) {
        *self.auth_refresh.lock() = Some(hook);
    }

    /// Ask the host auth layer (if wired) for a valid/refreshed FxA token.
    /// When a fresh token is returned, also update `last_config` and
    /// `intended_config` so future rebuilds and retries do not keep using
    /// the expired snapshot.
    async fn refresh_auth(&self) -> Option<Auth> {
        let hook = self.auth_refresh.lock().clone()?;
        let fresh = hook().await?;
        if fresh.access_token.is_empty() {
            return None;
        }
        if let Some(cfg) = self.last_config.lock().as_mut() {
            cfg.auth = fresh.clone();
        }
        if let Some(cfg) = self.intended_config.lock().as_mut() {
            cfg.auth = fresh.clone();
        }
        Some(fresh)
    }

    /// Update the per-app bypass list live; the next flow from a listed
    /// exe is dialed direct. Existing flows are not rerouted.
    pub fn set_bypass_processes(&self, paths: &[String]) {
        self.process_bypass.rebuild(paths);
    }

    /// REL-W-12: update the domain bypass list live for the userspace
    /// dialer decision (OS pin routes still come from connect time).
    pub fn set_bypass_domains(&self, domains: &[String]) {
        self.bypass.rebuild(domains);
    }

    /// REL-W-12: push a kill-switch change live. The preference governs
    /// teardown blocking and the dialer's direct-fallback from now on,
    /// even though the session was published with the old snapshot.
    pub fn set_live_kill_switch(&self, on: bool, direct_fallback: bool) {
        *self.live_kill_switch.lock() = Some(on);
        self.dialer.set_direct_fallback(direct_fallback && !on);
        self.update_status(|st| st.kill_switch = Some(on));
    }

    /// REL-A-06: tell the Android service host the tunnel fd is gone so
    /// its `tunnelActive` mirror clears (stickiness/boot follow Rust truth).
    #[cfg(target_os = "android")]
    fn notify_tunnel_closed(&self) {
        crate::tun::notify_tunnel_closed();
    }

    /// UX-W-04: publish the current connect phase (generation-guarded).
    fn set_phase(&self, gen: u64, phase: &str) {
        self.update_status_if_gen(gen, |st| {
            st.phase = Some(phase.to_string());
        });
    }

    /// The kill-switch value teardown decisions must honour right now:
    /// the live preference when pushed, else the connect-time snapshot.
    fn effective_kill_switch(&self) -> bool {
        if let Some(on) = *self.live_kill_switch.lock() {
            return on;
        }
        self.last_config
            .lock()
            .as_ref()
            .is_some_and(|c| c.kill_switch)
    }

    /// True while a kill-switch-blocked TUN/rules are held up: control-plane
    /// fetches would be routed into the draining adapter unless pinned to
    /// the physical gateway first (REL-W-01).
    pub fn has_blocked_tun(&self) -> bool {
        self.blocked_tun.lock().is_some() || !self.blocked_routes.lock().is_empty()
    }

    pub fn status(&self) -> Status {
        let (active, total, up, down) = self.stats.snapshot();
        let mut st = self.status.lock().clone();
        st.active_conns = active;
        st.total_conns = total;
        st.bytes_up = up;
        st.bytes_down = down;
        st.route_events = self.dialer.recent_events();
        // Guardian's remaining figure never moves between pass issuances, so
        // the stored value is only the anchor's starting point: report the
        // allowance as the anchor minus the bytes actually carried since.
        // Skip local countdown when the active pass says `x-quota-unlimited: true`.
        if st.state == ConnState::Connected && !st.quota_unlimited {
            if let Some(left) = self.effective_quota_left() {
                st.quota_left = Some(left);
            }
        }
        st
    }

    /// Total bytes carried by this connection's counters (both directions).
    fn transferred_bytes(&self) -> i64 {
        let (_, _, up, down) = self.stats.snapshot();
        up.saturating_add(down)
    }

    /// Remaining allowance right now, per the anchor, if one is set.
    fn effective_quota_left(&self) -> Option<i64> {
        let (left, at_bytes) = (*self.quota_anchor.lock())?;
        let used = self.transferred_bytes().saturating_sub(at_bytes).max(0);
        Some(left.saturating_sub(used).max(0))
    }

    /// Fold a fresh Guardian remaining figure into the allowance anchor and
    /// return the effective remaining allowance now. The anchor is only
    /// ever moved *down* by Guardian: a fresh figure above the local
    /// estimate is the known-stale ceiling (Guardian reports the full plan
    /// allowance on every pass, however much was transferred), while a
    /// figure below the estimate means the server's metering caught up and
    /// wins. `hint` (a previous session's saved estimate) only seeds the
    /// first anchor of a connection.
    fn anchor_quota(&self, guardian_left: i64, hint: Option<i64>) -> i64 {
        let total = self.transferred_bytes();
        let mut anchor = self.quota_anchor.lock();
        if let Some((left, at_bytes)) = *anchor {
            let used = total.saturating_sub(at_bytes).max(0);
            let effective = left.saturating_sub(used).max(0);
            if guardian_left > 0 && guardian_left < effective {
                *anchor = Some((guardian_left, total));
                return guardian_left;
            }
            return effective;
        }
        let baseline = match hint {
            Some(saved) if guardian_left > 0 => saved.min(guardian_left).max(0),
            Some(saved) => saved.max(0),
            None => guardian_left.max(0),
        };
        *anchor = Some((baseline, total));
        baseline
    }

    pub fn proxy_owned(&self) -> bool {
        *self.proxy_owned.lock()
    }

    pub fn set_proxy_owned(&self, owned: bool) {
        *self.proxy_owned.lock() = owned;
    }

    /// Whether a kill-switch block must survive the current attempt:
    /// a blocked adapter, transferred suppression records, a system proxy
    /// left pointing at dead listeners, or a block already in force when
    /// this connect began (proxy mode with `set_system_proxy` off holds no
    /// other marker). Explicit disconnect is the only way out.
    fn still_blocked(&self, was_blocked: bool) -> bool {
        was_blocked
            || self.blocked_tun.lock().is_some()
            || !self.blocked_routes.lock().is_empty()
            || self.proxy_owned()
    }

    /// Restore any transferred suppressed routes and clear their records.
    /// REL-W-18: the persisted snapshot is cleared only when every route
    /// came back; on failure it stays for the next launch's recovery.
    #[cfg_attr(
        not(target_os = "windows"),
        allow(unused_variables, unused_assignments)
    )]
    fn restore_blocked_routes(&self) {
        let routes = std::mem::take(&mut *self.blocked_routes.lock());
        let mut all_restored = true;
        for route in &routes {
            all_restored &= crate::tun::restore_suppressed_route(route);
        }
        #[cfg(target_os = "windows")]
        if !routes.is_empty() && all_restored {
            crate::tun::netcfg::clear_suppressed_routes_file();
        }
    }

    /// Drop a kill-switch block: remove the adapter and its routes, or just
    /// clear the flag when proxy mode was holding the system proxy.
    async fn release_kill_switch(&self) {
        self.dialer.set_blocked(false);
        let blocked = self.blocked_tun.lock().take();
        if let Some(tun) = blocked {
            tun.close().await;
        }
        self.restore_blocked_routes();
        self.update_status(|st| st.blocked = false);
    }

    /// Update status only if `gen` is still the current generation. The
    /// generation check and the write happen in one critical section, so a
    /// disconnect or newer connect that landed during an await cannot be
    /// overwritten by a stale transition (zombie Connecting/Connected).
    fn update_status_if_gen(&self, gen: u64, f: impl FnOnce(&mut Status)) -> bool {
        let generation = self.generation.lock();
        if *generation != gen {
            return false;
        }
        let mut st = self.status.lock();
        f(&mut st);
        true
    }

    pub fn set_state(&self, state: ConnState, error: Option<String>) {
        let mut st = self.status.lock();
        st.state = state;
        st.error = error;
    }

    pub fn update_status(&self, f: impl FnOnce(&mut Status)) {
        let mut st = self.status.lock();
        f(&mut st);
    }

    pub fn stats(&self) -> Arc<Stats> {
        self.stats.clone()
    }

    /// Connect. Mirrors Go `Engine.Connect`.
    pub async fn connect(self: &Arc<Self>, mut cfg: ConnectConfig) -> Result<(), String> {
        // A direct fallback would let traffic escape while the kill switch is
        // supposed to be active (notably during the rebuild window, when no
        // session is live). The two options are mutually exclusive here and
        // in settings validation; enforce it at the engine boundary too.
        if cfg.kill_switch && cfg.direct_fallback {
            tod_core::log::warn_at(
                tod_core::log::Layer::Session,
                "direct fallback disabled because the kill switch is enabled",
            );
            cfg.direct_fallback = false;
        }
        // REL-W-05/SEC-A-02: on Android, local proxy mode routes nothing
        // system-wide (loopback listeners only), so a kill switch there
        // would be a lie. Refuse the combination outright; TUN mode's
        // VpnService routes are what the kill switch can actually block.
        #[cfg(target_os = "android")]
        if cfg.kill_switch && !cfg.tun_mode {
            return Err(
                "kill switch requires All-apps (TUN) mode on Android; local proxy mode cannot block other apps' traffic"
                    .to_string(),
            );
        }
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let (gen, was_blocked) = {
            // The generation and status are changed together. Otherwise a
            // cancel could land between those two writes and the attempt
            // would continue with a stale generation.
            let mut generation = self.generation.lock();
            let mut status = self.status.lock();
            if status.state == ConnState::Connected
                || status.state == ConnState::Connecting
                || status.state == ConnState::Disconnecting
            {
                return Err(format!("already {}", status.state));
            }
            let was_blocked = status.blocked;
            *generation += 1;
            let gen = *generation;
            *self.connect_cancel.lock() = Some((gen, cancel_tx));
            *status = Status {
                state: ConnState::Connecting,
                verifying: cfg.verify_exit,
                blocked: was_blocked,
                phase: Some("resolving".to_string()),
                connecting_since: Some(chrono::Utc::now().to_rfc3339()),
                ..Default::default()
            };
            (gen, was_blocked)
        };
        // PLT-A-09: promote the Android service to foreground now, at
        // initiation — not when the tunnel finally establishes.
        #[cfg(target_os = "android")]
        crate::tun::notify_connecting();
        tod_core::log::info_at(
            tod_core::log::Layer::Application,
            format!(
                "connection attempt started session={gen} transport={} mode={} socks_port={} http_port={}",
                cfg.transport,
                if cfg.tun_mode { "tun" } else { "proxy" },
                cfg.socks_port,
                cfg.http_port
            ),
        );
        self.bypass.rebuild(&cfg.bypass_domains);
        *self.next_rebuild_ips.lock() = None;
        self.process_bypass.rebuild(&cfg.bypass_processes);
        self.dialer.set_direct_fallback(cfg.direct_fallback);
        // REL-W-12: seed the live kill preference from this snapshot;
        // settings changes while connected update it via
        // set_live_kill_switch.
        *self.live_kill_switch.lock() = Some(cfg.kill_switch);
        *self.last_config.lock() = None;
        // A fresh user attempt supersedes any retained intended config;
        // success below re-retains it.
        *self.intended_config.lock() = None;
        *self.last_pass.lock() = None;
        self.stop_pass_renewal();
        self.rapid_deaths.store(0, Ordering::Relaxed);

        let result =
            match tokio::time::timeout(CONNECT_BUDGET, self.connect_inner(cfg, gen, cancel_rx))
                .await
            {
                Ok(result) => result,
                Err(_) => {
                    let phase = self
                        .status
                        .lock()
                        .phase
                        .clone()
                        .unwrap_or_else(|| "unknown".to_string());
                    Err(format!(
                        "connect timed out after {}s (phase: {phase})",
                        CONNECT_BUDGET.as_secs()
                    ))
                }
            };
        {
            let mut pending = self.connect_cancel.lock();
            if pending
                .as_ref()
                .is_some_and(|(pending_gen, _)| *pending_gen == gen)
            {
                *pending = None;
            }
        }
        match result {
            Ok(()) => Ok(()),
            Err(e) if e == "cancelled" => {
                let current = *self.generation.lock() == gen;
                if current {
                    let still_blocked = self.still_blocked(was_blocked);
                    self.dialer.set_blocked(still_blocked);
                    self.update_status(|st| {
                        st.state = ConnState::Disconnected;
                        st.error = None;
                        st.blocked = still_blocked;
                    });
                }
                tod_core::log::info_at(
                    tod_core::log::Layer::Application,
                    format!("connection attempt cancelled session={gen}"),
                );
                Ok(())
            }
            Err(e) => {
                tod_core::log::error_at(
                    tod_core::log::Layer::Application,
                    format!("connection failed session={gen}: {e}"),
                );
                // A cancelled or superseded attempt must not overwrite the
                // state of a newer connection, and it must not tear down the
                // newer attempt's listeners. The generation guard is scoped
                // so the parking_lot mutex is never held across the teardown
                // await (other tasks would block their executor threads on it).
                let current = *self.generation.lock() == gen;
                if current {
                    let still_blocked = self.still_blocked(was_blocked);
                    self.dialer.set_blocked(still_blocked);
                    self.update_status(|st| {
                        st.state = ConnState::Error;
                        st.error = Some(e.clone());
                        st.blocked = still_blocked;
                        st.phase = None;
                        st.unprotected = false;
                        st.reconnecting = false;
                        st.connecting_since = None;
                    });
                    self.teardown_listeners(gen).await;
                }
                Err(e)
            }
        }
    }

    pub async fn cancel(self: &Arc<Self>) {
        // Use the same lock order as connect publication: generation, then
        // status. If the attempt finishes first, cancel observes Connected
        // and does nothing; if cancel wins, the attempt cannot publish a
        // connected session afterwards.
        let (gen, had_resources, owner_gen) = {
            let mut generation = self.generation.lock();
            let mut status = self.status.lock();
            if status.state != ConnState::Connecting {
                return;
            }
            // REL-A-01: an explicit cancel is a stop intent — do not let a
            // persisted marker resurrect this connection on the next boot.
            #[cfg(target_os = "android")]
            clear_intended_marker();
            let blocked = status.blocked;
            *generation += 1;
            let gen = *generation;
            *status = Status {
                state: ConnState::Disconnected,
                blocked,
                ..Default::default()
            };
            if let Some((_, tx)) = self.connect_cancel.lock().take() {
                let _ = tx.send(true);
            }
            // "Connecting" covers two very different moments: the initial
            // attempt (no published resources yet) and an upstream rebuild
            // (listeners, TUN adapter and system proxy from the live
            // generation are still published). The latter must be torn down
            // here, or the listeners keep accepting — through the shared
            // dialer, potentially direct — after a "cancelled" connect, and
            // the next publication would overwrite and leak them.
            let had_resources = self.socks.lock().is_some()
                || self.http.lock().is_some()
                || self.tun.lock().is_some()
                || self.session.lock().is_some();
            // REL-W-09: remember which generation published the slots so
            // the teardown below cannot close a newer connect's listeners.
            let owner_gen = *self.listeners_gen.lock();
            (gen, had_resources, owner_gen)
        };
        tod_core::log::info_at(
            tod_core::log::Layer::Application,
            "connection attempt cancelled by the user".to_string(),
        );
        if !had_resources {
            return;
        }
        // Tear the rebuild's resources down like a failed edge, preserving
        // a kill-switch block (explicit disconnect is what lifts it): the
        // death watcher for the old generation now sees a stale generation
        // and stands down, so nobody else owns this cleanup.
        // REL-W-12: honour the live preference, not just the snapshot.
        let kill_switch = self.effective_kill_switch();
        let session = self.session.lock().take();
        if let Some(session) = &session {
            session.close();
        }
        drop(session);
        let tun = self.tun.lock().take();
        if let Some(tun) = tun {
            if kill_switch {
                self.dialer.set_blocked(true);
                tun.stop_forwarding();
                *self.blocked_tun.lock() = Some(tun);
            } else {
                tun.close().await;
            }
        }
        self.teardown_listeners(owner_gen).await;
        if kill_switch && self.blocked_tun.lock().is_none() {
            // Proxy mode: keep the dialer blocked so nothing escapes via
            // the (now stopped) local listeners' dialer paths.
            self.dialer.set_blocked(true);
        }
        if !kill_switch {
            self.sysproxy.lock().restore();
            self.set_proxy_owned(false);
        }
        self.last_config.lock().take();
        self.last_pass.lock().take();
        self.stop_pass_renewal();
        self.stats.reset();
        *self.quota_anchor.lock() = None;
        let still_blocked = self.still_blocked(false);
        self.dialer.set_blocked(still_blocked);
        self.update_status_if_gen(gen, |st| {
            st.state = ConnState::Disconnected;
            st.error = None;
            st.blocked = still_blocked;
        });
    }

    pub fn cancelling(&self) -> bool {
        self.status.lock().state == ConnState::Connecting
    }

    async fn cancelled(&self, gen: u64, rx: &mut tokio::sync::watch::Receiver<bool>) -> bool {
        if *self.generation.lock() != gen {
            return true;
        }
        if *rx.borrow() {
            return true;
        }
        false
    }

    async fn connect_inner(
        self: &Arc<Self>,
        mut cfg: ConnectConfig,
        gen: u64,
        mut cancel_rx: tokio::sync::watch::Receiver<bool>,
    ) -> Result<(), String> {
        if cfg.auth.access_token.is_empty() {
            return Err("not signed in".to_string());
        }
        if cfg.transport == "h3" {
            return Err(
                "this Rust build implements HTTP/2 only; set Transport to Auto or HTTP/2"
                    .to_string(),
            );
        }
        // A fresh attempt re-anchors the allowance from this attempt's pass
        // (and the saved-estimate hint) at publication time.
        *self.quota_anchor.lock() = None;

        // Resolve location.
        let location = match cfg.location.clone() {
            Some(l) if !l.host.is_empty() => l,
            _ => {
                tod_core::log::info_at(
                    tod_core::log::Layer::Network,
                    format!("session={gen} no location selected; fetching the edge server list"),
                );
                let countries =
                    tokio::time::timeout(Duration::from_secs(20), serverlist::fetch_server_list())
                        .await
                        .map_err(|_| "fetching server list: timed out".to_string())?
                        .map_err(|e| format!("fetching server list: {e}"))?;
                if self.cancelled(gen, &mut cancel_rx).await {
                    return Err("cancelled".to_string());
                }
                pick_location(&countries, &cfg.latencies)
                    .ok_or_else(|| "no locations available".to_string())?
            }
        };

        // Keep the resolved edge in the config we cache as `last_config`:
        // otherwise rebuild_session() refuses to replace an upstream session
        // whenever the engine, not the API, picked the location, and the
        // advertised seamless reconnect never happens.
        cfg.location = Some(location.clone());

        let edge = crate::masque::normalize_proxy_url(&location.host)
            .await
            .map_err(|e| format!("invalid proxy address {:?}: {e}", location.host))?;
        #[cfg(target_os = "windows")]
        let edge = {
            let mut edge = edge;
            edge.ips = sinkhole_compatible_edge_ips(edge.ips, self.tun_sinkhole_active());
            edge
        };
        if !edge.ips.is_empty() {
            *self.last_edge_ips.lock() = Some((location.host.clone(), edge.ips.clone()));
        }
        // Cache control-plane IPs while DNS still resolves normally, so a
        // future kill-switch reconnect can pin them offline (see
        // pin_control_plane_hosts). SPD-W-02: warm in the BACKGROUND — the
        // sequential loop (up to 3 hosts × 3 s) was pure added latency on
        // every normal connect; its only consumer is the blocked/rebuild
        // pinning path, which also resolves fresh with a cache fallback.
        #[cfg(target_os = "windows")]
        tokio::spawn(warm_control_plane_cache());
        tod_core::log::info_at(
            tod_core::log::Layer::Network,
            format!(
                "session={gen} selected edge host={} port={} resolved_ips={} country={} city={} transport=h2 mode={}",
                edge.host,
                edge.port,
                edge.ips.len(),
                location.country_name,
                location.city_name,
                if cfg.tun_mode { "tun" } else { "proxy" }
            ),
        );

        if self.cancelled(gen, &mut cancel_rx).await {
            return Err("cancelled".to_string());
        }

        // While a kill-switch-blocked adapter holds the default route and
        // drains packets, control-plane requests (Guardian pass fetch) would
        // be routed into the draining adapter and time out — a reconnect
        // from the blocked state could never succeed. Pin the control-plane
        // hosts to the physical gateway for the duration of this attempt,
        // the same treatment the edge IPs already get. The pins are removed
        // when this function returns, on every path.
        #[cfg(target_os = "windows")]
        let (_control_pins, _edge_pins) =
            if self.blocked_tun.lock().is_some() || !self.blocked_routes.lock().is_empty() {
                (pin_control_plane_hosts().await, pin_edge_ips(&edge.ips))
            } else {
                (HostPins(Vec::new()), HostPins(Vec::new()))
            };

        // Proxy pass (Guardian), with activate retry on token-invalid. The
        // request is dropped immediately when the user cancels instead of
        // continuing in the background and publishing a late session.
        self.set_phase(gen, "authorizing");
        let pass = tokio::select! {
            _ = cancel_rx.changed() => return Err("cancelled".to_string()),
            result = fetch_pass_with_retry(&cfg.auth.access_token) => result?,
        };
        if self.cancelled(gen, &mut cancel_rx).await {
            return Err("cancelled".to_string());
        }
        tod_core::log::info_at(
            tod_core::log::Layer::Session,
            format!(
                "session={gen} proxy pass obtained expires={} quota_left={} quota_max={} token=<redacted>",
                pass.expires_at().to_rfc3339(),
                tod_core::parse_quota(&pass.quota_left),
                tod_core::parse_quota(&pass.quota_max)
            ),
        );

        self.set_phase(gen, "dialing");
        let dial = tokio::time::timeout(
            Duration::from_secs(30),
            dial_h2(&edge, &pass.raw_token, Duration::from_secs(20)),
        );
        let session = tokio::select! {
            _ = cancel_rx.changed() => return Err("cancelled".to_string()),
            result = dial => result
                .map_err(|_| "connecting to the VPN edge: timed out".to_string())?
                .map_err(|e| {
                    if e.to_string().contains("did not negotiate HTTP/2") {
                        return "this server only accepts HTTP/3 (QUIC); set Transport to Auto or HTTP/3"
                            .to_string();
                    }
                    if e.to_string().contains("timed out") {
                        return "the connection to the VPN server timed out; try another location"
                            .to_string();
                    }
                    format!("connecting to the VPN edge: {e}")
                })?,
        };
        let session = Arc::new(session);
        if self.cancelled(gen, &mut cancel_rx).await {
            return Err("cancelled".to_string());
        }
        // Publish the edge before the local listeners start so a failure in
        // listener setup tears down the same session that was just opened.
        tod_core::log::info_at(
            tod_core::log::Layer::Presentation,
            format!(
                "session={gen} edge transport ready protocol=h2 host={} port={}",
                edge.host, edge.port
            ),
        );

        self.set_phase(gen, "starting");
        // Local listeners (retry one alternate port like Go when busy).
        // On Android TUN mode, skip binding unauthenticated fixed-port
        // loopback proxies so other apps cannot tunnel through the VPN.
        let skip_local_proxies = cfg!(target_os = "android") && cfg.tun_mode;
        let mut socks = if skip_local_proxies {
            None
        } else {
            Some(bind_socks(cfg.socks_port, self.dialer.clone(), self.stats.clone()).await?)
        };
        if self.cancelled(gen, &mut cancel_rx).await {
            if let Some(s) = socks.take() {
                s.close().await;
            }
            return Err("cancelled".to_string());
        }
        let mut http = if skip_local_proxies {
            None
        } else {
            Some(bind_http(cfg.http_port, self.dialer.clone(), self.stats.clone()).await?)
        };
        if self.cancelled(gen, &mut cancel_rx).await {
            if let Some(s) = socks.take() {
                s.close().await;
            }
            if let Some(h) = http.take() {
                h.close().await;
            }
            return Err("cancelled".to_string());
        }

        // TUN (Windows, admin) — only started when requested. Its forwarder
        // needs the live session in the shared dialer, so publish that
        // session before the adapter can accept its first packet.
        let mut tun_handle = if cfg.tun_mode {
            let cancelled = {
                let generation = self.generation.lock();
                *generation != gen || *cancel_rx.borrow()
            };
            if cancelled {
                if let Some(s) = socks.take() {
                    s.close().await;
                }
                if let Some(h) = http.take() {
                    h.close().await;
                }
                return Err("cancelled".to_string());
            }
            // Swap out any blocked adapter holding the "Todnet" Wintun
            // name/routes before starting a fresh TUN interface. Transfer
            // its suppressed competing default routes to the engine FIRST:
            // TunHandle::close restores them, which would reopen a physical
            // default route for the seconds start_tun needs — and forever
            // if start_tun then fails, while status claimed blocked. The
            // records stay in `blocked_routes` (routes still suppressed in
            // the OS) until the replacement is published and
            // release_kill_switch restores them, or the user disconnects.
            let old_tun = self.blocked_tun.lock().take();
            if let Some(old_tun) = old_tun {
                let suppressed = old_tun.take_suppressed_routes();
                if !suppressed.is_empty() {
                    *self.blocked_routes.lock() = suppressed;
                }
                // SEC-A-04 (Android): establish the replacement TUN first
                // (system-level replace is atomic) and only then close
                // the blocked fd — closing first would drop every route
                // to the physical network for the establish latency.
                // If pre-establish fails, keep the blocked handle draining
                // instead of opening the physical window.
                #[cfg(target_os = "android")]
                if cfg.tun_mode && !crate::tun::pre_establish_tun().await {
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Network,
                        "blocked handover: replacement TUN could not be established yet; keeping the blocked adapter draining",
                    );
                    let mut slot = self.blocked_tun.lock();
                    if slot.is_none() {
                        *slot = Some(old_tun);
                    }
                    drop(slot);
                } else {
                    old_tun.close().await;
                }
                #[cfg(not(target_os = "android"))]
                old_tun.close().await;
            }
            *self.session.lock() = Some(session.clone());
            self.dialer.note_session_published();
            // Let a self-inflicted packet-forwarder death (Android pump
            // EOF, Windows IP-stack stop) transition the engine out of
            // Connected instead of blackholing silently (REL-W-03).
            crate::tun::set_tunnel_lost_hook(std::sync::Arc::downgrade(self));
            // REL-W-09: race TUN start against cancel — its netsh/route
            // sequence has no internal deadline and must not outlive a
            // user cancel by tens of seconds.
            let tun_result = tokio::select! {
                _ = cancel_rx.changed() => Err("cancelled".to_string()),
                r = crate::tun::start_tun(
                    self.dialer.clone(),
                    self.stats.clone(),
                    edge.ips.clone(),
                    cfg.kill_switch,
                    &cfg.doh_endpoint,
                ) => r,
            };
            match tun_result {
                Ok(h) => {
                    // Android: the TUN just came up; protect() before it
                    // existed does not stick, so re-protect the edge socket.
                    session.protect_edge_socket();
                    Some(h)
                }
                Err(e) => {
                    // Tear down listeners before failing the connect.
                    if let Some(s) = socks.take() {
                        s.close().await;
                    }
                    if let Some(h) = http.take() {
                        h.close().await;
                    }
                    let mut current = self.session.lock();
                    if current
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &session))
                    {
                        *current = None;
                    }
                    return Err(if e == "cancelled" {
                        e
                    } else {
                        format!("TUN mode: {e}")
                    });
                }
            }
        } else {
            None
        };

        let socks_addr = socks
            .as_ref()
            .and_then(|s| s.addr().ok())
            .map(|a| a.to_string())
            .unwrap_or_default();
        let http_addr = http
            .as_ref()
            .and_then(|h| h.addr().ok())
            .map(|a| a.to_string())
            .unwrap_or_default();
        if let Some(s) = socks.as_mut() {
            s.start();
        }
        if let Some(h) = http.as_mut() {
            h.start();
        }

        if !session.is_alive() {
            if let Some(s) = socks.take() {
                s.close().await;
            }
            if let Some(h) = http.take() {
                h.close().await;
            }
            if let Some(tun) = tun_handle.take() {
                tun.close().await;
            }
            let mut current = self.session.lock();
            if current
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &session))
            {
                *current = None;
            }
            return Err("the VPN edge connection closed during setup".to_string());
        }
        let connected_at = chrono::Utc::now().to_rfc3339();
        let expires = pass.expires_at().to_rfc3339();
        // Seed the allowance anchor: the lower of Guardian's figure and the
        // saved estimate from a previous session in the same period.
        let hint = cfg
            .quota_left_hint
            .filter(|_| quota_hint_current(cfg.quota_hint_at.as_deref(), &pass.quota_reset));
        let effective_left = self.anchor_quota(tod_core::parse_quota(&pass.quota_left), hint);
        // Previous generations' slots, taken out at publication so they can
        // be closed below instead of being overwritten (and leaked) while
        // their accept tasks keep the old ports bound.
        let mut old_socks: Option<SocksServer> = None;
        let mut old_http: Option<HttpProxyServer> = None;
        let mut old_tun_slot: Option<crate::tun::TunHandle> = None;
        let published = {
            // Cancel and publication are serialized by the generation lock.
            // A cancelled attempt can therefore never overwrite a newer
            // session with `Connected` after the user pressed Cancel.
            let generation = self.generation.lock();
            let mut status = self.status.lock();
            if *generation != gen || *cancel_rx.borrow() {
                false
            } else {
                *self.session.lock() = Some(session.clone());
                self.dialer.note_session_published();
                old_socks = self.socks.lock().take();
                *self.socks.lock() = socks.take();
                old_http = self.http.lock().take();
                *self.http.lock() = http.take();
                *self.listeners_gen.lock() = gen;
                old_tun_slot = self.tun.lock().take();
                *self.tun.lock() = tun_handle.take();
                status.state = ConnState::Connected;
                status.error = None;
                status.location = Some(location.clone());
                status.socks_addr = Some(socks_addr.clone());
                status.http_addr = Some(http_addr.clone());
                status.expires_at = Some(expires.clone());
                status.connected_at = Some(connected_at);
                status.quota_max = Some(tod_core::parse_quota(&pass.quota_max));
                status.quota_left = Some(effective_left);
                status.quota_unlimited = pass.quota_unlimited;
                status.quota_reset = if pass.quota_reset.is_empty() {
                    None
                } else {
                    Some(pass.quota_reset.clone())
                };
                status.transport = Some("h2".to_string());
                status.mode = Some(if cfg.tun_mode {
                    "tun".to_string()
                } else {
                    "proxy".to_string()
                });
                clear_stale_exit_fields(&mut status);
                status.kill_switch = Some(cfg.kill_switch);
                status.phase = None;
                status.unprotected = false;
                status.reconnecting = false;
                status.connecting_since = None;
                status.verifying = cfg.verify_exit;
                true
            }
        };
        if !published {
            if let Some(socks) = socks.take() {
                socks.close().await;
            }
            if let Some(http) = http.take() {
                http.close().await;
            }
            if let Some(tun) = tun_handle.take() {
                tun.close().await;
            }
            let mut current = self.session.lock();
            if current
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &session))
            {
                *current = None;
            }
            return Err("cancelled".to_string());
        }
        // Close the previous generation's resources that publication just
        // replaced (a cancel during a rebuild can leave them live).
        if let Some(old) = old_socks.take() {
            old.close().await;
        }
        if let Some(old) = old_http.take() {
            old.close().await;
        }
        if let Some(old) = old_tun_slot.take() {
            old.close().await;
        }
        // A successful connection ends any kill-switch block held from a
        // previous failure. TUN mode does not use the system proxy, so clear
        // one left pointing at dead local listeners when switching modes.
        // The same applies in proxy mode when the system proxy was turned
        // off: a stale proxy pointing at the old listeners must not survive.
        if self.proxy_owned() && (cfg.tun_mode || !cfg.set_system_proxy) {
            self.sysproxy.lock().restore();
            self.set_proxy_owned(false);
        }
        self.release_kill_switch().await;
        // TUN mode sinkholes IPv6 (metric-1 ::/0 into the adapter, refused
        // locally). The UI warns only when that could not be installed
        // while a physical adapter holds a global IPv6 address — see
        // `TunHandle::ipv6_unprotected`.
        #[cfg(target_os = "windows")]
        let ipv6_unprotected = cfg.tun_mode
            && self
                .tun
                .lock()
                .as_ref()
                .map(|tun| tun.ipv6_unprotected())
                .unwrap_or(false);
        #[cfg(not(target_os = "windows"))]
        let ipv6_unprotected = false;
        self.update_status(|st| st.ipv6_unprotected = ipv6_unprotected);

        tod_core::log::info_at(
            tod_core::log::Layer::Application,
            format!(
                "session={gen} connected mode={} socks={} http={} edge={} expires={} verify_exit={}",
                if cfg.tun_mode { "tun" } else { "proxy" },
                socks_addr,
                http_addr,
                edge.host,
                expires,
                cfg.verify_exit
            ),
        );
        // Remember the configuration so a closed upstream session can be
        // replaced without asking the user to connect again.
        *self.last_config.lock() = Some(cfg.clone());
        // Retain as the intended config for auto-retry after an
        // edge-failure teardown (REL-W-02); cleared on disconnect or a
        // fresh user connect.
        *self.intended_config.lock() = Some(cfg.clone());
        if let Ok(h) = tokio::runtime::Handle::try_current() {
            *self.runtime.lock() = Some(h);
        }
        // REL-A-01: persist across process death (Android boot honours it).
        #[cfg(target_os = "android")]
        write_intended_marker(cfg.kill_switch);
        *self.last_pass.lock() = Some(pass.clone());
        self.rapid_deaths.store(0, Ordering::Relaxed);
        self.watch_session(gen, session.clone());
        self.spawn_pass_renewal(
            gen,
            pass.clone(),
            cfg.auth.access_token.clone(),
            cfg.tun_mode,
        );

        // System proxy (proxy mode only; TUN captures at L3 instead). Keep
        // the generation lock while applying it so a concurrent disconnect
        // cannot restore the old proxy and then have this stale attempt
        // enable it again afterwards.
        let mut proxy_apply_error: Option<String> = None;
        if !cfg.tun_mode && cfg!(target_os = "windows") {
            if !cfg.set_system_proxy {
                // REL-W-05: kill switch in Windows proxy mode without the
                // system proxy is hollow for every proxy-aware app.
                if cfg.kill_switch {
                    proxy_apply_error =
                        Some("kill switch requires the system proxy in proxy mode".to_string());
                }
            } else {
                let generation = self.generation.lock();
                if *generation != gen {
                    return Ok(());
                }
                let http_port = self
                    .status
                    .lock()
                    .http_addr
                    .clone()
                    .and_then(|a| a.rsplit(':').next().map(|p| p.to_string()))
                    .and_then(|p| p.parse::<u16>().ok())
                    .unwrap_or(cfg.http_port);
                match self.sysproxy.lock().apply_with_bypass(
                    "127.0.0.1",
                    http_port,
                    &cfg.bypass_domains,
                ) {
                    Ok(()) => self.set_proxy_owned(true),
                    Err(e) => proxy_apply_error = Some(e.to_string()),
                }
            }
        }
        if let Some(e) = proxy_apply_error {
            tod_core::log::error_at(
                tod_core::log::Layer::Platform,
                format!("setting system proxy failed: {e}"),
            );
            // REL-W-05: with the kill switch on, a failed (or disabled)
            // system-proxy apply must fail the connect closed — Error +
            // blocked, listeners stopped — never Connected with an error
            // string while proxy-aware apps leak direct (mirrors TUN
            // mode's hard refusals). Without the kill switch this stays a
            // logged warning and the local proxies still serve manually
            // configured apps.
            if cfg.kill_switch {
                let message = "the system proxy could not be set; traffic is blocked (kill switch)";
                self.teardown_after_edge_failure(gen, &session, message)
                    .await;
                return Err(message.to_string());
            }
        }

        // Exit verification runs in the background so it never delays the
        // usable proxy listeners. The probe must travel through the live
        // local HTTP proxy: a direct request would report the machine's own
        // ISP address while the UI claimed the tunnel was protected.
        self.spawn_exit_verification(gen, cfg.verify_exit);
        Ok(())
    }

    /// Probe the tunnel's exit address through the local HTTP proxy and
    /// publish the result for `gen`. A probe that finishes after the tunnel
    /// was replaced must not overwrite the newer status.
    fn spawn_exit_verification(self: &Arc<Self>, gen: u64, verify: bool) {
        // CQ-W-11(b): a superseded probe is aborted, never left to write
        // (its gen guard also covers this, belt and braces).
        Self::stop_task(&self.exit_verify);
        if !verify {
            self.update_status(|st| {
                st.verifying = false;
                st.exit_error = None;
            });
            return;
        }
        let eng = self.clone();
        let proxy_addr = self.status.lock().http_addr.clone().unwrap_or_default();
        // Windows TUN mode: probe directly (no local proxy) so the check
        // exercises the real OS routing/DNS path through the adapter —
        // the proxy probe only proves the MASQUE session. On Android our
        // process is excluded from the TUN, so a direct probe would show
        // the physical exit; keep the (skipped) proxy path there.
        let tun_mode = self.last_config.lock().as_ref().is_some_and(|c| c.tun_mode);
        let use_direct = cfg!(target_os = "windows") && tun_mode;
        if proxy_addr.is_empty() && !use_direct {
            // Android TUN mode runs no local HTTP proxy, so there is nothing
            // to probe through: skip cleanly instead of recording a spurious
            // "local HTTP proxy is not available" exit_error on every connect.
            self.update_status(|st| {
                st.verifying = false;
                st.exit_error = None;
            });
            tod_core::log::debug_at(
                tod_core::log::Layer::Network,
                "exit verification skipped: no local HTTP proxy (TUN mode)",
            );
            return;
        }
        let handle = tokio::spawn(async move {
            // Retry briefly while Windows finishes settling new TUN routes
            // and the DoH relay answers its first query (a single probe at
            // 500ms often races route churn and sticks the UI on "failed").
            let delays_ms = [500_u64, 2000, 4000];
            let mut result = Err("exit verification did not run".to_string());
            for (idx, delay) in delays_ms.iter().enumerate() {
                tokio::time::sleep(Duration::from_millis(*delay)).await;
                if *eng.generation.lock() != gen {
                    return;
                }
                result = if use_direct {
                    verify_exit_direct().await
                } else {
                    verify_exit_through_proxy(&proxy_addr).await
                };
                if result.is_ok() || idx + 1 == delays_ms.len() {
                    break;
                }
                tod_core::log::debug_at(
                    tod_core::log::Layer::Network,
                    format!(
                        "exit verification attempt {} failed (retrying): {}",
                        idx + 1,
                        result.as_ref().unwrap_err()
                    ),
                );
            }
            // Generation-guarded below: if the tunnel was disconnected or
            // replaced while the probe was in flight, its answer belongs to
            // an old session and must not overwrite the current status.
            match result {
                Ok((ip, country, ms)) => {
                    eng.update_status_if_gen(gen, |st| {
                        st.exit_ip = Some(ip.clone());
                        st.exit_country = country;
                        st.exit_latency_ms = ms;
                        st.exit_error = None;
                        st.verifying = false;
                    });
                    // SEC-W-08: keep the verified exit IP out of default-level
                    // logs; emit the full IP only when verbose logging is on.
                    let logged_ip = if tod_core::log::is_verbose() {
                        ip.as_str()
                    } else {
                        "<redacted>"
                    };
                    tod_core::log::info_at(
                        tod_core::log::Layer::Network,
                        match ms {
                            Some(ms) => format!(
                                "exit verified through the tunnel: {logged_ip} (exit_check_ms={ms})"
                            ),
                            None => format!("exit verified through the tunnel: {logged_ip}"),
                        },
                    );
                }
                Err(e) => {
                    eng.update_status_if_gen(gen, |st| {
                        st.exit_ip = None;
                        st.exit_country = None;
                        st.exit_latency_ms = None;
                        st.exit_error = Some(e.clone());
                        st.verifying = false;
                    });
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Network,
                        format!("exit verification through the tunnel failed: {e}"),
                    );
                }
            }
        });
        Self::replace_task(&self.exit_verify, handle.abort_handle());
    }

    /// Watch the exact HTTP/2 session that was published for this
    /// generation. A stale session can finish after a replacement connect;
    /// the pointer and generation checks ensure it cannot tear down the
    /// newer connection.
    fn watch_session(self: &Arc<Self>, gen: u64, session: Arc<MasqueSession>) {
        // CQ-W-11(b): abort-before-spawn for the previous session's watcher.
        Self::stop_task(&self.session_watch);
        let mut dead = session.dead_receiver();
        let engine = self.clone();
        let born = std::time::Instant::now();
        let handle = tokio::spawn(async move {
            loop {
                if *dead.borrow_and_update() {
                    break;
                }
                if dead.changed().await.is_err() {
                    break;
                }
            }
            engine
                .handle_session_death(gen, session, born.elapsed())
                .await;
        });
        Self::replace_task(&self.session_watch, handle.abort_handle());
    }

    async fn handle_session_death(
        self: &Arc<Self>,
        gen: u64,
        session: Arc<MasqueSession>,
        lived: Duration,
    ) {
        // Confirm this is still the session this generation published. A
        // stale session that finishes after a replacement connect must not
        // touch the newer connection.
        let matches = {
            // Keep the lock order used everywhere else (generation, then
            // session) so a concurrent connect/disconnect cannot deadlock.
            let generation = self.generation.lock();
            let current = self.session.lock();
            *generation == gen
                && current
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &session))
        };
        if !matches {
            return;
        }

        // A refused pass is not an idle close: the socket is fine, the token
        // is not. Drop it so the replacement asks Guardian for a new pass
        // instead of dialling the edge with the one it just rejected.
        if session.pass_rejected() {
            *self.last_pass.lock() = None;
            tod_core::log::warn_at(
                tod_core::log::Layer::Session,
                format!(
                    "session={gen} the edge refused the proxy pass; requesting a new one for the replacement"
                ),
            );
        }

        // A replacement that dies within seconds means the edge is refusing
        // this client rather than closing an idle connection. Retrying such a
        // session forever would only flap the UI, so give up after a few.
        let rapid_deaths = if lived < RAPID_DEATH_WINDOW {
            self.rapid_deaths.fetch_add(1, Ordering::Relaxed) + 1
        } else {
            self.rapid_deaths.store(0, Ordering::Relaxed);
            0
        };
        if rapid_deaths > MAX_RAPID_DEATHS {
            tod_core::log::error_at(
                tod_core::log::Layer::Session,
                format!(
                    "session={gen} replacements keep dying within {}s; giving up after {rapid_deaths} attempts",
                    RAPID_DEATH_WINDOW.as_secs()
                ),
            );
            self.teardown_after_edge_failure(
                gen,
                &session,
                "the VPN edge keeps rejecting the connection",
            )
            .await;
            return;
        }

        // The edge closes an idle HTTP/2 connection after a few minutes even
        // when the peer answers protocol PINGs. Replacing the upstream is far
        // better than claiming the tunnel failed: the listeners, TUN adapter
        // and system proxy are all still valid, and the user did nothing
        // wrong.
        tod_core::log::warn_at(
            tod_core::log::Layer::Session,
            format!(
                "session={gen} upstream edge closed after {}s; replacing the upstream session",
                lived.as_secs()
            ),
        );
        // Generation-guarded: a disconnect that landed after the matches
        // check above must not be overwritten back to Connecting.
        self.update_status_if_gen(gen, |status| {
            status.state = ConnState::Connecting;
            status.error = None;
            clear_stale_exit_fields(status);
            // UX-W-04: distinguish a rebuild from a first connect, with
            // its own elapsed clock.
            status.reconnecting = true;
            status.connecting_since = Some(chrono::Utc::now().to_rfc3339());
            status.phase = Some("dialing".to_string());
        });
        #[cfg(target_os = "android")]
        crate::tun::notify_connecting();
        // Release the dead socket before dialing so the edge (or a local
        // resolver proxy) does not see two live connections for this client.
        session.close();
        // Take the dead session out of the dialer first so new tunnels fail
        // instead of parking on a connection that will never answer.
        {
            let mut current = self.session.lock();
            if current
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, &session))
            {
                *current = None;
            }
        }
        if self.rebuild_session(gen).await {
            return;
        }

        // REL-W-10: surface the real Guardian reason (quota/rate-limit/
        // token) when the rebuild died on one, not a generic edge text.
        let failure_message = self
            .last_guardian_error
            .lock()
            .take()
            .unwrap_or_else(|| "the VPN edge connection closed".to_string());
        self.teardown_after_edge_failure(gen, &session, &failure_message)
            .await;
    }

    /// Invalidate this generation so late probes and stale tasks cannot touch
    /// whatever comes next, then stop every local tunnel resource and report
    /// the failure. A disconnect or a newer connect that landed while the
    /// replacement was in flight always wins.
    async fn teardown_after_edge_failure(
        self: &Arc<Self>,
        gen: u64,
        session: &Arc<MasqueSession>,
        message: &str,
    ) {
        // The generation this teardown owns after invalidating `gen`; status
        // writes below are guarded by it so a disconnect landing mid-
        // teardown is not overwritten with Error/blocked.
        let new_gen = {
            let mut generation = self.generation.lock();
            let mut current = self.session.lock();
            if *generation != gen
                || current
                    .as_ref()
                    .is_some_and(|current| !Arc::ptr_eq(current, session))
            {
                return;
            }
            *generation += 1;
            let new_gen = *generation;
            *current = None;
            new_gen
        };
        // REL-W-12: honour the live preference, not just the snapshot.
        let kill_switch = self.effective_kill_switch();
        self.update_status_if_gen(new_gen, |status| {
            status.state = ConnState::Error;
            status.error = Some(if kill_switch {
                format!("{message}; traffic is blocked (kill switch)")
            } else {
                message.to_string()
            });
            status.verifying = false;
            status.phase = None;
            status.unprotected = false;
            status.reconnecting = false;
            status.connecting_since = None;
        });
        tod_core::log::error_at(
            tod_core::log::Layer::Session,
            format!("session={gen} local tunnel resources stopped: {message}"),
        );

        // Abort the upstream first so pending and established streams fail
        // promptly, then remove the local listeners.
        session.close();
        let tun = self.tun.lock().take();
        if let Some(tun) = tun {
            if kill_switch {
                // Keep the adapter, its address and its routes, but stop
                // forwarding: packets are dropped, never sent direct.
                self.dialer.set_blocked(true);
                tun.stop_forwarding();
                *self.blocked_tun.lock() = Some(tun);
                self.update_status_if_gen(new_gen, |st| st.blocked = true);
                tod_core::log::error_at(
                    tod_core::log::Layer::Session,
                    "kill switch: TUN routes stay up but traffic is blocked until reconnect or disconnect",
                );
            } else {
                tun.close().await;
            }
        }
        self.teardown_listeners(gen).await;
        if !kill_switch {
            self.sysproxy.lock().restore();
            self.set_proxy_owned(false);
        } else if !self.tun.lock().is_some() && !self.blocked_tun.lock().is_some() {
            // Proxy mode: leave the system proxy pointing at the dead local
            // listeners so proxy-aware apps cannot silently go direct.
            self.dialer.set_blocked(true);
            self.update_status_if_gen(new_gen, |st| st.blocked = true);
            tod_core::log::error_at(
                tod_core::log::Layer::Session,
                "kill switch: the system proxy is left pointing at the stopped local proxy",
            );
        }
        self.last_config.lock().take();
        self.last_pass.lock().take();
        self.stop_pass_renewal();
        self.stats.reset();
        *self.quota_anchor.lock() = None;
        // REL-W-02: the intended config survives this teardown; let the
        // bounded retry loop bring the tunnel back when the network does.
        self.maybe_spawn_intended_retry();
        #[cfg(target_os = "android")]
        self.notify_tunnel_closed();
    }

    /// Replace the upstream edge connection for a live `gen`, keeping the
    /// SOCKS/HTTP listeners, TUN adapter and system proxy untouched. Returns
    /// false when no replacement could be opened within [`REBUILD_BUDGET`],
    /// so the caller can tear everything down and report the failure.
    async fn rebuild_session(self: &Arc<Self>, gen: u64) -> bool {
        let Some(cfg) = self.last_config.lock().clone() else {
            return false;
        };
        let Some(location) = cfg.location.clone() else {
            return false;
        };
        if location.host.is_empty() {
            return false;
        }
        // Egress-timeout rotation: this rebuild goes to a different edge.
        // The alternate is only persisted as the live location once it has
        // actually connected (below); until then the previous location stays
        // stored and is the first fallback after 2 failed attempts, followed
        // by the remaining alternates — never burn the whole budget on one
        // unreachable host.
        let mut fallbacks: std::collections::VecDeque<Location> =
            rebuild_fallbacks_for(&cfg, &location);
        let mut location = match self.next_rebuild_location.lock().take() {
            Some(alternate)
                if alternate.host != location.host
                    && (!cfg.country_pinned
                        || alternate
                            .country_code
                            .eq_ignore_ascii_case(&location.country_code)) =>
            {
                fallbacks.push_front(location.clone());
                alternate
            }
            _ => location,
        };
        let mut attempts_on_location = 0u32;

        // Re-use the pass of the live connection while it still has time
        // left. The pass is valid for about ten minutes and the edge closes
        // an idle connection long before that, so the normal rebuild needs
        // no Guardian round trip at all. That also keeps the rebuild working
        // when Guardian is briefly unreachable or the request would have to
        // travel through the connection being replaced.
        let mut pass =
            self.last_pass.lock().clone().filter(|pass| {
                pass.expires_at() > chrono::Utc::now() + chrono::Duration::seconds(20)
            });

        // REL-W-10: stale terminal failures from an earlier episode must
        // not fail this rebuild fast.
        self.last_guardian_error.lock().take();
        // REL-W-01: a rebuild that needs a fresh pass must fetch it from
        // Guardian while the old session is dead — and in Windows TUN mode
        // that fetch would be captured by the (still installed) adapter's
        // default route into a forwarder with no live session, deadlocking
        // the rebuild until manual reconnect. Pin the control-plane hosts
        // to the physical gateway for the whole rebuild (warmed cache from
        // connect time makes this work while DNS is captured). The guard
        // drops on every return path below.
        #[cfg(target_os = "windows")]
        let _control_pins = if cfg.tun_mode {
            pin_control_plane_hosts().await
        } else {
            HostPins::empty()
        };

        let mut budget_end = std::time::Instant::now() + REBUILD_BUDGET;
        let mut delay = REBUILD_FIRST_DELAY;
        let mut attempt = 0u32;
        loop {
            // Offline (OS reports no default network): pause instead of
            // burning the rebuild budget; the budget end is pushed out by
            // the paused time so reconnect resumes with a fresh-ish budget
            // when connectivity returns.
            // PLT-A-01/REL-A-03 self-heal: a stale `false` (missed callback,
            // OEM VALIDATED lag) must not park the rebuild forever — after
            // a bounded pause, try dialing anyway with a fresh budget.
            let pause_started = std::time::Instant::now();
            while !self.network_available.load(Ordering::Relaxed) {
                if *self.generation.lock() != gen {
                    return false;
                }
                if pause_started.elapsed() > Duration::from_secs(300) {
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Session,
                        format!(
                            "session={gen} network unavailable for over 5m; trying to dial anyway (stale availability?)"
                        ),
                    );
                    self.network_available.store(true, Ordering::Relaxed);
                    budget_end = std::time::Instant::now() + REBUILD_BUDGET;
                    break;
                }
                // Backstop (REL-W-02): re-derive availability from the raw
                // physical route in case the OS watcher missed the change
                // that brought the network back.
                #[cfg(target_os = "windows")]
                {
                    let available = crate::tun::netcfg::has_physical_default_route(
                        crate::tun::netcfg::ADAPTER_NAME,
                    );
                    self.network_available.store(available, Ordering::Relaxed);
                    if available {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
                budget_end += Duration::from_millis(250);
            }
            // The edge needs a moment before it accepts a replacement; a
            // dial fired the instant the old socket died is answered with an
            // immediate TLS EOF. Back off exponentially inside the budget.
            // REL-W-15: jitter the delay ±20% (lockstep retries against a sick
            // edge), wait it in slices checking the generation + deadline
            // (cancel-selective), and cap it to the remaining budget so the
            // sleep itself can never overrun.
            if rebuild_remaining(budget_end) < REBUILD_MIN_ATTEMPT_REMAINING {
                break;
            }
            let seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0)
                ^ (attempt as u64).wrapping_mul(0x9e37_79b9);
            let sleep_for = jittered_rebuild_delay(delay, seed).min(rebuild_remaining(budget_end));
            let sleep_started = std::time::Instant::now();
            while sleep_started.elapsed() < sleep_for {
                if *self.generation.lock() != gen {
                    return false;
                }
                if rebuild_remaining(budget_end) < REBUILD_MIN_ATTEMPT_REMAINING {
                    break;
                }
                let slice = REBUILD_SLEEP_SLICE
                    .min(sleep_for.saturating_sub(sleep_started.elapsed()))
                    .min(rebuild_remaining(budget_end));
                if slice.is_zero() {
                    break;
                }
                tokio::time::sleep(slice).await;
            }
            if *self.generation.lock() != gen {
                return false;
            }
            // Check the deadline before dialling (REL-W-15): the previous
            // loop only checked after each attempt, so one 15 s refresh +
            // 20 s dial could overrun the 60 s budget by ~35 s. Each phase
            // inside dial_edge is now capped to the remaining budget too.
            if rebuild_remaining(budget_end) < REBUILD_MIN_ATTEMPT_REMAINING {
                break;
            }
            attempt += 1;
            match self
                .dial_edge(gen, &cfg, &location, &mut pass, budget_end)
                .await
            {
                Ok(session) => {
                    let session = Arc::new(session);
                    // Publish the replacement under the generation lock: a
                    // disconnect that landed while the dial was in flight
                    // must win.
                    let published = {
                        let generation = self.generation.lock();
                        if *generation != gen {
                            false
                        } else {
                            *self.session.lock() = Some(session.clone());
                            self.dialer.note_session_published();
                            true
                        }
                    };
                    if !published {
                        session.close();
                        return false;
                    }
                    let Some(pass) = pass.clone() else {
                        // Unreachable today (dial_edge only succeeds with a
                        // pass), but never strand the published slot.
                        session.close();
                        let mut current = self.session.lock();
                        if current
                            .as_ref()
                            .is_some_and(|current| Arc::ptr_eq(current, &session))
                        {
                            *current = None;
                        }
                        return false;
                    };

                    if *self.generation.lock() != gen {
                        return false;
                    }
                    *self.last_pass.lock() = Some(pass.clone());
                    // Persist the new location only when it is allowed (either
                    // Auto-select or same country). A pinned country choice is
                    // never overwritten with a different country.
                    {
                        let mut stored = self.last_config.lock();
                        let differs = stored
                            .as_ref()
                            .and_then(|c| c.location.as_ref())
                            .is_some_and(|prev| {
                                prev.host != location.host
                                    && (!cfg.country_pinned
                                        || prev
                                            .country_code
                                            .eq_ignore_ascii_case(&location.country_code))
                            });
                        if differs {
                            if let Some(stored_cfg) = stored.as_mut() {
                                if let Some(previous) =
                                    stored_cfg.location.replace(location.clone())
                                {
                                    if !previous
                                        .country_code
                                        .eq_ignore_ascii_case(&location.country_code)
                                    {
                                        self.dialer.record(
                                            "rotated",
                                            0,
                                            &location.host,
                                            &format!(
                                                "Auto-select switched from {} to {} after repeated failures",
                                                previous.country_name, location.country_name
                                            ),
                                        );
                                    }
                                    stored_cfg.alternate_locations.push(previous);
                                }
                            }
                        }
                    }
                    // Keep the retained intended config in step with the
                    // persisted live location (rotation may have changed it).
                    *self.intended_config.lock() = self.last_config.lock().clone();
                    self.last_guardian_error.lock().take();
                    #[cfg(target_os = "android")]
                    write_intended_marker(cfg.kill_switch);
                    let effective_left =
                        self.anchor_quota(tod_core::parse_quota(&pass.quota_left), None);
                    let applied = self.update_status_if_gen(gen, |status| {
                        status.state = ConnState::Connected;
                        status.location = Some(location.clone());
                        status.error = None;
                        clear_stale_exit_fields(status);
                        status.kill_switch = Some(cfg.kill_switch);
                        status.phase = None;
                        status.unprotected = false;
                        status.reconnecting = false;
                        status.connecting_since = None;
                        status.expires_at = Some(pass.expires_at().to_rfc3339());
                        status.quota_max = Some(tod_core::parse_quota(&pass.quota_max));
                        status.quota_left = Some(effective_left);
                        status.quota_unlimited = pass.quota_unlimited;
                        status.quota_reset = if pass.quota_reset.is_empty() {
                            None
                        } else {
                            Some(pass.quota_reset.clone())
                        };
                        status.verifying = cfg.verify_exit;
                    });
                    if !applied {
                        // Disconnected or superseded while publishing: the
                        // replacement must not outlive its generation.
                        session.close();
                        let mut current = self.session.lock();
                        if current
                            .as_ref()
                            .is_some_and(|current| Arc::ptr_eq(current, &session))
                        {
                            *current = None;
                        }
                        return false;
                    }
                    tod_core::log::info_at(
                        tod_core::log::Layer::Session,
                        format!(
                            "session={gen} upstream edge replaced host={} attempts={attempt} expires={}",
                            location.host,
                            pass.expires_at().to_rfc3339()
                        ),
                    );
                    session.protect_edge_socket();
                    self.watch_session(gen, session);
                    // Renew the pass before it runs out so the next
                    // replacement never has to depend on Guardian at the
                    // worst possible moment.
                    self.spawn_pass_renewal(gen, pass, cfg.auth.access_token.clone(), cfg.tun_mode);
                    // The exit address can change with a new upstream.
                    self.spawn_exit_verification(gen, cfg.verify_exit);
                    // Proactively re-warm the DoH pool over the newly
                    // published session so the first DNS query does not pay
                    // a cold/stale connection delay.
                    #[cfg(any(target_os = "windows", target_os = "android"))]
                    crate::tun::dns::warm_active();
                    return true;
                }
                Err(error) => {
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Session,
                        format!(
                            "session={gen} upstream replacement attempt={attempt} failed: {error}"
                        ),
                    );
                    // REL-W-10: a terminal Guardian failure (quota/token/
                    // rate-limit) will not heal by cycling edges — fail
                    // fast with that reason instead of burning the budget.
                    if self.last_guardian_error.lock().is_some() {
                        tod_core::log::error_at(
                            tod_core::log::Layer::Session,
                            format!(
                                "session={gen} upstream replacement stopping on a Guardian pass failure instead of cycling edges"
                            ),
                        );
                        break;
                    }
                    attempts_on_location += 1;
                    let next = if attempts_on_location >= 2 {
                        fallbacks.pop_front()
                    } else {
                        None
                    };
                    if let Some(next) = next.filter(|next| next.host != location.host) {
                        tod_core::log::warn_at(
                            tod_core::log::Layer::Session,
                            format!(
                                "session={gen} upstream replacement switching from {} to {} after {attempts_on_location} failures",
                                location.host, next.host
                            ),
                        );
                        location = next;
                        attempts_on_location = 0;
                    }
                }
            }
            if rebuild_remaining(budget_end) < REBUILD_MIN_ATTEMPT_REMAINING {
                break;
            }
            delay = (delay * 2).min(REBUILD_MAX_DELAY);
        }

        tod_core::log::error_at(
            tod_core::log::Layer::Session,
            format!("session={gen} upstream replacement gave up after {attempt} attempts"),
        );
        false
    }

    /// Obtain a usable proxy pass and dial the edge once. A still-valid pass
    /// is reused without a Guardian round trip; when Guardian cannot be
    /// reached, the tunnel keeps working with the pass it already has
    /// instead of dropping the whole connection.
    async fn dial_edge(
        &self,
        gen: u64,
        cfg: &ConnectConfig,
        location: &Location,
        pass: &mut Option<tod_auth::ProxyPassInfo>,
        deadline: std::time::Instant,
    ) -> Result<MasqueSession, String> {
        // REL-W-15: every phase of this attempt is capped to the remaining
        // rebuild budget, so the attempt ends by `deadline` (+ epsilon)
        // instead of overrunning it by a full refresh+dial timeout.
        if rebuild_remaining(deadline) < REBUILD_MIN_ATTEMPT_REMAINING {
            return Err("rebuild budget exhausted before dialling".to_string());
        }
        // Refresh while there is still a comfortable margin, so a slow
        // control plane never leaves a dial with an expired token.
        let needs_refresh = pass.as_ref().is_none_or(|pass| {
            // Mirrors the Go controller's `proxyPassRebuildMargin`: a pass
            // this close to expiry would be refused moments after the new
            // session is up, so try Guardian first.
            pass.expires_at() <= chrono::Utc::now() + chrono::Duration::seconds(60)
        });
        if needs_refresh {
            let mut access_token = self
                .last_config
                .lock()
                .as_ref()
                .map(|c| c.auth.access_token.clone())
                .unwrap_or_else(|| cfg.auth.access_token.clone());
            let mut refreshed_auth = false;
            loop {
                match tokio::time::timeout(
                    cap_phase_timeout(Duration::from_secs(15), rebuild_remaining(deadline)),
                    fetch_pass_with_retry_detailed(&access_token),
                )
                .await
                {
                    Ok(Ok(fresh)) => {
                        if *self.generation.lock() == gen {
                            *self.last_pass.lock() = Some(fresh.clone());
                        }
                        *pass = Some(fresh);
                        break;
                    }
                    Ok(Err(error)) => {
                        if !refreshed_auth
                            && error.terminal
                            && error.message.contains("token invalid")
                        {
                            refreshed_auth = true;
                            if let Ok(Some(fresh_auth)) = tokio::time::timeout(
                                cap_phase_timeout(
                                    Duration::from_secs(10),
                                    rebuild_remaining(deadline),
                                ),
                                self.refresh_auth(),
                            )
                            .await
                            {
                                access_token = fresh_auth.access_token;
                                tod_core::log::info_at(
                                    tod_core::log::Layer::Security,
                                    "refreshed expired FxA access token during session rebuild",
                                );
                                continue;
                            }
                        }
                        tod_core::log::warn_at(
                            tod_core::log::Layer::Session,
                            format!("proxy pass refresh failed: {}", error.message),
                        );
                        // REL-W-10: remember terminal Guardian failures so the
                        // rebuild fails fast with the real reason instead of
                        // cycling edges on a quota/token problem.
                        if error.terminal {
                            *self.last_guardian_error.lock() = Some(error.message);
                        }
                        break;
                    }
                    Err(_) => {
                        tod_core::log::warn_at(
                            tod_core::log::Layer::Session,
                            "proxy pass refresh timed out".to_string(),
                        );
                        break;
                    }
                }
            }
        }

        let active = match pass.as_ref() {
            Some(active) => active,
            None => {
                return Err(self
                    .last_guardian_error
                    .lock()
                    .clone()
                    .unwrap_or_else(|| "no proxy pass available".to_string()));
            }
        };
        if active.expires_at() <= chrono::Utc::now() {
            return Err(self.last_guardian_error.lock().clone().unwrap_or_else(|| {
                "the proxy pass expired before the edge could be reached".to_string()
            }));
        }
        // Reuse pinned IPs for this edge host (rotation target first, then
        // the active edge's last resolved IPs) so a TUN rebuild does not
        // re-resolve through the dead tunnel's DNS relay and deadlock.
        #[allow(unused_mut)]
        let mut cached_ips = {
            let rot = self.next_rebuild_ips.lock();
            match rot.as_ref() {
                Some((host, ips)) if *host == location.host && !ips.is_empty() => Some(ips.clone()),
                _ => {
                    drop(rot);
                    let last = self.last_edge_ips.lock();
                    match last.as_ref() {
                        Some((host, ips)) if *host == location.host && !ips.is_empty() => {
                            Some(ips.clone())
                        }
                        _ => None,
                    }
                }
            }
        };
        // On Android our own process is excluded from the TUN
        // (addDisallowedApplication), so OS DNS always resolves via the
        // physical network: re-resolve instead of trusting IPs cached on a
        // previous network (Wi-Fi -> IPv6-only carrier would otherwise retry
        // unroutable literals for the whole rebuild budget). The cached IPs
        // remain as a fallback if resolution fails.
        let fallback_ips = cached_ips.clone();
        #[cfg(target_os = "android")]
        {
            cached_ips = None;
        }
        let edge = match cached_ips {
            Some(ips) => {
                let (host, port) = split_host_port(&location.host);
                crate::masque::EdgeAddr { host, port, ips }
            }
            None => match tokio::time::timeout(
                rebuild_remaining(deadline),
                crate::masque::normalize_proxy_url(&location.host),
            )
            .await
            {
                Ok(Ok(resolved)) => {
                    if !resolved.ips.is_empty() && *self.generation.lock() == gen {
                        *self.last_edge_ips.lock() =
                            Some((location.host.clone(), resolved.ips.clone()));
                    }
                    resolved
                }
                Ok(Err(e)) => match fallback_ips {
                    Some(ips) if !ips.is_empty() => {
                        let (host, port) = split_host_port(&location.host);
                        crate::masque::EdgeAddr { host, port, ips }
                    }
                    _ => return Err(format!("invalid edge address: {e}")),
                },
                // REL-W-15: normalize had its own 5 s lookup cap; the outer
                // timeout bounds it by whatever budget remains.
                Err(_) => match fallback_ips {
                    Some(ips) if !ips.is_empty() => {
                        let (host, port) = split_host_port(&location.host);
                        crate::masque::EdgeAddr { host, port, ips }
                    }
                    _ => {
                        return Err("rebuild budget exhausted while resolving the edge".to_string())
                    }
                },
            },
        };
        #[cfg(target_os = "windows")]
        let edge = {
            let mut edge = edge;
            // REL-W-14: a rebuild happens while the TUN sinkhole owns ::/0,
            // so racing cached IPv6 edge addresses only wastes dial attempts
            // into the adapter. Keep the IPv4 ones the OS can actually reach.
            edge.ips = sinkhole_compatible_edge_ips(edge.ips, self.tun_sinkhole_active());
            edge
        };
        let dial_timeout = cap_phase_timeout(Duration::from_secs(20), rebuild_remaining(deadline));
        if dial_timeout < REBUILD_MIN_ATTEMPT_REMAINING {
            return Err("rebuild budget exhausted before dialling".to_string());
        }
        match tokio::time::timeout(
            dial_timeout,
            dial_h2(&edge, &active.raw_token, dial_timeout),
        )
        .await
        {
            Ok(Ok(session)) => Ok(session),
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Err("edge dial timed out".to_string()),
        }
    }

    /// Refresh the proxy pass shortly before it expires and hand the new
    /// token to the live session. Runs for the whole life of the session,
    /// renewing repeatedly; stopping it would leave the session on a token
    /// the edge refuses once it expires.
    fn spawn_pass_renewal(
        self: &Arc<Self>,
        gen: u64,
        pass: tod_auth::ProxyPassInfo,
        access_token: String,
        tun_mode: bool,
    ) {
        #[cfg(not(target_os = "windows"))]
        let _ = tun_mode;
        // CQ-W-11(a): abort-before-spawn — the previous renewal task is
        // stopped before the new one starts, so the two never race a
        // Guardian fetch/update_token for the same generation.
        self.stop_pass_renewal();
        let engine = self.clone();
        let handle = tokio::spawn(async move {
            let mut access_token = access_token;
            let mut expires = pass.expires_at();
            // Renew two minutes before expiry, like the Go controller
            // (`proxyPassRenewLead`), then retry every 30 s until it works.
            let mut renew_at = next_renewal_at(expires, chrono::Utc::now());
            let mut expiry_warned = false;
            let mut last_renewal_error: Option<String> = None;
            loop {
                if *engine.generation.lock() != gen {
                    break;
                }
                // Sleep in bounded slices so a disconnect tears the task down
                // promptly instead of leaving a timer for minutes.
                while chrono::Utc::now() < renew_at {
                    let remaining = (renew_at - chrono::Utc::now())
                        .to_std()
                        .unwrap_or(Duration::from_secs(1));
                    tokio::time::sleep(remaining.min(Duration::from_secs(300))).await;
                    if *engine.generation.lock() != gen {
                        return;
                    }
                }
                if *engine.generation.lock() != gen {
                    break;
                }
                // Do not give up if the device slept past `expires + 120s`
                // (common under Android Doze): renewing only needs the FxA
                // access token, not the expired proxy pass. Fetching a fresh
                // pass on wake keeps the session alive without waiting for a
                // 401 from the edge.
                // REL-W-10: offline gate — do not burn Guardian attempts
                // (and deepen a rate limit) while the OS reports no
                // network; bounded so a stale/unvalidated availability flag
                // (e.g. Android captive-portal/filtered network) cannot
                // silently stall renewal until the pass expires.
                let offline_wait_started = std::time::Instant::now();
                while !engine.network_available.load(Ordering::Relaxed) {
                    if *engine.generation.lock() != gen {
                        return;
                    }
                    if offline_wait_started.elapsed() > Duration::from_secs(120) {
                        tod_core::log::warn_at(
                            tod_core::log::Layer::Session,
                            format!(
                                "session={gen} proxy pass renewal offline wait exceeded 120s; attempting renewal anyway"
                            ),
                        );
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                let late_secs = (chrono::Utc::now() - expires).num_seconds();
                if late_secs > 0 {
                    tod_core::log::info_at(
                        tod_core::log::Layer::Session,
                        format!(
                            "session={gen} proxy pass renewal waking late ({late_secs}s past expiry); refreshing now"
                        ),
                    );
                }
                // REL-W-01: while the live session is dead (its rebuild is
                // running, or the edge closed it), a Guardian fetch in
                // Windows TUN mode would be captured by the dead tunnel.
                // Pin control-plane hosts to the physical gateway for this
                // fetch only; a healthy live session keeps the private
                // in-tunnel path. Dropped at the end of this iteration.
                #[cfg(target_os = "windows")]
                let _control_pins = if tun_mode {
                    let session_live = engine
                        .session
                        .lock()
                        .as_ref()
                        .is_some_and(|session| session.is_alive());
                    if session_live {
                        HostPins::empty()
                    } else {
                        pin_control_plane_hosts().await
                    }
                } else {
                    HostPins::empty()
                };
                match tokio::time::timeout(
                    Duration::from_secs(15),
                    fetch_pass_with_retry_detailed(&access_token),
                )
                .await
                {
                    Ok(Ok(fresh)) => {
                        if *engine.generation.lock() != gen {
                            break;
                        }
                        *engine.last_pass.lock() = Some(fresh.clone());
                        let effective_left = if fresh.quota_unlimited {
                            // Clear anchor while unlimited so flipping back to
                            // metered later re-anchors cleanly from Guardian.
                            *engine.quota_anchor.lock() = None;
                            tod_core::parse_quota(&fresh.quota_left)
                        } else {
                            engine.anchor_quota(tod_core::parse_quota(&fresh.quota_left), None)
                        };
                        if !engine.update_status_if_gen(gen, |status| {
                            status.expires_at = Some(fresh.expires_at().to_rfc3339());
                            status.quota_max = Some(tod_core::parse_quota(&fresh.quota_max));
                            status.quota_left = Some(effective_left);
                            status.quota_unlimited = fresh.quota_unlimited;
                            status.quota_reset = if fresh.quota_reset.is_empty() {
                                None
                            } else {
                                Some(fresh.quota_reset.clone())
                            };
                        }) {
                            break;
                        }
                        // Renewing the stored pass is not enough: the live
                        // session keeps the bearer it was dialled with, so
                        // every CONNECT was answered 401 from the old expiry
                        // onwards while the UI showed the later one (Go's
                        // `adopt` calls `UpdateToken` on the running session).
                        let live = {
                            let generation = engine.generation.lock();
                            if *generation != gen {
                                break;
                            }
                            engine.session.lock().clone()
                        };
                        let retained = live.is_some_and(|session| {
                            session.is_alive()
                                && session.update_token(fresh.raw_token.clone()).is_ok()
                        });
                        tod_core::log::info_at(
                            tod_core::log::Layer::Session,
                            format!(
                                "session={gen} proxy pass renewed expires={}{}",
                                fresh.expires_at().to_rfc3339(),
                                if retained {
                                    " session=retained"
                                } else {
                                    " session=awaiting-replacement"
                                }
                            ),
                        );
                        // Keep renewing for the life of the session. A single
                        // renewal left the live session holding a pass that
                        // expired ~8 minutes later: the edge then answered 401
                        // to every new CONNECT and the replacement had to ask
                        // Guardian for a pass with the tunnel already dead.
                        expires = fresh.expires_at();
                        renew_at = next_renewal_at(expires, chrono::Utc::now());
                        if expiry_warned {
                            // REL-W-10: the pass is valid again — lift the
                            // expiry surfacing published below.
                            engine.update_status_if_gen(gen, |status| {
                                status.error = None;
                            });
                            last_renewal_error = None;
                        }
                        expiry_warned = false;
                    }
                    Ok(Err(error)) => {
                        // Refresh an expired FxA access token in place so
                        // long-lived sessions do not die on TokenInvalid.
                        if error.terminal && error.message.contains("token invalid") {
                            if let Some(fresh_auth) = engine.refresh_auth().await {
                                if fresh_auth.access_token != access_token {
                                    access_token = fresh_auth.access_token;
                                    tod_core::log::info_at(
                                        tod_core::log::Layer::Security,
                                        format!(
                                            "session={gen} refreshed expired FxA access token; retrying proxy pass renewal now"
                                        ),
                                    );
                                    renew_at = chrono::Utc::now();
                                    continue;
                                }
                            }
                        }
                        // REL-W-10: honour Retry-After (capped) instead of
                        // retrying every 30 s into a rate limit.
                        let delay = renewal_retry_delay(error.retry_after);
                        tod_core::log::warn_at(
                            tod_core::log::Layer::Session,
                            format!(
                                "session={gen} proxy pass renewal failed: {}; retrying in {}s",
                                error.message,
                                delay.as_secs()
                            ),
                        );
                        last_renewal_error = Some(error.message);
                        renew_at = chrono::Utc::now()
                            + chrono::Duration::from_std(delay)
                                .unwrap_or_else(|_| chrono::Duration::seconds(30));
                    }
                    Err(_) => {
                        tod_core::log::warn_at(
                            tod_core::log::Layer::Session,
                            format!("session={gen} proxy pass renewal timed out"),
                        );
                        renew_at = chrono::Utc::now() + chrono::Duration::seconds(30);
                    }
                }
                if !expiry_warned && chrono::Utc::now() >= expires {
                    expiry_warned = true;
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Session,
                        format!(
                            "session={gen} proxy pass expired without a successful renewal; the edge will refuse new flows until one lands"
                        ),
                    );
                    // REL-W-10: surface the real reason (quota/rate-limit/
                    // token) in status instead of log-only, so the UI's
                    // degraded path shows it while still Connected.
                    let message = last_renewal_error.clone().unwrap_or_else(|| {
                        "proxy pass expired without a successful renewal".to_string()
                    });
                    engine.update_status_if_gen(gen, |status| {
                        status.error = Some(message);
                    });
                }
            }
        });
        *self.pass_renewal.lock() = Some(handle.abort_handle());
    }

    /// Stop the background pass renewal (disconnect and hard failures).
    fn stop_pass_renewal(&self) {
        if let Some(handle) = self.pass_renewal.lock().take() {
            handle.abort();
        }
    }

    /// CQ-W-11: abort the previous task in `slot` BEFORE storing its
    /// replacement (abort-before-spawn ordering at the call sites), so two
    /// same-purpose tasks are never live together.
    fn replace_task(
        slot: &Mutex<Option<tokio::task::AbortHandle>>,
        handle: tokio::task::AbortHandle,
    ) {
        if let Some(previous) = slot.lock().take() {
            previous.abort();
        }
        *slot.lock() = Some(handle);
    }

    fn stop_task(slot: &Mutex<Option<tokio::task::AbortHandle>>) {
        if let Some(handle) = slot.lock().take() {
            handle.abort();
        }
    }

    /// CQ-W-11: abort every stored background task (disconnect path).
    fn stop_background_tasks(&self) {
        self.stop_pass_renewal();
        Self::stop_task(&self.session_watch);
        Self::stop_task(&self.exit_verify);
        Self::stop_task(&self.edge_rotation);
    }

    pub async fn disconnect(&self) {
        // REL-W-09: the generation that published the current listener
        // slots; scoped teardown below must not close a newer connect's.
        let (owner_gen, gen, session) = {
            let mut generation = self.generation.lock();
            let owner_gen = *self.listeners_gen.lock();
            *generation += 1;
            let gen = *generation;
            // REL-W-07: publish Disconnecting up front (preserving `blocked`)
            // and bump generation in the same step so in-flight session-death,
            // renewal, and exit-probe tasks cannot overwrite Disconnecting
            // while kill-switch / TUN teardown awaits below.
            let mut st = self.status.lock();
            st.state = ConnState::Disconnecting;
            st.error = None;
            if let Some((_, tx)) = self.connect_cancel.lock().take() {
                let _ = tx.send(true);
            }
            // Order matters (Go): upstream first so CONNECTs fail fast. The
            // explicit close also aborts a CONNECT future that still owns a
            // session clone after the engine released its own reference.
            let session = self.session.lock().take();
            (owner_gen, gen, session)
        };
        if let Some(session) = &session {
            session.close();
        }
        drop(session);
        // An explicit disconnect is the one path allowed to lift a kill-switch
        // block: the user asked for direct access again.
        self.release_kill_switch().await;
        let tun = self.tun.lock().take();
        if let Some(t) = tun {
            t.close().await;
        }
        self.teardown_listeners(owner_gen).await;
        // Abort teardown cleanup if a newer connect started meanwhile.
        if *self.generation.lock() != gen {
            return;
        }
        self.sysproxy.lock().restore();
        self.set_proxy_owned(false);
        self.last_config.lock().take();
        // Explicit disconnect is the user saying "stay disconnected":
        // drop the retained intended config so no auto-retry resurrects it.
        self.intended_config.lock().take();
        self.live_kill_switch.lock().take();
        #[cfg(target_os = "android")]
        clear_intended_marker();
        self.last_pass.lock().take();
        self.next_rebuild_location.lock().take();
        self.next_rebuild_ips.lock().take();
        self.last_edge_ips.lock().take();
        // CQ-W-11: abort renewal + session watcher + exit probe + rotation
        // (past the generation guard, so a newer connect's tasks survive).
        self.stop_background_tasks();
        self.rapid_deaths.store(0, Ordering::Relaxed);
        self.stats.reset();
        *self.quota_anchor.lock() = None;
        // Guarded: a newer connect that started during teardown owns the
        // status now and must not be overwritten back to Disconnected.
        self.update_status_if_gen(gen, |st| {
            *st = Status {
                state: ConnState::Disconnected,
                ..Default::default()
            };
        });
        tod_core::log::info_at(
            tod_core::log::Layer::Application,
            "tunnel disconnected and local listeners stopped".to_string(),
        );
        #[cfg(target_os = "android")]
        self.notify_tunnel_closed();
    }

    /// Trigger an immediate liveness probe on the live edge session (e.g.
    /// after an OS network handover or wake from sleep). Forced: bypasses
    /// the keepalive debounce so the probe is never silently dropped.
    /// OS connectivity state (Android NetworkCallback): while unavailable,
    /// session rebuilds pause instead of expiring their budget offline.
    pub fn set_network_available(&self, available: bool) {
        self.network_available.store(available, Ordering::Relaxed);
        if available {
            self.request_probe();
            // SPD-W-06: pooled DoH connections can die with the old network;
            // re-warm both resolver endpoints in the background after a
            // handover instead of making the first lookup pay a cold setup.
            #[cfg(any(target_os = "windows", target_os = "android"))]
            crate::tun::dns::warm_active();
        }
    }

    /// Bounded auto-retry of the retained intended config after an
    /// edge-failure teardown (REL-W-02): while the engine sits in `Error`
    /// with an intended config, re-connect when the network is (back)
    /// available — this is what lets a >60 s outage or a captive portal
    /// auth complete without the user noticing and pressing Connect.
    /// Single-flight; stops on disconnect (intended cleared), on leaving
    /// `Error`, on success, or after ~10 minutes of attempts.
    fn maybe_spawn_intended_retry(self: &Arc<Self>) {
        if let Ok(h) = tokio::runtime::Handle::try_current() {
            *self.runtime.lock() = Some(h);
        }
        if self.intended_config.lock().is_none() {
            return;
        }
        if self.intended_retry_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let handle = match tokio::runtime::Handle::try_current() {
            Ok(h) => h,
            Err(_) => match self.runtime.lock().clone() {
                Some(h) => h,
                None => {
                    self.intended_retry_running.store(false, Ordering::SeqCst);
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Session,
                        "intended-config auto-retry skipped: no Tokio runtime handle available",
                    );
                    return;
                }
            },
        };
        let engine = self.clone();
        handle.spawn(async move {
            let started = std::time::Instant::now();
            loop {
                tokio::time::sleep(Duration::from_secs(10)).await;
                let Some(cfg) = engine.intended_config.lock().clone() else {
                    break;
                };
                if engine.status().state != ConnState::Error {
                    break;
                }
                if started.elapsed() > Duration::from_secs(600) {
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Session,
                        "intended-config auto-retry gave up after ~10 minutes; staying in Error until the user reconnects",
                    );
                    break;
                }
                #[cfg(target_os = "windows")]
                engine.network_available.store(
                    crate::tun::netcfg::has_physical_default_route(
                        crate::tun::netcfg::ADAPTER_NAME,
                    ),
                    Ordering::Relaxed,
                );
                if !engine.network_available.load(Ordering::Relaxed) {
                    continue;
                }
                tod_core::log::info_at(
                    tod_core::log::Layer::Session,
                    "network is available again; auto-retrying the intended connection",
                );
                let mut attempt_cfg = cfg.clone();
                if let Some(fresh_auth) = engine.refresh_auth().await {
                    attempt_cfg.auth = fresh_auth;
                }
                match engine.connect(attempt_cfg.clone()).await {
                    Ok(()) => break,
                    Err(e) => {
                        // connect() clears the intended config up front;
                        // restore it for the next round unless the user
                        // disconnected meanwhile (state left Error). Also
                        // keep it if connect() raced with a transient
                        // "already connecting/disconnecting" state.
                        let state = engine.status().state;
                        if (state == ConnState::Error || e.starts_with("already "))
                            && engine.intended_config.lock().is_none()
                        {
                            *engine.intended_config.lock() = Some(attempt_cfg);
                        }
                        tod_core::log::warn_at(
                            tod_core::log::Layer::Session,
                            format!("intended-config auto-retry failed: {e}"),
                        );
                    }
                }
            }
            engine.intended_retry_running.store(false, Ordering::SeqCst);
        });
    }

    pub fn request_probe(&self) {
        if let Some(session) = self.session.lock().as_ref() {
            session.request_forced_liveness_probe();
        }
    }

    /// Whether a TUN handle is currently installed (Android service teardown
    /// uses this to decide if the engine needs a tunnel_lost transition).
    pub fn is_tun_active(&self) -> bool {
        self.tun.lock().is_some()
    }

    /// Called when the OS revokes or closes the TUN interface (e.g. Android
    /// `VpnService.onRevoke` or TUN reader EOF). Transitions the engine out
    /// of `Connected` so the UI and notification never lie about protection.
    pub async fn tunnel_lost(self: &Arc<Self>, reason: &str) {
        self.tunnel_lost_inner(reason, false).await;
    }

    /// The OS tore the TUN interface and its routes down itself (Android
    /// `VpnService.onRevoke`). Unlike a self-initiated kill-switch block,
    /// there is no adapter left to drain packets in, so claiming
    /// `blocked = true` would lie: traffic flows on the physical network.
    pub async fn tunnel_revoked_by_os(self: &Arc<Self>, reason: &str) {
        self.tunnel_lost_inner(reason, true).await;
    }

    async fn tunnel_lost_inner(self: &Arc<Self>, reason: &str, revoked_by_os: bool) {
        // REL-W-09: capture the publishing generation before bumping ours.
        let owner_gen = *self.listeners_gen.lock();
        let gen = {
            let mut generation = self.generation.lock();
            *generation += 1;
            *generation
        };
        // REL-A-01/REL-A-07: if this loss arrives while a kill-switch
        // blocked handle is already held, that handle is a corpse (its
        // forwarder/stack is what just died) — never re-stamp blocked over
        // it. The same applies to a second revoke/destroy transition for
        // the same session: after the first one clears last_config below,
        // any repeat computes kill_switch=false and publishes the truth.
        let already_blocked = self.blocked_tun.lock().is_some();
        let kill_switch = !already_blocked && self.effective_kill_switch() && !revoked_by_os;
        let session = self.session.lock().take();
        if let Some(session) = &session {
            session.close();
        }
        drop(session);
        if revoked_by_os || already_blocked {
            // A previously blocked handle is just as dead as the live one:
            // close it rather than retaining a corpse as "protection".
            // Bind first so the mutex guard drops before the await (the
            // tunnel_lost future must stay Send for the Android spawn).
            let old_blocked = self.blocked_tun.lock().take();
            if let Some(old) = old_blocked {
                old.close().await;
            }
        }
        let tun = self.tun.lock().take();
        if let Some(t) = tun {
            if kill_switch {
                t.stop_forwarding();
                *self.blocked_tun.lock() = Some(t);
            } else {
                t.close().await;
            }
        }
        self.teardown_listeners(owner_gen).await;
        if !kill_switch {
            self.sysproxy.lock().restore();
            self.set_proxy_owned(false);
        }
        self.stop_pass_renewal();
        // REL-A-07: consume the config/pass with this transition so a
        // duplicate tunnel_lost cannot resurrect a stale blocked verdict.
        // (intended_config deliberately survives for the retry logic.)
        self.last_config.lock().take();
        self.last_pass.lock().take();
        // REL-A-01: an OS revoke overrides the user's persisted intent.
        #[cfg(target_os = "android")]
        if revoked_by_os {
            clear_intended_marker();
        }
        self.rapid_deaths.store(0, Ordering::Relaxed);
        self.stats.reset();
        *self.quota_anchor.lock() = None;
        self.update_status_if_gen(gen, |st| {
            st.state = ConnState::Error;
            st.error = Some(reason.to_string());
            st.blocked = kill_switch;
            st.verifying = false;
            st.phase = None;
            st.unprotected = false;
            st.reconnecting = false;
            st.connecting_since = None;
            clear_stale_exit_fields(st);
        });
        tod_core::log::warn_at(
            tod_core::log::Layer::Platform,
            format!("tunnel lost (kill_switch={kill_switch}): {reason}"),
        );
        // Non-revoke tunnel losses (e.g. unexpected forwarder / packet-pump
        // EOF on Windows or Android) keep their intended config eligible for
        // the bounded auto-retry loop. Explicit OS revokes never auto-retry.
        if !revoked_by_os {
            self.maybe_spawn_intended_retry();
        }
        #[cfg(target_os = "android")]
        self.notify_tunnel_closed();
    }

    /// REL-W-09: generation-scoped listener teardown. Only slots the
    /// owning generation published are taken/closed; a stale teardown
    /// racing a fresh connect leaves the new generation's listeners
    /// untouched. The generation lock serializes against publication
    /// (same lock order: generation → session/listeners).
    async fn teardown_listeners(&self, owner_gen: u64) {
        let (socks, http) = {
            let _generation = self.generation.lock();
            if *self.listeners_gen.lock() != owner_gen {
                return;
            }
            *self.session.lock() = None;
            (self.socks.lock().take(), self.http.lock().take())
        };
        if let Some(s) = socks {
            s.close().await;
        }
        if let Some(h) = http {
            h.close().await;
        }
    }
}

/// Windows network-change watcher: `NotifyIpInterfaceChange` callback (on an
/// OS thread) refreshes TUN route pins and forces a liveness probe when the
/// physical gateway/interface changes. The context (a leaked Weak<Engine>)
/// lives for the process; the registration thread parks forever.
#[cfg(target_os = "windows")]
fn should_ignore_network_change(changed_if_index: u32, own_tun_if_index: u32) -> bool {
    own_tun_if_index != 0 && changed_if_index == own_tun_if_index
}

#[cfg(target_os = "windows")]
fn register_network_watcher(engine: Arc<Engine>) {
    use std::ffi::c_void;
    use std::sync::Weak;
    use windows::Win32::NetworkManagement::IpHelper::{
        NotifyIpInterfaceChange, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE,
    };
    use windows::Win32::Networking::WinSock::ADDRESS_FAMILY;

    unsafe extern "system" fn on_change(
        ctx: *const c_void,
        row: *const MIB_IPINTERFACE_ROW,
        _kind: MIB_NOTIFICATION_TYPE,
    ) {
        if ctx.is_null() {
            return;
        }
        if !row.is_null() {
            let changed_if = unsafe { (*row).InterfaceIndex };
            if should_ignore_network_change(changed_if, crate::tun::active_tun_if_index()) {
                return;
            }
        }
        let weak = unsafe { &*(ctx as *const Weak<Engine>) };
        if let Some(engine) = weak.upgrade() {
            engine.on_network_changed();
        }
    }

    // REL-W-14: address changes (late DHCPv6 global address arriving or
    // disappearing) can leave `ipv6_unprotected` stale even when the
    // interface list itself did not change.
    unsafe extern "system" fn on_address_change(
        ctx: *const c_void,
        row: *const windows::Win32::NetworkManagement::IpHelper::MIB_UNICASTIPADDRESS_ROW,
        _kind: MIB_NOTIFICATION_TYPE,
    ) {
        if ctx.is_null() {
            return;
        }
        if !row.is_null() {
            let changed_if = unsafe { (*row).InterfaceIndex };
            if should_ignore_network_change(changed_if, crate::tun::active_tun_if_index()) {
                return;
            }
        }
        let weak = unsafe { &*(ctx as *const Weak<Engine>) };
        if let Some(engine) = weak.upgrade() {
            engine.on_network_changed();
        }
    }

    std::thread::Builder::new()
        .name("todnet-netwatch".to_string())
        .spawn(move || {
            let weak = Arc::downgrade(&engine);
            drop(engine);
            // Intentionally leaked: the OS holds this pointer for the
            // registration's lifetime (the process's).
            let ctx = Box::into_raw(Box::new(weak)).cast::<c_void>();
            let mut handle = windows::Win32::Foundation::HANDLE::default();
            let rc = unsafe {
                NotifyIpInterfaceChange(
                    ADDRESS_FAMILY(0),
                    Some(on_change),
                    Some(ctx),
                    false,
                    &mut handle,
                )
            };
            if rc.0 != 0 {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Network,
                    format!("could not register OS network-change watcher: {}", rc.0),
                );
            } else {
                tod_core::log::debug_at(
                    tod_core::log::Layer::Network,
                    "OS network-change watcher registered",
                );
            }
            let mut address_handle = windows::Win32::Foundation::HANDLE::default();
            let rc = unsafe {
                windows::Win32::NetworkManagement::IpHelper::NotifyUnicastIpAddressChange(
                    ADDRESS_FAMILY(0),
                    Some(on_address_change),
                    Some(ctx),
                    false,
                    &mut address_handle,
                )
            };
            if rc.0 != 0 {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Network,
                    format!("could not register OS address-change watcher: {}", rc.0),
                );
            }
            loop {
                std::thread::park();
            }
        })
        .ok();
}

impl Default for Engine {
    fn default() -> Self {
        Self::new_inner()
    }
}

/// Host routes pinning control-plane hosts to the physical gateway while a
/// kill-switch-blocked adapter holds (and drains) the default route.
/// Removed on drop, i.e. when the connect attempt finishes either way.
#[cfg(target_os = "windows")]
pub struct HostPins(Vec<crate::tun::netcfg::Route>);

#[cfg(target_os = "windows")]
impl HostPins {
    pub fn empty() -> Self {
        HostPins(Vec::new())
    }
}

#[cfg(target_os = "windows")]
impl Drop for HostPins {
    fn drop(&mut self) {
        for route in &self.0 {
            route.remove();
        }
    }
}

/// REL-W-14: while the Windows TUN sinkhole owns `::/0`, IPv6 edge addresses
/// are captured into the adapter and refused. Filter them out before dialling
/// (falling back to the original list if no IPv4 address exists so the dial
/// still reports a meaningful error).
#[cfg(target_os = "windows")]
fn sinkhole_compatible_edge_ips(
    ips: Vec<std::net::IpAddr>,
    sinkhole_active: bool,
) -> Vec<std::net::IpAddr> {
    if !sinkhole_active {
        return ips;
    }
    let v4: Vec<std::net::IpAddr> = ips.iter().copied().filter(|ip| ip.is_ipv4()).collect();
    if v4.is_empty() {
        ips
    } else {
        v4
    }
}

#[cfg(target_os = "windows")]
fn pin_edge_ips(ips: &[std::net::IpAddr]) -> HostPins {
    let mut pins = Vec::new();
    let Ok((gateway, gw_idx)) =
        crate::tun::netcfg::physical_gateway(crate::tun::netcfg::ADAPTER_NAME)
    else {
        return HostPins(pins);
    };
    for ip in ips {
        if let std::net::IpAddr::V4(v4) = ip {
            if let Ok(route) = crate::tun::netcfg::add_host_route(*v4, gateway, gw_idx) {
                pins.push(route);
            }
        }
    }
    HostPins(pins)
}

/// Best-effort pinning of the Guardian/FxA hosts (see `HostPins`). If
/// resolution or pinning fails, the connect proceeds unpinned and will
/// likely time out — failing closed with the block preserved, which is the
/// correct outcome for a kill switch.
#[cfg(target_os = "windows")]
fn control_plane_cache(
) -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<std::net::Ipv4Addr>>> {
    static CONTROL_PLANE_CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Vec<std::net::Ipv4Addr>>>,
    > = std::sync::OnceLock::new();
    CONTROL_PLANE_CACHE.get_or_init(|| std::sync::Mutex::new(Default::default()))
}

#[cfg(target_os = "windows")]
fn control_plane_host_names() -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    for url in [
        tod_auth::endpoints::guardian_endpoint(),
        tod_auth::endpoints::fxa_auth_server(),
        tod_auth::endpoints::serverlist_url(),
    ] {
        if let Ok(parsed) = reqwest::Url::parse(&url) {
            if let Some(host) = parsed.host_str() {
                hosts.push(host.to_string());
            }
        }
    }
    hosts.dedup();
    hosts
}

/// Resolve and cache the control-plane hosts' IPs while DNS still works
/// (healthy tunnel / pre-connect), so a later kill-switch reconnect can pin
/// them from cache when lookups are routed into the draining blocked TUN.
#[cfg(target_os = "windows")]
async fn warm_control_plane_cache() {
    use std::net::IpAddr;
    let cache = control_plane_cache();
    for host in control_plane_host_names() {
        let resolved = tokio::time::timeout(
            Duration::from_secs(3),
            tokio::net::lookup_host(format!("{host}:443")),
        )
        .await;
        if let Ok(Ok(addrs)) = resolved {
            let fresh: Vec<std::net::Ipv4Addr> = addrs
                .into_iter()
                .filter_map(|addr| match addr.ip() {
                    IpAddr::V4(v) => Some(v),
                    IpAddr::V6(v) => v.to_ipv4_mapped(),
                })
                .collect();
            if !fresh.is_empty() {
                if let Ok(mut guard) = cache.lock() {
                    guard.insert(host, fresh);
                }
            }
        }
    }
}

/// Pin Guardian/FxA/server-list hosts to the physical gateway (Windows).
/// The returned guard removes the routes on drop. Used by the engine for
/// blocked reconnects, rebuilds and dead-session renewals, and by the
/// API layer to pin *before* an FxA refresh when a blocked TUN is up
/// (REL-W-01): without pins a fetch whose subject is the dead tunnel
/// itself can never succeed.
#[cfg(target_os = "windows")]
pub async fn pin_control_plane_hosts() -> HostPins {
    use std::net::IpAddr;

    let mut pins = Vec::new();
    let Ok((gateway, gw_idx)) =
        crate::tun::netcfg::physical_gateway(crate::tun::netcfg::ADAPTER_NAME)
    else {
        tod_core::log::warn_at(
            tod_core::log::Layer::Network,
            "kill switch: no physical gateway found to pin control-plane hosts for reconnect",
        );
        return HostPins(pins);
    };
    let hosts = control_plane_host_names();
    // Cache the last successfully resolved IPs per host (warmed while the
    // tunnel is healthy via warm_control_plane_cache): during a kill-switch
    // reconnect the blocked TUN owns DNS and lookup_host() times out, so the
    // cached literals are the only way recovery can pin these hosts.
    let cache = control_plane_cache();
    for host in hosts {
        let resolved = tokio::time::timeout(
            Duration::from_secs(3),
            tokio::net::lookup_host(format!("{host}:443")),
        )
        .await;
        let fresh: Vec<std::net::Ipv4Addr> = match resolved {
            Ok(Ok(addrs)) => addrs
                .into_iter()
                .filter_map(|addr| match addr.ip() {
                    IpAddr::V4(v) => Some(v),
                    IpAddr::V6(v) => v.to_ipv4_mapped(),
                })
                .collect(),
            _ => Vec::new(),
        };
        let cached: Vec<std::net::Ipv4Addr> = cache
            .lock()
            .ok()
            .and_then(|guard| guard.get(&host).cloned())
            .unwrap_or_default();
        if fresh.is_empty() && cached.is_empty() {
            tod_core::log::warn_at(
                tod_core::log::Layer::Network,
                format!(
                    "kill switch: could not resolve control-plane host {host} for reconnect pin"
                ),
            );
            continue;
        }
        if !fresh.is_empty() {
            if let Ok(mut guard) = cache.lock() {
                guard.insert(host.clone(), fresh.clone());
            }
        }
        let addrs: Vec<std::net::Ipv4Addr> = if fresh.is_empty() { cached } else { fresh };
        for v4 in addrs {
            match crate::tun::netcfg::add_host_route(v4, gateway, gw_idx) {
                Ok(route) => pins.push(route),
                Err(e) => tod_core::log::warn_at(
                    tod_core::log::Layer::Network,
                    format!("kill switch: could not pin {host} ({v4}) for reconnect: {e}"),
                ),
            }
        }
    }
    if !pins.is_empty() {
        tod_core::log::info_at(
            tod_core::log::Layer::Network,
            format!(
                "kill switch: pinned {} control-plane host route(s) via the physical gateway for reconnect",
                pins.len()
            ),
        );
    }
    HostPins(pins)
}

/// Whether a saved allowance estimate still belongs to the current
/// allowance period. An estimate saved before the period's reset instant
/// describes a previous period's remaining bytes and must not cap the new
/// period. Unparseable inputs stay valid: a missing reset date has nothing
/// to compare against, and a missing save time is the pre-existing format.
fn quota_hint_current(saved_at: Option<&str>, reset: &str) -> bool {
    let Some(saved_at) = saved_at else {
        return true;
    };
    let (Ok(saved), Ok(reset_at)) = (
        chrono::DateTime::parse_from_rfc3339(saved_at),
        chrono::DateTime::parse_from_rfc3339(reset),
    ) else {
        return true;
    };
    saved.timestamp() >= reset_at.timestamp()
}

/// REL-W-10: a Guardian pass failure with its classification kept —
/// terminal kinds (quota/token/rate-limit/malformed) make edge cycling
/// futile, and Retry-After must be honoured by the renewal loop.
#[derive(Debug)]
struct PassFailure {
    message: String,
    retry_after: Option<u64>,
    terminal: bool,
}

fn pass_failure(e: tod_auth::guardian::GuardianError) -> PassFailure {
    let retry_after = match &e {
        tod_auth::guardian::GuardianError::RateLimited(r) => *r,
        _ => None,
    };
    let terminal = matches!(
        e,
        tod_auth::guardian::GuardianError::QuotaExceeded(_)
            | tod_auth::guardian::GuardianError::RateLimited(_)
            | tod_auth::guardian::GuardianError::TokenInvalid(..)
            | tod_auth::guardian::GuardianError::Json(_)
            | tod_auth::guardian::GuardianError::Base64(_)
    );
    PassFailure {
        message: map_guardian_err(e),
        retry_after,
        terminal,
    }
}

/// Renewal retry delay: honour Retry-After, clamped to [30s, 3600s].
fn renewal_retry_delay(retry_after: Option<u64>) -> Duration {
    match retry_after {
        Some(secs) => Duration::from_secs(secs.clamp(30, 3600)),
        None => Duration::from_secs(30),
    }
}

async fn fetch_pass_with_retry(access: &str) -> Result<tod_auth::ProxyPassInfo, String> {
    fetch_pass_with_retry_detailed(access)
        .await
        .map_err(|f| f.message)
}

async fn fetch_pass_with_retry_detailed(
    access: &str,
) -> Result<tod_auth::ProxyPassInfo, PassFailure> {
    let mut activated = false;
    let mut transient_retries = 0u32;
    loop {
        match guardian::fetch_proxy_pass(access).await {
            Ok(p) => return Ok(p),
            Err(guardian::GuardianError::TokenInvalid(_, _)) if !activated => {
                activated = true;
                tod_core::log::info_at(
                    tod_core::log::Layer::Security,
                    "Guardian rejected the access token; activating the account".to_string(),
                );
                let _ = guardian::activate_guardian(access).await;
            }
            Err(e) => {
                // Transient failures (5xx, network errors) get a couple of
                // bounded retries with backoff; auth/quota/rate-limit errors
                // are terminal and surface immediately.
                let transient = matches!(
                    &e,
                    guardian::GuardianError::Http { status, .. } if *status >= 500
                ) || matches!(&e, guardian::GuardianError::Other(_));
                if transient && transient_retries < 2 {
                    transient_retries += 1;
                    let backoff = Duration::from_millis(500 * 2u64.pow(transient_retries - 1));
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Transport,
                        format!("Guardian fetch failed transiently ({e}); retrying in {backoff:?}"),
                    );
                    tokio::time::sleep(backoff).await;
                    continue;
                }
                return Err(pass_failure(e));
            }
        }
    }
}

fn map_guardian_err(e: guardian::GuardianError) -> String {
    match e {
        guardian::GuardianError::QuotaExceeded(_) => {
            "monthly VPN data allowance is used up; it resets at the start of your billing month"
                .to_string()
        }
        guardian::GuardianError::RateLimited(retry_after) => match retry_after {
            Some(secs) => {
                format!("Guardian is rate limiting requests; try again in about {secs} seconds")
            }
            None => "Guardian is rate limiting requests; try again shortly".to_string(),
        },
        guardian::GuardianError::TokenInvalid(_, _) => {
            "activating Firefox VPN on this account: token invalid".to_string()
        }
        guardian::GuardianError::Http { status, .. } => {
            format!("fetching proxy pass: Guardian returned HTTP {status}")
        }
        guardian::GuardianError::Other(error) => {
            format!("fetching proxy pass: {error}")
        }
        guardian::GuardianError::Json(error) => {
            format!("fetching proxy pass: invalid Guardian response ({error})")
        }
        guardian::GuardianError::Base64(error) => {
            format!("fetching proxy pass: invalid proxy-pass encoding ({error})")
        }
    }
}

fn split_host_port(host: &str) -> (String, u16) {
    if let Some((h, p)) = host.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return (h.to_string(), port);
        }
    }
    (host.to_string(), 443)
}

/// Filter and order rebuild fallback locations for `cfg` around `current`.
/// - When `country_pinned` is true, only alternates in the same country are
///   allowed (never switch countries automatically).
/// - When `country_pinned` is false (Auto-select), only alternates with a
///   measured latency are allowed, sorted by lowest RTT first (never
///   alphabetically).
fn rebuild_fallbacks_for(
    cfg: &ConnectConfig,
    current: &Location,
) -> std::collections::VecDeque<Location> {
    let mut out: Vec<Location> = cfg
        .alternate_locations
        .iter()
        .filter(|alt| !alt.host.is_empty() && alt.host != current.host)
        .filter(|alt| {
            if cfg.country_pinned {
                alt.country_code.eq_ignore_ascii_case(&current.country_code)
            } else {
                alt.latency_ms.is_some()
            }
        })
        .cloned()
        .collect();
    if !cfg.country_pinned {
        out.sort_by_key(|alt| alt.latency_ms.unwrap_or(i64::MAX));
    }
    out.into_iter().collect()
}

/// Next rotation target: respects `country_pinned` (same country only) and
/// for Auto-select chooses strictly by lowest measured latency (never
/// alphabetically when latencies are unmeasured).
fn pick_alternate(cfg: &ConnectConfig) -> Option<Location> {
    let current = cfg.location.as_ref()?;
    rebuild_fallbacks_for(cfg, current).pop_front()
}

fn pick_location(
    countries: &[serverlist::Country],
    latencies: &std::collections::HashMap<String, i64>,
) -> Option<Location> {
    let mut all = Vec::new();
    for c in countries {
        for city in &c.cities {
            for srv in &city.servers {
                let host = if srv.port == 443 {
                    srv.hostname.clone()
                } else {
                    format!("{}:{}", srv.hostname, srv.port)
                };
                let latency_ms = latencies
                    .get(&host)
                    .copied()
                    .or_else(|| latencies.get(&srv.hostname).copied());
                all.push(Location {
                    country_name: c.name.clone(),
                    country_code: c.code.clone(),
                    city_name: city.name.clone(),
                    city_code: city.code.clone(),
                    host,
                    latency_ms,
                });
            }
        }
    }
    crate::latency::fastest_location(&all)
}

async fn bind_socks(
    preferred: u16,
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
) -> Result<SocksServer, String> {
    for port in [Some(preferred), preferred.checked_add(1), Some(0)]
        .into_iter()
        .flatten()
    {
        match SocksServer::bind(&format!("127.0.0.1:{port}"), dialer.clone(), stats.clone()).await {
            Ok(s) => return Ok(s),
            Err(e) => {
                if port == 0 {
                    return Err(format!("starting SOCKS5 proxy: {e}"));
                }
            }
        }
    }
    Err("starting SOCKS5 proxy: no port available".to_string())
}

async fn bind_http(
    preferred: u16,
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
) -> Result<HttpProxyServer, String> {
    for port in [Some(preferred), preferred.checked_add(1), Some(0)]
        .into_iter()
        .flatten()
    {
        match HttpProxyServer::bind(&format!("127.0.0.1:{port}"), dialer.clone(), stats.clone())
            .await
        {
            Ok(s) => return Ok(s),
            Err(e) => {
                if port == 0 {
                    return Err(format!("starting HTTP proxy: {e}"));
                }
            }
        }
    }
    Err("starting HTTP proxy: no port available".to_string())
}

/// Cached exit-probe HTTP clients. A fresh Client per probe (connects +
/// rebuilds on every connect/rebuild) wasted seconds of handshake the probe
/// is supposed to measure.
fn exit_probe_client(proxy_addr: Option<&str>) -> Result<reqwest::Client, String> {
    type ExitClientCache =
        std::sync::OnceLock<std::sync::Mutex<Option<(Option<String>, reqwest::Client)>>>;
    static CACHE: ExitClientCache = std::sync::OnceLock::new();
    let slot = CACHE.get_or_init(|| std::sync::Mutex::new(None));
    let key = proxy_addr.map(str::to_string);
    if let Ok(guard) = slot.lock() {
        if let Some((cached_key, client)) = guard.as_ref() {
            if *cached_key == key {
                return Ok(client.clone());
            }
        }
    }
    let mut builder = reqwest::Client::builder()
        // The probe terminates TLS on this side of the local proxy, so it must
        // use the same in-process roots as the control plane: the platform
        // verifier adds seconds to the connect it is supposed to measure.
        .use_preconfigured_tls(
            tod_auth::tls::verified_config()
                .map_err(|e| format!("could not prepare the exit probe TLS config: {e}"))?,
        )
        .timeout(Duration::from_secs(12));
    builder = match proxy_addr {
        Some(addr) => {
            let proxy = reqwest::Proxy::all(format!("http://{addr}"))
                .map_err(|e| format!("could not configure the exit probe proxy: {e}"))?;
            builder.proxy(proxy)
        }
        None => builder.no_proxy(),
    };
    let client = builder
        .build()
        .map_err(|e| format!("could not create the exit probe client: {e}"))?;
    if let Ok(mut guard) = slot.lock() {
        *guard = Some((key, client.clone()));
    }
    Ok(client)
}

/// Probe the public exit directly (Windows TUN mode). No proxy: the direct
/// connection follows the OS default route into the TUN adapter, so this
/// verifies actual TUN routing + DNS (198.18.0.2), not just the MASQUE
/// session the way the proxy probe does.
async fn verify_exit_direct() -> Result<(String, Option<String>, Option<i64>), String> {
    let client = exit_probe_client(None)?;
    probe_exit_via_client(&client).await
}

/// Probe the public exit through the local HTTP proxy. The proxy's CONNECT
/// path opens the destination inside the live MASQUE session, so this proves
/// the data path rather than the machine's direct connection.
async fn verify_exit_through_proxy(
    proxy_addr: &str,
) -> Result<(String, Option<String>, Option<i64>), String> {
    if proxy_addr.is_empty() {
        return Err("the local HTTP proxy is not available".to_string());
    }
    let client = exit_probe_client(Some(proxy_addr))?;
    probe_exit_via_client(&client).await
}

/// Diagnostics-only snapshot of Cloudflare exit-trace metadata (`colo`, `tls`).
/// Never exposed in `Status` or the main UI; holds no IP, token, email, or uid.
fn exit_trace_diag() -> &'static Mutex<(Option<String>, Option<String>)> {
    static DIAG: std::sync::OnceLock<Mutex<(Option<String>, Option<String>)>> =
        std::sync::OnceLock::new();
    DIAG.get_or_init(|| Mutex::new((None, None)))
}

/// Update the diagnostics-only exit-trace snapshot from a `/cdn-cgi/trace` body.
pub fn set_exit_trace_diagnostics(colo: Option<String>, tls: Option<String>) {
    let mut guard = exit_trace_diag().lock();
    guard.0 = colo.filter(|s| !s.trim().is_empty());
    guard.1 = tls.filter(|s| !s.trim().is_empty());
}

/// Returns `(colo, tls)` from the latest exit trace for `/api/diagnostics` only.
pub fn exit_trace_diagnostics() -> (Option<String>, Option<String>) {
    exit_trace_diag().lock().clone()
}

fn parse_exit_trace_diag(body: &str) -> (Option<String>, Option<String>) {
    let mut colo = None;
    let mut tls = None;
    for line in body.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "colo" => colo = Some(value.trim().to_string()),
            "tls" => tls = Some(value.trim().to_string()),
            _ => {}
        }
    }
    (colo, tls)
}

async fn probe_exit_via_client(
    client: &reqwest::Client,
) -> Result<(String, Option<String>, Option<i64>), String> {
    let started = std::time::Instant::now();
    let response = client
        .get("https://www.cloudflare.com/cdn-cgi/trace")
        .header("User-Agent", "Mozilla/5.0")
        .send()
        .await
        .map_err(|e| format!("the exit probe could not reach Cloudflare: {e}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "the exit probe returned HTTP {}",
            response.status().as_u16()
        ));
    }
    let body = response
        .text()
        .await
        .map_err(|e| format!("the exit probe response could not be read: {e}"))?;
    let (colo, tls) = parse_exit_trace_diag(&body);
    set_exit_trace_diagnostics(colo, tls);
    let mut ip = None;
    let mut country = None;
    for line in body.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "ip" => ip = Some(value.trim().to_string()),
            "loc" => country = Some(value.trim().to_string()),
            _ => {}
        }
    }
    let ip = ip
        .filter(|v| !v.is_empty())
        .ok_or_else(|| "the exit probe response did not contain a public IP address".to_string())?;
    Ok((ip, country, Some(started.elapsed().as_millis() as i64)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_connect_config() -> ConnectConfig {
        ConnectConfig {
            auth: Auth::new(String::new(), String::new(), 0),
            location: None,
            transport: "auto".to_string(),
            verify_exit: false,
            direct_fallback: false,
            kill_switch: true,
            tun_mode: false,
            set_system_proxy: true,
            socks_port: 0,
            http_port: 0,
            bypass_domains: Vec::new(),
            bypass_processes: Vec::new(),
            alternate_locations: Vec::new(),
            country_pinned: false,
            doh_endpoint: String::new(),
            latencies: std::collections::HashMap::new(),
            quota_left_hint: None,
            quota_hint_at: None,
        }
    }

    fn test_location(host: &str, country_code: &str) -> Location {
        Location {
            country_name: country_code.to_string(),
            country_code: country_code.to_string(),
            city_name: String::new(),
            city_code: String::new(),
            host: host.to_string(),
            latency_ms: None,
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn sinkhole_filters_ipv6_edge_addresses() {
        use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
        let v4 = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));
        let v6 = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 7));
        let both = vec![v6, v4];
        // With the sinkhole active, only IPv4 can reach the physical link.
        assert_eq!(sinkhole_compatible_edge_ips(both.clone(), true), vec![v4]);
        // Without a sinkhole the v6 address remains a dial candidate.
        assert_eq!(sinkhole_compatible_edge_ips(both.clone(), false), both);
        // An IPv6-only answer is kept so the dial still reports its error.
        assert_eq!(sinkhole_compatible_edge_ips(vec![v6], true), vec![v6]);
    }

    #[test]
    fn rebuild_jitter_stays_within_twenty_percent() {
        // REL-W-15: jittered backoff must stay within ±20% of nominal and
        // vary by seed (no lockstep retries), while remaining deterministic.
        let base = Duration::from_millis(1200);
        let mut seen = std::collections::HashSet::new();
        for seed in 0..200u64 {
            let d = jittered_rebuild_delay(base, seed.wrapping_mul(2654435761));
            assert!(
                d >= Duration::from_millis(960) && d <= Duration::from_millis(1440),
                "jitter out of ±20% band: {d:?} (seed {seed})"
            );
            assert_eq!(
                d,
                jittered_rebuild_delay(base, seed.wrapping_mul(2654435761))
            );
            seen.insert(d);
        }
        assert!(
            seen.len() > 50,
            "jitter barely varies: {} distinct",
            seen.len()
        );
        assert_eq!(jittered_rebuild_delay(Duration::ZERO, 7), Duration::ZERO);
    }

    #[test]
    fn rebuild_phase_timeouts_cap_to_remaining_budget() {
        // REL-W-15: a phase never gets more time than the budget left.
        assert_eq!(
            cap_phase_timeout(Duration::from_secs(20), Duration::from_secs(60)),
            Duration::from_secs(20)
        );
        assert_eq!(
            cap_phase_timeout(Duration::from_secs(20), Duration::from_secs(3)),
            Duration::from_secs(3)
        );
        assert_eq!(
            cap_phase_timeout(Duration::from_secs(15), Duration::ZERO),
            Duration::ZERO
        );
        // A deadline in the past has no remaining budget.
        assert_eq!(
            rebuild_remaining(std::time::Instant::now() - Duration::from_secs(1)),
            Duration::ZERO
        );
    }

    #[tokio::test]
    async fn replace_task_aborts_previous_and_stop_clears() {
        // CQ-W-11: abort-before-spawn semantics — storing a replacement
        // aborts the previous task; stopping leaves the slot empty.
        let slot: Mutex<Option<tokio::task::AbortHandle>> = Mutex::new(None);
        let first = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(600)).await;
        });
        let first_handle = first.abort_handle();
        Engine::replace_task(&slot, first_handle);
        let second = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(600)).await;
        });
        let second_handle = second.abort_handle();
        Engine::replace_task(&slot, second_handle.clone());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(
            first.is_finished(),
            "previous task must be aborted on replace"
        );
        assert!(!second.is_finished());
        Engine::stop_task(&slot);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(second.is_finished(), "stop_task must abort the stored task");
        assert!(slot.lock().is_none());
    }

    #[test]
    fn only_edge_timeouts_count_toward_rotation() {
        let timeout = MasqueError::ConnectRejected {
            status: 502,
            body: "I/O timeout (Fastly; error=connection_timeout)".into(),
        };
        let prohibited = MasqueError::ConnectRejected {
            status: 502,
            body: "Destination IP Prohibited".into(),
        };
        assert!(is_egress_timeout(&timeout));
        assert!(!is_egress_timeout(&prohibited));
        assert!(!is_egress_timeout(&MasqueError::NoSession));

        // Single-destination timeouts must not trigger rotation by themselves.
        let hits = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let session: Arc<Mutex<Option<Arc<MasqueSession>>>> = Arc::new(Mutex::new(None));
        let dialer = Dialer::new(session, Arc::new(SharedBypass::new(&[])), false);
        let counter = hits.clone();
        dialer.set_timeout_hook(Arc::new(move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
        }));
        for _ in 0..EGRESS_TIMEOUT_THRESHOLD {
            dialer.note_connect_error("91.108.23.100:443", &timeout);
        }
        assert_eq!(hits.load(Ordering::Relaxed), 0);
        // Reaching aggregate threshold across destinations when no live session
        // exists triggers exactly one rotation.
        for i in 0..(EGRESS_AGGREGATE_THRESHOLD - EGRESS_TIMEOUT_THRESHOLD) {
            dialer.note_connect_error(&format!("203.0.113.{i}:443"), &timeout);
        }
        assert_eq!(hits.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn prohibited_refusals_count_surface_and_cache() {
        // Policy refusals surface and populate the negative cache, but must
        // NEVER trigger edge/country rotation.
        let prohibited = MasqueError::ConnectRejected {
            status: 502,
            body: "Destination Port Prohibited".into(),
        };
        assert!(is_ip_prohibited(&prohibited));
        assert!(is_ip_prohibited(&MasqueError::ConnectRejected {
            status: 502,
            body: "destination ip prohibited".into(),
        }));

        let rotations = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let surfaced = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
        let session: Arc<Mutex<Option<Arc<MasqueSession>>>> = Arc::new(Mutex::new(None));
        let dialer = Dialer::new(session, Arc::new(SharedBypass::new(&[])), false);
        let counter = rotations.clone();
        dialer.set_timeout_hook(Arc::new(move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
        }));
        let sink = surfaced.clone();
        dialer.set_prohibited_hook(Arc::new(move |authority, reason| {
            sink.lock().push(format!("{authority}: {reason}"));
        }));

        for _ in 0..(EGRESS_TIMEOUT_THRESHOLD + 2) {
            dialer.note_connect_error("203.0.113.9:5228", &prohibited);
        }
        assert_eq!(rotations.load(Ordering::Relaxed), 0);
        assert!(dialer.prohibited_cached("203.0.113.9:5228"));
        assert!(!dialer.prohibited_cached("example.com:443"));
        let seen = surfaced.lock();
        assert_eq!(seen.len(), (EGRESS_TIMEOUT_THRESHOLD + 2) as usize);
        assert!(seen[0].contains("203.0.113.9:5228"));
        assert!(seen[0].contains("Destination Port Prohibited"));
    }

    #[tokio::test]
    async fn direct_fallback_fires_surface_hook() {
        // SEC-W-05: when direct fallback actually egresses (here: no live
        // session), the surfacing hook fires so status/UI can warn.
        let hits = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let session: Arc<Mutex<Option<Arc<MasqueSession>>>> = Arc::new(Mutex::new(None));
        let dialer = Dialer::new(session, Arc::new(SharedBypass::new(&[])), true);
        let counter = hits.clone();
        dialer.set_fallback_hook(Arc::new(move |_authority| {
            counter.fetch_add(1, Ordering::Relaxed);
        }));
        let _ = dialer.dial("nonexistent.invalid:443".to_string(), 1).await;
        assert_eq!(hits.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn aggregate_egress_timeouts_trigger_one_rotation() {
        // REL-W-11: distinct destinations (TUN IP:port keys) fragment the
        // per-authority counter; 8 timeouts across any authorities in the
        // window still trigger exactly one rotation hook.
        let timeout = MasqueError::ConnectRejected {
            status: 502,
            body: "I/O timeout (Fastly; error=connection_timeout)".into(),
        };
        let hits = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let session: Arc<Mutex<Option<Arc<MasqueSession>>>> = Arc::new(Mutex::new(None));
        let dialer = Dialer::new(session, Arc::new(SharedBypass::new(&[])), false);
        let counter = hits.clone();
        dialer.set_timeout_hook(Arc::new(move |_| {
            counter.fetch_add(1, Ordering::Relaxed);
        }));
        for i in 0..(EGRESS_AGGREGATE_THRESHOLD - 1) {
            dialer.note_connect_error(&format!("203.0.113.{i}:443"), &timeout);
        }
        assert_eq!(hits.load(Ordering::Relaxed), 0);
        dialer.note_connect_error("203.0.113.250:443", &timeout);
        assert_eq!(hits.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn pick_alternate_skips_the_live_host() {
        let mut cfg = minimal_connect_config();
        cfg.country_pinned = true;
        cfg.location = Some(test_location("osl65.example", "NO"));
        cfg.alternate_locations = vec![
            test_location("osl66.example", "NO"),
            test_location("osl65.example", "NO"),
            test_location("fra1.example", "DE"),
        ];
        assert_eq!(
            pick_alternate(&cfg).map(|l| l.host),
            Some("osl66.example".to_string())
        );
        // When pinned and no same-country alternate exists, never switch to DE/AR.
        cfg.alternate_locations = vec![
            test_location("ar1.example", "AR"),
            test_location("fra1.example", "DE"),
        ];
        assert!(pick_alternate(&cfg).is_none());
    }

    #[test]
    fn auto_select_pick_alternate_uses_measured_latency_never_alphabetical() {
        let mut cfg = minimal_connect_config();
        cfg.country_pinned = false;
        cfg.location = Some(test_location("fr1.example", "FR"));
        let mut ar_unmeasured = test_location("ar1.example", "AR");
        ar_unmeasured.latency_ms = None;
        let mut de_fast = test_location("de1.example", "DE");
        de_fast.latency_ms = Some(42);
        let mut nl_slower = test_location("nl1.example", "NL");
        nl_slower.latency_ms = Some(88);
        cfg.alternate_locations = vec![ar_unmeasured.clone(), nl_slower, de_fast];
        assert_eq!(
            pick_alternate(&cfg).map(|l| l.country_code),
            Some("DE".to_string())
        );

        // If no alternates have measured latency, do NOT pick Argentina alphabetically.
        cfg.alternate_locations = vec![ar_unmeasured];
        assert!(pick_alternate(&cfg).is_none());
    }

    #[tokio::test]
    async fn failed_reconnect_preserves_kill_switch_block_until_disconnect() {
        let engine = Engine::new();
        engine.dialer.set_blocked(true);
        engine.set_proxy_owned(true);
        engine.update_status(|st| {
            st.state = ConnState::Error;
            st.blocked = true;
        });

        let err = engine.connect(minimal_connect_config()).await.unwrap_err();
        assert!(!err.is_empty());
        assert!(engine.status().blocked);
        assert!(engine.dialer.blocked.load(Ordering::Relaxed));

        engine.disconnect().await;
        assert!(!engine.status().blocked);
        assert!(!engine.dialer.blocked.load(Ordering::Relaxed));
        assert!(!engine.proxy_owned());
    }

    #[tokio::test]
    async fn connect_while_connecting_does_not_clear_dialer_block() {
        let engine = Engine::new();
        engine.dialer.set_blocked(true);
        engine.update_status(|st| {
            st.state = ConnState::Connecting;
            st.blocked = true;
        });

        let err = engine.connect(minimal_connect_config()).await.unwrap_err();
        assert_eq!(err, "already connecting");
        assert!(engine.dialer.blocked.load(Ordering::Relaxed));
        assert!(engine.status().blocked);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::await_holding_lock)]
    async fn disconnect_publishes_disconnecting_while_teardown_is_in_flight() {
        // REL-W-07: hold the blocked_tun lock so disconnect() pauses inside
        // release_kill_switch; the published state must already be
        // Disconnecting (never a stale Connected) during that window.
        let engine = Arc::new(Engine::new());
        let guard = engine.blocked_tun.lock();
        let eng = engine.clone();
        let task = tokio::spawn(async move {
            eng.disconnect().await;
        });
        let mut saw_disconnecting = false;
        for _ in 0..200 {
            if engine.status().state == ConnState::Disconnecting {
                saw_disconnecting = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(saw_disconnecting, "Disconnecting was never published");
        drop(guard);
        task.await.unwrap();
        assert_eq!(engine.status().state, ConnState::Disconnected);
    }

    #[tokio::test]
    async fn scoped_teardown_only_closes_owner_generation() {
        // REL-W-09: a stale teardown (wrong owner gen) must leave a newer
        // generation's listeners untouched; the owner's teardown closes.
        let engine = Engine::new();
        let server = crate::socks5::SocksServer::bind(
            "127.0.0.1:0",
            engine.dialer.clone(),
            engine.stats.clone(),
        )
        .await
        .unwrap();
        *engine.socks.lock() = Some(server);
        *engine.listeners_gen.lock() = 5;
        engine.teardown_listeners(9).await;
        assert!(
            engine.socks.lock().is_some(),
            "stale teardown closed new slots"
        );
        engine.teardown_listeners(5).await;
        assert!(
            engine.socks.lock().is_none(),
            "owner teardown did not close"
        );
    }

    #[test]
    fn guardian_failures_classify_terminal_and_retry_after() {
        // REL-W-10: quota/token/rate-limit pass failures are terminal for
        // edge cycling; Retry-After is honoured (capped) by renewal.
        let quota = pass_failure(tod_auth::guardian::GuardianError::QuotaExceeded(
            "x".to_string(),
        ));
        assert!(quota.terminal);
        assert!(quota.message.contains("allowance"));
        let limited = pass_failure(tod_auth::guardian::GuardianError::RateLimited(Some(120)));
        assert!(limited.terminal);
        assert_eq!(limited.retry_after, Some(120));
        let http500 = pass_failure(tod_auth::guardian::GuardianError::Http {
            status: 500,
            body: String::new(),
        });
        assert!(!http500.terminal);
        assert_eq!(renewal_retry_delay(Some(120)), Duration::from_secs(120));
        assert_eq!(renewal_retry_delay(None), Duration::from_secs(30));
        assert_eq!(
            renewal_retry_delay(Some(999_999)),
            Duration::from_secs(3600)
        );
        assert_eq!(renewal_retry_delay(Some(0)), Duration::from_secs(30));
    }

    #[test]
    fn live_kill_switch_overrides_connect_snapshot() {
        // REL-W-12: teardown must honour the live preference pushed after
        // connect, not (only) the snapshot taken at publication.
        let engine = Engine::new();
        assert!(!engine.effective_kill_switch());
        engine.set_live_kill_switch(true, false);
        assert!(engine.effective_kill_switch());
        engine.set_live_kill_switch(false, true);
        assert!(!engine.effective_kill_switch());
    }

    #[test]
    fn intended_marker_round_trips_and_clears() {
        // REL-A-01: the persisted marker survives (file) and clears exactly.
        let dir = std::env::temp_dir().join(format!(
            "todnet-marker-test-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(read_intended_marker_at(&dir).is_none());
        write_intended_marker_at(&dir, true).unwrap();
        assert_eq!(read_intended_marker_at(&dir), Some(true));
        write_intended_marker_at(&dir, false).unwrap();
        assert_eq!(read_intended_marker_at(&dir), Some(false));
        clear_intended_marker_at(&dir);
        assert!(read_intended_marker_at(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_stale_exit_fields_drops_previous_exit_identity() {
        // REL-W-17: after clearing, nothing of the old upstream's verified
        // exit (IP/country/latency/error) may remain publishable.
        let mut status = tod_core::Status {
            exit_ip: Some("203.0.113.7".to_string()),
            exit_country: Some("DE".to_string()),
            exit_latency_ms: Some(321),
            exit_error: Some("stale".to_string()),
            ..Default::default()
        };
        clear_stale_exit_fields(&mut status);
        assert!(status.exit_ip.is_none());
        assert!(status.exit_country.is_none());
        assert!(status.exit_latency_ms.is_none());
        assert!(status.exit_error.is_none());
    }

    #[test]
    fn blocked_tun_predicate_is_false_for_a_fresh_engine() {
        // REL-W-01: connect_impl pins control-plane hosts before the FxA
        // refresh only when this predicate holds; a fresh engine must not
        // pin (and must not pay route churn on every normal connect).
        let engine = Engine::new();
        assert!(!engine.has_blocked_tun());
    }

    #[test]
    fn renewal_schedule_renews_before_expiry_and_never_spins() {
        let now = chrono::Utc::now();
        // A normal ten-minute pass is renewed eight minutes in (two before
        // expiry), not once and never again.
        let ten_minutes = now + chrono::Duration::seconds(600);
        assert_eq!(
            next_renewal_at(ten_minutes, now),
            ten_minutes - chrono::Duration::seconds(120)
        );
        // A pass already inside the lead window (or a retry after a failed or
        // timed-out renewal) must wait the retry cadence rather than fire
        // immediately in a tight loop.
        let almost_expired = now + chrono::Duration::seconds(10);
        assert_eq!(
            next_renewal_at(almost_expired, now),
            now + chrono::Duration::seconds(30)
        );
        let expired = now - chrono::Duration::seconds(60);
        assert_eq!(
            next_renewal_at(expired, now),
            now + chrono::Duration::seconds(30)
        );
    }

    #[test]
    fn allowance_anchor_decrements_with_transferred_bytes() {
        let engine = Engine::new();
        // Guardian reports the full ceiling on every pass; the saved hint
        // from a previous session is lower, so the anchor starts there.
        assert_eq!(engine.anchor_quota(1_000, Some(800)), 800);
        engine.stats.add_up(120);
        engine.stats.add_down(280);
        assert_eq!(engine.effective_quota_left(), Some(400));
        // A stale Guardian ceiling must not raise the estimate back up.
        assert_eq!(engine.anchor_quota(1_000, None), 400);
        // ...but a lower Guardian figure means the server's metering caught
        // up, and wins.
        assert_eq!(engine.anchor_quota(250, None), 250);
        engine.stats.add_down(50);
        assert_eq!(engine.effective_quota_left(), Some(200));
        // The floor is zero, never negative.
        engine.stats.add_up(10_000);
        assert_eq!(engine.effective_quota_left(), Some(0));
    }

    #[test]
    fn allowance_anchor_without_hint_seeds_from_guardian() {
        let engine = Engine::new();
        assert_eq!(engine.anchor_quota(500, None), 500);
        // A hint above Guardian's figure loses to Guardian.
        let engine = Engine::new();
        assert_eq!(engine.anchor_quota(500, Some(900)), 500);
    }

    #[test]
    fn connected_status_reports_live_allowance() {
        let engine = Engine::new();
        engine.anchor_quota(1_000, None);
        engine.update_status(|st| {
            st.state = ConnState::Connected;
            st.quota_max = Some(1_000);
            st.quota_left = Some(1_000);
        });
        engine.stats.add_up(300);
        assert_eq!(engine.status().quota_left, Some(700));
    }

    #[test]
    fn quota_hint_expires_at_period_reset() {
        // Saved in the previous period (reset 2027-01-01): not current.
        assert!(!quota_hint_current(
            Some("2026-12-31T23:59:59+00:00"),
            "2027-01-01T00:00:00.000Z"
        ));
        // Saved after the reset: current.
        assert!(quota_hint_current(
            Some("2027-01-01T00:00:01+00:00"),
            "2027-01-01T00:00:00.000Z"
        ));
        // Missing/unparseable dates never expire the hint.
        assert!(quota_hint_current(None, "2027-01-01T00:00:00.000Z"));
        assert!(quota_hint_current(
            Some("garbage"),
            "2027-01-01T00:00:00.000Z"
        ));
        assert!(quota_hint_current(Some("2026-01-01T00:00:00+00:00"), ""));
    }

    #[test]
    fn maybe_spawn_intended_retry_from_non_tokio_thread_never_panics() {
        let engine = Engine::new();
        *engine.intended_config.lock() = Some(minimal_connect_config());
        let eng = engine.clone();
        std::thread::spawn(move || {
            eng.maybe_spawn_intended_retry();
        })
        .join()
        .expect("calling maybe_spawn_intended_retry off-runtime must not panic");
        assert!(
            !engine.intended_retry_running.load(Ordering::SeqCst),
            "guard must reset when no runtime handle is available"
        );
    }

    #[tokio::test]
    async fn refresh_auth_updates_live_and_intended_configs() {
        let engine = Engine::new();
        let mut cfg = minimal_connect_config();
        cfg.auth = Auth::new("stale-access".to_string(), "refresh-1".to_string(), 0);
        *engine.last_config.lock() = Some(cfg.clone());
        *engine.intended_config.lock() = Some(cfg);

        // Empty tokens must be ignored.
        engine.set_auth_refresh_hook(Arc::new(|| {
            Box::pin(async { Some(Auth::new(String::new(), "refresh-1".to_string(), 0)) })
        }));
        assert!(engine.refresh_auth().await.is_none());
        assert_eq!(
            engine
                .last_config
                .lock()
                .as_ref()
                .unwrap()
                .auth
                .access_token,
            "stale-access"
        );

        engine.set_auth_refresh_hook(Arc::new(|| {
            Box::pin(async {
                Some(Auth::new(
                    "fresh-access".to_string(),
                    "refresh-2".to_string(),
                    0,
                ))
            })
        }));
        let refreshed = engine.refresh_auth().await.expect("expected fresh auth");
        assert_eq!(refreshed.access_token, "fresh-access");
        assert_eq!(
            engine
                .last_config
                .lock()
                .as_ref()
                .unwrap()
                .auth
                .access_token,
            "fresh-access"
        );
        assert_eq!(
            engine
                .intended_config
                .lock()
                .as_ref()
                .unwrap()
                .auth
                .access_token,
            "fresh-access"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::await_holding_lock)]
    async fn disconnect_bumps_generation_before_kill_switch_release() {
        let engine = Arc::new(Engine::new());
        let before = *engine.generation.lock();
        let guard = engine.blocked_tun.lock();
        let eng = engine.clone();
        let task = tokio::spawn(async move {
            eng.disconnect().await;
        });
        let mut bumped = false;
        for _ in 0..200 {
            if engine.status().state == ConnState::Disconnecting {
                bumped = *engine.generation.lock() > before;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            bumped,
            "generation must be bumped as soon as Disconnecting is published"
        );
        drop(guard);
        task.await.unwrap();
        assert_eq!(engine.status().state, ConnState::Disconnected);
    }

    #[test]
    fn parse_exit_trace_diag_extracts_colo_and_tls_only() {
        let trace = "fl=1031f6\nip=203.0.113.1\ncolo=ARN\nloc=NO\ntls=TLSv1.3\nwarp=off\n";
        let (colo, tls) = parse_exit_trace_diag(trace);
        assert_eq!(colo.as_deref(), Some("ARN"));
        assert_eq!(tls.as_deref(), Some("TLSv1.3"));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn network_watcher_ignores_only_own_tun_adapter_events() {
        assert!(should_ignore_network_change(17, 17));
        assert!(!should_ignore_network_change(9, 17));
        assert!(!should_ignore_network_change(17, 0));
        assert!(!should_ignore_network_change(0, 0));
    }
}
