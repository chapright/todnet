//! Tunnel engine: connect/disconnect/cancel state machine, proxy-pass
//! renewal, exit-IP verification, location picking.
//!
//! Mirrors Go `internal/engine/engine.go` + `controller.go` semantics:
//! connect resolves location -> fetches proxy pass (Guardian) -> dials
//! MASQUE session -> binds SOCKS5/HTTP listeners -> optional TUN ->
//! optional system proxy -> optional exit verification. Disconnect order
//! is upstream first so in-flight CONNECTs fail immediately.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;

use foxy_auth::{guardian, serverlist};
use foxy_core::{Auth, ConnState, Location, RouteEvent, Status};

use crate::bypass::SharedBypass;
use crate::httpproxy::HttpProxyServer;
use crate::masque::{dial_h2, MasqueError, MasqueSession};
use crate::socks5::SocksServer;
use crate::stats::Stats;

pub trait TunnelStream: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send {}
impl<T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send> TunnelStream for T {}
pub type AnyStream = Box<dyn TunnelStream>;

/// Dials destinations through the live MASQUE session, honouring bypass
/// and direct-fallback. Owned by the proxy listeners.
pub struct Dialer {
    session: Arc<Mutex<Option<Arc<MasqueSession>>>>,
    bypass: Arc<SharedBypass>,
    direct_fallback: AtomicBool,
    /// Set while a kill-switch block is active: no non-bypass flow may go
    /// direct, even if stale listeners or a late task still carry the old
    /// fallback policy.
    blocked: AtomicBool,
    /// Bounded diagnostic trail of recent route decisions.
    events: Mutex<std::collections::VecDeque<RouteEvent>>,
}

impl Dialer {
    pub fn new(
        session: Arc<Mutex<Option<Arc<MasqueSession>>>>,
        bypass: Arc<SharedBypass>,
        direct_fallback: bool,
    ) -> Self {
        Self {
            session,
            bypass,
            direct_fallback: AtomicBool::new(direct_fallback),
            blocked: AtomicBool::new(false),
            events: Mutex::new(std::collections::VecDeque::new()),
        }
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
        let started = std::time::Instant::now();
        if self.bypass.matches(&authority) {
            foxy_core::log::info_at(
                foxy_core::log::Layer::Network,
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
        let session = self.session.lock().clone();
        match session {
            Some(s) if s.is_alive() => match s.open_tunnel(&authority, flow_id).await {
                Ok(t) => {
                    foxy_core::log::debug_at(
                        foxy_core::log::Layer::Transport,
                        format!(
                            "flow={flow_id} route=tunnel target={authority} established_ms={}",
                            started.elapsed().as_millis()
                        ),
                    );
                    self.record("tunnel", flow_id, &authority, "");
                    Ok(Box::new(t) as AnyStream)
                }
                Err(e) => {
                    if self.can_fallback() && should_fallback(&e) {
                        foxy_core::log::warn_at(
                            foxy_core::log::Layer::Session,
                            format!("flow={flow_id} route=direct-fallback target={authority} reason={e}"),
                        );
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
                    foxy_core::log::warn_at(
                        foxy_core::log::Layer::Session,
                        format!("flow={flow_id} route=direct-fallback target={authority} reason=no-usable-session"),
                    );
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
        self.dial_tunnel_flow(authority, foxy_core::log::next_flow_id())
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
        let session = self.session.lock().clone();
        match session {
            Some(s) if s.is_alive() => s
                .open_tunnel(&authority, flow_id)
                .await
                .map(|t| {
                    foxy_core::log::debug_at(
                        foxy_core::log::Layer::Transport,
                        format!(
                            "flow={flow_id} route=tun target={authority} established_ms={}",
                            started.elapsed().as_millis()
                        ),
                    );
                    self.record("tun", flow_id, &authority, "");
                    Box::new(t) as AnyStream
                })
                .map_err(|e| {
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
    foxy_core::log::debug_at(
        foxy_core::log::Layer::Network,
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
                foxy_core::log::debug_at(
                    foxy_core::log::Layer::Transport,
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
    pub tun_mode: bool,
    /// Optional DoH hostname override for TUN mode (empty = Mozilla default).
    pub doh_endpoint: String,
    pub latencies: std::collections::HashMap<String, i64>,
}

pub struct Engine {
    status: Mutex<Status>,
    session: Arc<Mutex<Option<Arc<MasqueSession>>>>,
    stats: Arc<Stats>,
    generation: Mutex<u64>,
    connect_cancel: Mutex<Option<(u64, tokio::sync::watch::Sender<bool>)>>,
    socks: Mutex<Option<SocksServer>>,
    http: Mutex<Option<HttpProxyServer>>,
    tun: Mutex<Option<crate::tun::TunHandle>>,
    /// A TUN adapter held back by the kill switch after a tunnel failure:
    /// routes and address stay in force, but the forwarder is stopped so
    /// packets are dropped. Released on an explicit disconnect or reconnect.
    blocked_tun: Mutex<Option<crate::tun::TunHandle>>,
    bypass: Arc<SharedBypass>,
    dialer: Arc<Dialer>,
    proxy_owned: Mutex<bool>,
    sysproxy: Mutex<crate::sysproxy::SystemProxy>,
    /// The configuration of the live connection. The edge closes idle
    /// sessions after a few minutes, so the engine has to be able to open a
    /// replacement without asking the user to connect again.
    last_config: Mutex<Option<ConnectConfig>>,
    /// Replacements whose new session died almost immediately. Reset by any
    /// session that lives for longer than [`RAPID_DEATH_WINDOW`] so a single
    /// unlucky reconnect cannot exhaust the budget.
    rapid_deaths: AtomicU32,
    /// The proxy pass of the live connection. Keeping it lets a rebuild
    /// re-dial the edge without a Guardian round trip, which matters because
    /// that control-plane request must not be routed into the dead tunnel.
    last_pass: Mutex<Option<foxy_auth::ProxyPassInfo>>,
    /// Background task that renews the proxy pass shortly before expiry.
    pass_renewal: Mutex<Option<tokio::task::AbortHandle>>,
}

/// How long the engine keeps trying to replace a closed upstream session
/// before it reports the failure to the user. The edge needs a moment to
/// release the previous connection, and a redial that starts too early is
/// answered with an immediate TLS EOF, so retries are spread over this
/// window instead of being burned in one burst.
const REBUILD_BUDGET: Duration = Duration::from_secs(60);

/// Grace period before the first replacement dial. The edge (or a local
/// resolver proxy) drops connections that arrive while the closed session is
/// still being torn down.
const REBUILD_FIRST_DELAY: Duration = Duration::from_millis(1200);

/// Upper bound for the exponential retry backoff.
const REBUILD_MAX_DELAY: Duration = Duration::from_secs(8);

/// A replacement session that dies within this window counts as a rapid
/// death; after [`MAX_RAPID_DEATHS`] the engine stops reconnecting.
const RAPID_DEATH_WINDOW: Duration = Duration::from_secs(15);

/// How many replacements may die right after being published before the
/// engine gives up instead of flapping forever.
const MAX_RAPID_DEATHS: u32 = 3;

impl Engine {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::new_inner())
    }

    fn new_inner() -> Self {
        let stats = Arc::new(Stats::new());
        let session: Arc<Mutex<Option<Arc<MasqueSession>>>> = Arc::new(Mutex::new(None));
        let bypass = Arc::new(SharedBypass::new(&[]));
        let dialer = Arc::new(Dialer::new(session.clone(), bypass.clone(), false));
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
            http: Mutex::new(None),
            tun: Mutex::new(None),
            blocked_tun: Mutex::new(None),
            bypass,
            dialer,
            proxy_owned: Mutex::new(false),
            sysproxy: Mutex::new(crate::sysproxy::SystemProxy::new()),
            last_config: Mutex::new(None),
            rapid_deaths: AtomicU32::new(0),
            last_pass: Mutex::new(None),
            pass_renewal: Mutex::new(None),
        }
    }

    pub fn status(&self) -> Status {
        let (active, total, up, down) = self.stats.snapshot();
        let mut st = self.status.lock().clone();
        st.active_conns = active;
        st.total_conns = total;
        st.bytes_up = up;
        st.bytes_down = down;
        st.route_events = self.dialer.recent_events();
        st
    }

    pub fn proxy_owned(&self) -> bool {
        *self.proxy_owned.lock()
    }

    pub fn set_proxy_owned(&self, owned: bool) {
        *self.proxy_owned.lock() = owned;
    }

    /// Drop a kill-switch block: remove the adapter and its routes, or just
    /// clear the flag when proxy mode was holding the system proxy.
    async fn release_kill_switch(&self) {
        self.dialer.set_blocked(false);
        let blocked = self.blocked_tun.lock().take();
        if let Some(tun) = blocked {
            tun.close().await;
        }
        self.update_status(|st| st.blocked = false);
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
            foxy_core::log::warn_at(
                foxy_core::log::Layer::Session,
                "direct fallback disabled because the kill switch is enabled",
            );
            cfg.direct_fallback = false;
        }
        self.dialer.set_blocked(false);
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let gen = {
            // The generation and status are changed together. Otherwise a
            // cancel could land between those two writes and the attempt
            // would continue with a stale generation.
            let mut generation = self.generation.lock();
            let mut status = self.status.lock();
            if status.state == ConnState::Connected || status.state == ConnState::Connecting {
                return Err(format!("already {}", status.state));
            }
            *generation += 1;
            let gen = *generation;
            *self.connect_cancel.lock() = Some((gen, cancel_tx));
            *status = Status {
                state: ConnState::Connecting,
                verifying: cfg.verify_exit,
                ..Default::default()
            };
            gen
        };
        foxy_core::log::info_at(
            foxy_core::log::Layer::Application,
            format!(
                "connection attempt started session={gen} transport={} mode={} socks_port={} http_port={}",
                cfg.transport,
                if cfg.tun_mode { "tun" } else { "proxy" },
                cfg.socks_port,
                cfg.http_port
            ),
        );
        self.bypass.rebuild(&cfg.bypass_domains);
        self.dialer.set_direct_fallback(cfg.direct_fallback);
        *self.last_config.lock() = None;
        *self.last_pass.lock() = None;
        self.stop_pass_renewal();
        self.rapid_deaths.store(0, Ordering::Relaxed);

        let result = self.connect_inner(cfg, gen, cancel_rx).await;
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
                if *self.generation.lock() == gen {
                    self.set_state(ConnState::Disconnected, None);
                }
                foxy_core::log::info_at(
                    foxy_core::log::Layer::Application,
                    format!("connection attempt cancelled session={gen}"),
                );
                Ok(())
            }
            Err(e) => {
                foxy_core::log::error_at(
                    foxy_core::log::Layer::Application,
                    format!("connection failed session={gen}: {e}"),
                );
                // A cancelled or superseded attempt must not overwrite the
                // state of a newer connection, and it must not tear down the
                // newer attempt's listeners.
                if *self.generation.lock() == gen {
                    self.set_state(ConnState::Error, Some(e.clone()));
                    self.teardown_listeners().await;
                }
                Err(e)
            }
        }
    }

    pub fn cancel(&self) {
        // Use the same lock order as connect publication: generation, then
        // status. If the attempt finishes first, cancel observes Connected
        // and does nothing; if cancel wins, the attempt cannot publish a
        // connected session afterwards.
        let mut generation = self.generation.lock();
        let mut status = self.status.lock();
        if status.state != ConnState::Connecting {
            return;
        }
        *generation += 1;
        *status = Status {
            state: ConnState::Disconnected,
            ..Default::default()
        };
        if let Some((_, tx)) = self.connect_cancel.lock().take() {
            let _ = tx.send(true);
        }
        drop(status);
        drop(generation);
        foxy_core::log::info_at(
            foxy_core::log::Layer::Application,
            "connection attempt cancelled by the user".to_string(),
        );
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

        // Resolve location.
        let location = match cfg.location.clone() {
            Some(l) if !l.host.is_empty() => l,
            _ => {
                foxy_core::log::info_at(
                    foxy_core::log::Layer::Network,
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
        foxy_core::log::info_at(
            foxy_core::log::Layer::Network,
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

        // Proxy pass (Guardian), with activate retry on token-invalid. The
        // request is dropped immediately when the user cancels instead of
        // continuing in the background and publishing a late session.
        let pass = tokio::select! {
            _ = cancel_rx.changed() => return Err("cancelled".to_string()),
            result = fetch_pass_with_retry(&cfg.auth.access_token) => result?,
        };
        if self.cancelled(gen, &mut cancel_rx).await {
            return Err("cancelled".to_string());
        }
        foxy_core::log::info_at(
            foxy_core::log::Layer::Session,
            format!(
                "session={gen} proxy pass obtained expires={} quota_left={} quota_max={} token=<redacted>",
                pass.expires_at().to_rfc3339(),
                foxy_core::parse_quota(&pass.quota_left),
                foxy_core::parse_quota(&pass.quota_max)
            ),
        );

        let dial = tokio::time::timeout(
            Duration::from_secs(30),
            dial_h2(&edge, &pass.raw_token, Duration::from_secs(30)),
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
        foxy_core::log::info_at(
            foxy_core::log::Layer::Presentation,
            format!(
                "session={gen} edge transport ready protocol=h2 host={} port={}",
                edge.host, edge.port
            ),
        );

        // Local listeners (retry one alternate port like Go when busy).
        let mut socks = bind_socks(cfg.socks_port, self.dialer.clone(), self.stats.clone()).await?;
        if self.cancelled(gen, &mut cancel_rx).await {
            socks.close().await;
            return Err("cancelled".to_string());
        }
        let mut http = bind_http(cfg.http_port, self.dialer.clone(), self.stats.clone()).await?;
        if self.cancelled(gen, &mut cancel_rx).await {
            socks.close().await;
            http.close().await;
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
                socks.close().await;
                http.close().await;
                return Err("cancelled".to_string());
            }
            *self.session.lock() = Some(session.clone());
            match crate::tun::start_tun(
                self.dialer.clone(),
                self.stats.clone(),
                edge.ips.clone(),
                cfg.kill_switch,
                &cfg.doh_endpoint,
            )
            .await
            {
                Ok(h) => Some(h),
                Err(e) => {
                    // Tear down listeners before failing the connect.
                    socks.close().await;
                    http.close().await;
                    let mut current = self.session.lock();
                    if current
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &session))
                    {
                        *current = None;
                    }
                    return Err(format!("TUN mode: {e}"));
                }
            }
        } else {
            None
        };

        let socks_addr = socks.addr().map(|a| a.to_string()).unwrap_or_default();
        let http_addr = http.addr().map(|a| a.to_string()).unwrap_or_default();
        socks.start();
        http.start();

        if !session.is_alive() {
            socks.close().await;
            http.close().await;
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
        let mut socks = Some(socks);
        let mut http = Some(http);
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
                *self.socks.lock() = socks.take();
                *self.http.lock() = http.take();
                *self.tun.lock() = tun_handle.take();
                status.state = ConnState::Connected;
                status.error = None;
                status.location = Some(location.clone());
                status.socks_addr = Some(socks_addr.clone());
                status.http_addr = Some(http_addr.clone());
                status.expires_at = Some(expires.clone());
                status.connected_at = Some(connected_at);
                status.quota_max = Some(foxy_core::parse_quota(&pass.quota_max));
                status.quota_left = Some(foxy_core::parse_quota(&pass.quota_left));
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
        // A successful connection ends any kill-switch block held from a
        // previous failure. TUN mode does not use the system proxy, so clear
        // one left pointing at dead local listeners when switching modes.
        if cfg.tun_mode && self.proxy_owned() {
            self.sysproxy.lock().restore();
            self.set_proxy_owned(false);
        }
        self.release_kill_switch().await;
        // TUN mode carries IPv4 only and installs no OS-level IPv6 block. The
        // UI must not claim full kill-switch protection while IPv6 traffic
        // can still leave via the physical adapter.
        #[cfg(target_os = "windows")]
        let ipv6_unprotected = cfg.tun_mode && cfg.kill_switch;
        #[cfg(not(target_os = "windows"))]
        let ipv6_unprotected = false;
        self.update_status(|st| st.ipv6_unprotected = ipv6_unprotected);

        foxy_core::log::info_at(
            foxy_core::log::Layer::Application,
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
        *self.last_pass.lock() = Some(pass.clone());
        self.rapid_deaths.store(0, Ordering::Relaxed);
        self.watch_session(gen, session.clone());
        self.spawn_pass_renewal(gen, pass.clone(), cfg.auth.access_token.clone());

        // System proxy (proxy mode only; TUN captures at L3 instead). Keep
        // the generation lock while applying it so a concurrent disconnect
        // cannot restore the old proxy and then have this stale attempt
        // enable it again afterwards.
        if !cfg.tun_mode && cfg.set_system_proxy {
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
            if let Err(e) = self.sysproxy.lock().apply("127.0.0.1", http_port) {
                foxy_core::log::warn_at(
                    foxy_core::log::Layer::Platform,
                    format!("setting system proxy failed: {e}"),
                );
            } else {
                self.set_proxy_owned(true);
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
        if !verify {
            self.update_status(|st| {
                st.verifying = false;
                st.exit_error = None;
            });
            return;
        }
        let eng = self.clone();
        let proxy_addr = self.status.lock().http_addr.clone().unwrap_or_default();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let result = verify_exit_through_proxy(&proxy_addr).await;
            if *eng.generation.lock() != gen {
                // The tunnel was disconnected or replaced while the probe
                // was in flight. Its answer belongs to an old session and
                // must not overwrite the current status.
                return;
            }
            match result {
                Ok((ip, country, ms)) => {
                    eng.update_status(|st| {
                        st.exit_ip = Some(ip.clone());
                        st.exit_country = country;
                        st.exit_latency_ms = ms;
                        st.exit_error = None;
                        st.verifying = false;
                    });
                    foxy_core::log::info_at(
                        foxy_core::log::Layer::Network,
                        format!("exit verified through the tunnel: {ip}"),
                    );
                }
                Err(e) => {
                    eng.update_status(|st| {
                        st.exit_ip = None;
                        st.exit_country = None;
                        st.exit_latency_ms = None;
                        st.exit_error = Some(e.clone());
                        st.verifying = false;
                    });
                    foxy_core::log::warn_at(
                        foxy_core::log::Layer::Network,
                        format!("exit verification through the tunnel failed: {e}"),
                    );
                }
            }
        });
    }

    /// Watch the exact HTTP/2 session that was published for this
    /// generation. A stale session can finish after a replacement connect;
    /// the pointer and generation checks ensure it cannot tear down the
    /// newer connection.
    fn watch_session(self: &Arc<Self>, gen: u64, session: Arc<MasqueSession>) {
        let mut dead = session.dead_receiver();
        let engine = self.clone();
        let born = std::time::Instant::now();
        tokio::spawn(async move {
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
            foxy_core::log::warn_at(
                foxy_core::log::Layer::Session,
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
            foxy_core::log::error_at(
                foxy_core::log::Layer::Session,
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
        foxy_core::log::warn_at(
            foxy_core::log::Layer::Session,
            format!(
                "session={gen} upstream edge closed after {}s; replacing the upstream session",
                lived.as_secs()
            ),
        );
        self.update_status(|status| {
            status.state = ConnState::Connecting;
            status.error = None;
        });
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

        self.teardown_after_edge_failure(gen, &session, "the VPN edge connection closed")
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
        {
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
            *current = None;
        }
        let kill_switch = self
            .last_config
            .lock()
            .as_ref()
            .is_some_and(|cfg| cfg.kill_switch);
        self.update_status(|status| {
            status.state = ConnState::Error;
            status.error = Some(if kill_switch {
                format!("{message}; traffic is blocked (kill switch)")
            } else {
                message.to_string()
            });
            status.verifying = false;
        });
        foxy_core::log::error_at(
            foxy_core::log::Layer::Session,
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
                self.update_status(|st| st.blocked = true);
                foxy_core::log::error_at(
                    foxy_core::log::Layer::Session,
                    "kill switch: TUN routes stay up but traffic is blocked until reconnect or disconnect",
                );
            } else {
                tun.close().await;
            }
        }
        self.teardown_listeners().await;
        if !kill_switch {
            self.sysproxy.lock().restore();
            self.set_proxy_owned(false);
        } else if !self.tun.lock().is_some() && !self.blocked_tun.lock().is_some() {
            // Proxy mode: leave the system proxy pointing at the dead local
            // listeners so proxy-aware apps cannot silently go direct.
            self.dialer.set_blocked(true);
            self.update_status(|st| st.blocked = true);
            foxy_core::log::error_at(
                foxy_core::log::Layer::Session,
                "kill switch: the system proxy is left pointing at the stopped local proxy",
            );
        }
        self.last_config.lock().take();
        self.last_pass.lock().take();
        self.stop_pass_renewal();
        self.stats.reset();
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

        let budget_end = std::time::Instant::now() + REBUILD_BUDGET;
        let mut delay = REBUILD_FIRST_DELAY;
        let mut attempt = 0u32;
        loop {
            // The edge needs a moment before it accepts a replacement; a
            // dial fired the instant the old socket died is answered with an
            // immediate TLS EOF. Back off exponentially inside the budget.
            tokio::time::sleep(delay).await;
            if *self.generation.lock() != gen {
                return false;
            }
            attempt += 1;
            match self.dial_edge(&cfg, &location, &mut pass).await {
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
                            true
                        }
                    };
                    if !published {
                        session.close();
                        return false;
                    }
                    let Some(pass) = pass.clone() else {
                        session.close();
                        return false;
                    };

                    *self.last_pass.lock() = Some(pass.clone());
                    self.update_status(|status| {
                        status.state = ConnState::Connected;
                        status.error = None;
                        status.expires_at = Some(pass.expires_at().to_rfc3339());
                        status.quota_max = Some(foxy_core::parse_quota(&pass.quota_max));
                        status.quota_left = Some(foxy_core::parse_quota(&pass.quota_left));
                        status.quota_reset = if pass.quota_reset.is_empty() {
                            None
                        } else {
                            Some(pass.quota_reset.clone())
                        };
                        status.verifying = cfg.verify_exit;
                    });
                    foxy_core::log::info_at(
                        foxy_core::log::Layer::Session,
                        format!(
                            "session={gen} upstream edge replaced host={} attempts={attempt} expires={}",
                            location.host,
                            pass.expires_at().to_rfc3339()
                        ),
                    );
                    self.watch_session(gen, session);
                    // Renew the pass before it runs out so the next
                    // replacement never has to depend on Guardian at the
                    // worst possible moment.
                    self.spawn_pass_renewal(gen, pass, cfg.auth.access_token.clone());
                    // The exit address can change with a new upstream.
                    self.spawn_exit_verification(gen, cfg.verify_exit);
                    return true;
                }
                Err(error) => {
                    foxy_core::log::warn_at(
                        foxy_core::log::Layer::Session,
                        format!(
                            "session={gen} upstream replacement attempt={attempt} failed: {error}"
                        ),
                    );
                }
            }
            let now = std::time::Instant::now();
            if now + delay >= budget_end {
                break;
            }
            delay = (delay * 2).min(REBUILD_MAX_DELAY);
        }

        foxy_core::log::error_at(
            foxy_core::log::Layer::Session,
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
        cfg: &ConnectConfig,
        location: &Location,
        pass: &mut Option<foxy_auth::ProxyPassInfo>,
    ) -> Result<MasqueSession, String> {
        // Refresh while there is still a comfortable margin, so a slow
        // control plane never leaves a dial with an expired token.
        let needs_refresh = pass.as_ref().is_none_or(|pass| {
            // Mirrors the Go controller's `proxyPassRebuildMargin`: a pass
            // this close to expiry would be refused moments after the new
            // session is up, so try Guardian first.
            pass.expires_at() <= chrono::Utc::now() + chrono::Duration::seconds(60)
        });
        if needs_refresh {
            match tokio::time::timeout(
                Duration::from_secs(15),
                fetch_pass_with_retry(&cfg.auth.access_token),
            )
            .await
            {
                Ok(Ok(fresh)) => {
                    *self.last_pass.lock() = Some(fresh.clone());
                    *pass = Some(fresh);
                }
                Ok(Err(error)) => foxy_core::log::warn_at(
                    foxy_core::log::Layer::Session,
                    format!("proxy pass refresh failed: {error}"),
                ),
                Err(_) => foxy_core::log::warn_at(
                    foxy_core::log::Layer::Session,
                    "proxy pass refresh timed out".to_string(),
                ),
            }
        }

        let active = pass
            .as_ref()
            .ok_or_else(|| "no proxy pass available".to_string())?;
        if active.expires_at() <= chrono::Utc::now() {
            return Err("the proxy pass expired before the edge could be reached".to_string());
        }
        // Re-resolve for every attempt: a previous address may have been a
        // transient or synthetic answer.
        let edge = crate::masque::normalize_proxy_url(&location.host)
            .await
            .map_err(|e| format!("invalid edge address: {e}"))?;
        match tokio::time::timeout(
            Duration::from_secs(20),
            dial_h2(&edge, &active.raw_token, Duration::from_secs(20)),
        )
        .await
        {
            Ok(Ok(session)) => Ok(session),
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Err("edge dial timed out".to_string()),
        }
    }

    /// Refresh the proxy pass shortly before it expires. The pass is only
    /// used for a future dial, so renewing it never disturbs the live
    /// session; it just means the next edge reconnect needs no Guardian
    /// round trip.
    fn spawn_pass_renewal(
        self: &Arc<Self>,
        gen: u64,
        pass: foxy_auth::ProxyPassInfo,
        access_token: String,
    ) {
        let engine = self.clone();
        let handle = tokio::spawn(async move {
            let expires = pass.expires_at();
            // Renew two minutes before expiry, like the Go controller
            // (`proxyPassRenewLead`), then retry every 30 s until it works.
            let mut renew_at = expires - chrono::Duration::seconds(120);
            loop {
                let now = chrono::Utc::now();
                if now > expires + chrono::Duration::seconds(120) {
                    // Nothing usable left to renew; a rebuild fetches a
                    // fresh pass if the session is still wanted.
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
                match tokio::time::timeout(
                    Duration::from_secs(15),
                    fetch_pass_with_retry(&access_token),
                )
                .await
                {
                    Ok(Ok(fresh)) => {
                        if *engine.generation.lock() != gen {
                            break;
                        }
                        *engine.last_pass.lock() = Some(fresh.clone());
                        engine.update_status(|status| {
                            status.expires_at = Some(fresh.expires_at().to_rfc3339());
                            status.quota_max = Some(foxy_core::parse_quota(&fresh.quota_max));
                            status.quota_left = Some(foxy_core::parse_quota(&fresh.quota_left));
                            status.quota_reset = if fresh.quota_reset.is_empty() {
                                None
                            } else {
                                Some(fresh.quota_reset.clone())
                            };
                        });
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
                        foxy_core::log::info_at(
                            foxy_core::log::Layer::Session,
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
                        break;
                    }
                    Ok(Err(error)) => foxy_core::log::warn_at(
                        foxy_core::log::Layer::Session,
                        format!("session={gen} proxy pass renewal failed: {error}"),
                    ),
                    Err(_) => foxy_core::log::warn_at(
                        foxy_core::log::Layer::Session,
                        format!("session={gen} proxy pass renewal timed out"),
                    ),
                }
                renew_at = chrono::Utc::now() + chrono::Duration::seconds(30);
            }
        });
        let mut slot = self.pass_renewal.lock();
        if let Some(previous) = slot.take() {
            previous.abort();
        }
        *slot = Some(handle.abort_handle());
    }

    /// Stop the background pass renewal (disconnect and hard failures).
    fn stop_pass_renewal(&self) {
        if let Some(handle) = self.pass_renewal.lock().take() {
            handle.abort();
        }
    }

    pub async fn disconnect(&self) {
        // An explicit disconnect is the one path allowed to lift a kill-switch
        // block: the user asked for direct access again.
        self.release_kill_switch().await;
        *self.generation.lock() += 1;
        if let Some((_, tx)) = self.connect_cancel.lock().take() {
            let _ = tx.send(true);
        }
        // Order matters (Go): upstream first so CONNECTs fail fast. The
        // explicit close also aborts a CONNECT future that still owns a
        // session clone after the engine released its own reference.
        let session = self.session.lock().take();
        if let Some(session) = &session {
            session.close();
        }
        drop(session);
        let tun = self.tun.lock().take();
        if let Some(t) = tun {
            t.close().await;
        }
        self.teardown_listeners().await;
        self.sysproxy.lock().restore();
        self.set_proxy_owned(false);
        self.last_config.lock().take();
        self.last_pass.lock().take();
        self.stop_pass_renewal();
        self.rapid_deaths.store(0, Ordering::Relaxed);
        self.stats.reset();
        *self.status.lock() = Status {
            state: ConnState::Disconnected,
            ..Default::default()
        };
        foxy_core::log::info_at(
            foxy_core::log::Layer::Application,
            "tunnel disconnected and local listeners stopped".to_string(),
        );
    }

    async fn teardown_listeners(&self) {
        // Tear down the upstream first so in-flight CONNECTs fail at once.
        // This also matches the lock order used when a connection is
        // published (session, then listeners).
        *self.session.lock() = None;
        let socks = self.socks.lock().take();
        let http = self.http.lock().take();
        if let Some(s) = socks {
            s.close().await;
        }
        if let Some(h) = http {
            h.close().await;
        }
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new_inner()
    }
}

async fn fetch_pass_with_retry(access: &str) -> Result<foxy_auth::ProxyPassInfo, String> {
    match guardian::fetch_proxy_pass(access).await {
        Ok(p) => Ok(p),
        Err(guardian::GuardianError::TokenInvalid(_, _)) => {
            foxy_core::log::info_at(
                foxy_core::log::Layer::Security,
                "Guardian rejected the access token; activating the account".to_string(),
            );
            let _ = guardian::activate_guardian(access).await;
            guardian::fetch_proxy_pass(access)
                .await
                .map_err(map_guardian_err)
        }
        Err(e) => Err(map_guardian_err(e)),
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

/// Probe the public exit through the local HTTP proxy. The proxy's CONNECT
/// path opens the destination inside the live MASQUE session, so this proves
/// the data path rather than the machine's direct connection.
async fn verify_exit_through_proxy(
    proxy_addr: &str,
) -> Result<(String, Option<String>, Option<i64>), String> {
    if proxy_addr.is_empty() {
        return Err("the local HTTP proxy is not available".to_string());
    }
    let started = std::time::Instant::now();
    let proxy = reqwest::Proxy::all(format!("http://{proxy_addr}"))
        .map_err(|e| format!("could not configure the exit probe proxy: {e}"))?;
    let client = reqwest::Client::builder()
        .proxy(proxy)
        // The probe terminates TLS on this side of the local proxy, so it must
        // use the same in-process roots as the control plane: the platform
        // verifier adds seconds to the connect it is supposed to measure.
        .use_preconfigured_tls(
            foxy_auth::tls::verified_config()
                .map_err(|e| format!("could not prepare the exit probe TLS config: {e}"))?,
        )
        .timeout(Duration::from_secs(12))
        .build()
        .map_err(|e| format!("could not create the exit probe client: {e}"))?;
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
