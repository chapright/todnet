//! MASQUE CONNECT over HTTP/2 to Mozilla's Fastly edges.
//!
//! Wire format matches Go `internal/engine/session.go` (`h2Session`):
//! TLS to the edge with ALPN `h2`, then per-target
//! `CONNECT http://<authority>` requests carrying
//! `Proxy-Authorization: Bearer <proxy-pass>`; DATA frames in both
//! directions are the raw TCP byte stream to the destination.
//!
//! HTTP/3 (QUIC) is not implemented in this Rust build: `transport = "h3"`
//! reports an honest error, and `transport = "auto"` uses HTTP/2 (which is
//! what Mozilla's edges accept for CONNECT on port 2499).

use std::fmt;
use std::future::Future as _;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;

/// Local hard cap on simultaneously open CONNECT streams. A hostile local
/// client could otherwise open unlimited streams, each with a large H2
/// receive window, and exhaust memory or get the whole edge rate-limited.
const LOCAL_MAX_CONNECT_STREAMS: usize = 128;

/// SPD-W-04: when the stream gate is full, wait this long for a closing
/// tunnel before failing the flow with a retryable error. Browsers burst
/// connections, so transient churn gets a short grace; a long-lived
/// saturation fails fast instead of parking the flow for the whole session
/// timeout inside the H2 driver.
const STREAM_SLOT_GRACE: Duration = Duration::from_secs(1);

#[derive(thiserror::Error)]
pub enum MasqueError {
    #[error("proxy did not negotiate HTTP/2")]
    Http2Unavailable,
    #[error("proxy CONNECT failed: {status}{}", rejection_suffix(body))]
    ConnectRejected { status: u16, body: String },
    #[error("proxy CONNECT timed out after {0:?}")]
    OpenTimeout(Duration),
    #[error("upstream proxy concurrent stream limit reached (limit={limit})")]
    StreamLimit { limit: usize },
    #[error("no usable upstream proxy session")]
    NoSession,
    #[error("upstream proxy session became unhealthy: {0}")]
    Unhealthy(String),
    #[error("{0}")]
    Other(#[from] anyhow::Error),
}

/// Suffix for a rejected CONNECT carrying the edge's reason (e.g. Fastly's
/// "Destination Port Prohibited"). The body is remote-controlled, so it is
/// flattened to one line before it can reach a log line or the UI — without
/// it, every 502 looks identical and `explain_dial_error` can never tell an
/// egress-policy refusal from an unreachable destination.
fn rejection_suffix(body: &str) -> String {
    let one_line: String = body
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let one_line = one_line.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.is_empty() {
        String::new()
    } else {
        format!(": {one_line}")
    }
}

/// Translates an RFC 9209 `Proxy-Status` token from a refused CONNECT into
/// the phrasing `explain_dial_error` recognizes. MASQUE edges signal egress
/// refusals (destination IP/port prohibited) in this header, often with an
/// empty body — reading only the body made every refusal a bare "502".
fn proxy_status_phrase(value: &str) -> String {
    let lower = value.to_ascii_lowercase();
    if lower.contains("destination_port_prohibited") {
        "Destination Port Prohibited".to_string()
    } else if lower.contains("destination_ip_prohibited") {
        "Destination IP Prohibited".to_string()
    } else {
        value
            .chars()
            .take(256)
            .filter(|c| !c.is_control())
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }
}

impl fmt::Debug for MasqueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MasqueError::Http2Unavailable => f.write_str("MasqueError::Http2Unavailable"),
            MasqueError::ConnectRejected { status, .. } => f
                .debug_struct("MasqueError::ConnectRejected")
                .field("status", status)
                .finish(),
            MasqueError::OpenTimeout(duration) => f
                .debug_tuple("MasqueError::OpenTimeout")
                .field(duration)
                .finish(),
            MasqueError::StreamLimit { limit } => f
                .debug_struct("MasqueError::StreamLimit")
                .field("limit", limit)
                .finish(),
            MasqueError::NoSession => f.write_str("MasqueError::NoSession"),
            MasqueError::Unhealthy(reason) => f
                .debug_tuple("MasqueError::Unhealthy")
                .field(reason)
                .finish(),
            MasqueError::Other(error) => f.debug_tuple("MasqueError::Other").field(error).finish(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct EdgeAddr {
    pub host: String,
    pub port: u16,
    pub ips: Vec<std::net::IpAddr>,
}

pub async fn normalize_proxy_url(host: &str) -> anyhow::Result<EdgeAddr> {
    let host = host.trim();
    anyhow::ensure!(!host.is_empty(), "empty proxy address");
    let (hostname, port) = if let Some(rest) = host
        .strip_prefix("https://")
        .or_else(|| host.strip_prefix("http://"))
    {
        // strip path
        let rest = rest.split('/').next().unwrap_or(rest);
        split_host_port(rest, 443)?
    } else if let Some(v6) = host.strip_prefix('[') {
        // [ipv6]:port or [ipv6]
        let end = v6
            .find(']')
            .ok_or_else(|| anyhow::anyhow!("invalid proxy address {host:?}"))?;
        let ip = &v6[..end];
        let rest = &v6[end + 1..];
        let port = if let Some(port) = rest.strip_prefix(':') {
            port.parse::<u16>().unwrap_or(443)
        } else {
            443
        };
        (ip.to_string(), port)
    } else {
        split_host_port(host, 443)?
    };
    // Resolve now, while no tunnel exists (used for rebuilds in TUN mode).
    // Async resolution keeps a stalled resolver from blocking a Tokio worker.
    // SPD-W-02: cap the lookup at ~5 s — an unbounded resolver await on the
    // connect path made a sick resolver cost its full OS timeout (tens of
    // seconds) before any TLS attempt could start. On timeout we proceed
    // with no IPs, exactly like a lookup failure (dial falls back to the
    // hostname / cached rebuild IPs).
    let resolve_started = std::time::Instant::now();
    let lookup = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::net::lookup_host((hostname.clone(), port)),
    )
    .await;
    let mut ips = match lookup {
        Ok(Ok(addrs)) => addrs.map(|a| a.ip()).collect::<Vec<_>>(),
        Ok(Err(e)) => {
            tod_core::log::debug_at(
                tod_core::log::Layer::Network,
                format!("edge DNS host={hostname} failed: {e}"),
            );
            Vec::new()
        }
        Err(_) => {
            tod_core::log::debug_at(
                tod_core::log::Layer::Network,
                format!("edge DNS host={hostname} timed out after 5s"),
            );
            Vec::new()
        }
    };
    // Globally routable addresses first (a fake-IP resolver may mix
    // 198.18/15 placeholders into the answer — those only exist inside
    // that other tunnel and TLS-dialling them fails), then IPv4 before
    // IPv6 (a blackholed IPv6 route otherwise pays the TCP timeout
    // before the IPv4 address is tried).
    ips.sort_by_key(|ip| (!crate::addressing::is_global(*ip), !ip.is_ipv4()));
    tod_core::log::debug_at(
        tod_core::log::Layer::Network,
        format!(
            "edge DNS host={hostname} port={port} addresses={} resolve_ms={}",
            ips.len(),
            resolve_started.elapsed().as_millis()
        ),
    );
    Ok(EdgeAddr {
        host: hostname,
        port,
        ips,
    })
}

/// Validate and canonicalize a destination authority before it is logged or
/// sent to the edge. URI userinfo is rejected rather than forwarded, and
/// IPv6 literals always use the bracketed authority form.
fn canonical_authority(authority: &str) -> Result<String, MasqueError> {
    let (host, port) = crate::bypass::split_authority(authority, 0)
        .ok_or_else(|| MasqueError::Other(anyhow::anyhow!("invalid destination authority")))?;
    if port == 0 {
        return Err(MasqueError::Other(anyhow::anyhow!(
            "invalid destination authority"
        )));
    }
    if host.contains(':') {
        Ok(format!("[{host}]:{port}"))
    } else {
        Ok(format!("{host}:{port}"))
    }
}

fn split_host_port(s: &str, default: u16) -> anyhow::Result<(String, u16)> {
    // Bare IPv6 without brackets is treated as a host on the default port.
    if s.chars().filter(|c| *c == ':').count() > 1 && !s.starts_with('[') {
        return Ok((s.to_string(), default));
    }
    if let Some((h, p)) = s.rsplit_once(':') {
        if let Ok(port) = p.parse::<u16>() {
            return Ok((h.to_string(), port));
        }
    }
    Ok((s.to_string(), default))
}

struct H2Handle {
    sender: h2::client::SendRequest<Bytes>,
    alive: Arc<AtomicBool>,
    token: Arc<parking_lot::Mutex<String>>,
    /// Cached `Bearer <token>` header value, keyed by the token string so a
    /// renewed pass invalidates it automatically. Avoids a format! +
    /// HeaderValue conversion + token clone on every CONNECT.
    auth_cache: parking_lot::Mutex<Option<(String, http::HeaderValue)>>,
    in_flight: Arc<AtomicI64>,
    /// SPD-W-04: CONNECT stream gate clamped to the peer's advertised
    /// SETTINGS_MAX_CONCURRENT_STREAMS (bounded by the local 128 cap).
    gate: Arc<StreamGate>,
    next_stream: AtomicU64,
    proxy_host: String,
    timeout: Duration,
    conn_abort: tokio::task::AbortHandle,
    keepalive_abort: tokio::task::AbortHandle,
    /// Wakes the keepalive loop immediately after a CONNECT timeout so a
    /// silently wedged HTTP/2 session is probed and replaced promptly instead
    /// of waiting for the next periodic tick.
    probe_notify: Arc<tokio::sync::Notify>,
    /// Set by forced probes (OS wake / network change): bypasses the
    /// keepalive loop's PROBE_DEBOUNCE so a handover probe is never silently
    /// dropped because a ping succeeded on the old network moments earlier.
    probe_force: Arc<AtomicBool>,
    /// Android: raw fd of the underlying edge TCP socket, so it can be
    /// (re-)protected after the VpnService TUN comes up — protecting
    /// before any VPN exists does not stick when routes later change.
    #[cfg(target_os = "android")]
    edge_fd: Option<std::os::unix::io::RawFd>,
}

/// SPD-W-04: per-session CONNECT stream gate. The effective limit is the
/// smaller of `LOCAL_MAX_CONNECT_STREAMS` and the peer's advertised
/// `SETTINGS_MAX_CONCURRENT_STREAMS`. The gate is a tiny mutex + Notify
/// rather than a fixed-size semaphore because the peer limit is learned
/// dynamically from the HTTP/2 connection and may be smaller than 128.
struct StreamGate {
    active: parking_lot::Mutex<usize>,
    limit: std::sync::atomic::AtomicUsize,
    changed: tokio::sync::Notify,
}

struct StreamPermit {
    gate: Arc<StreamGate>,
}

impl Drop for StreamPermit {
    fn drop(&mut self) {
        {
            let mut active = self.gate.active.lock();
            *active = active.saturating_sub(1);
        }
        self.gate.changed.notify_waiters();
    }
}

enum TryAcquire {
    Acquired(StreamPermit),
    Full { active: usize, limit: usize },
    NoStreams,
}

enum SlotError {
    NoStreams,
    Full { active: usize, limit: usize },
}

impl StreamGate {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            active: parking_lot::Mutex::new(0),
            limit: std::sync::atomic::AtomicUsize::new(LOCAL_MAX_CONNECT_STREAMS),
            changed: tokio::sync::Notify::new(),
        })
    }

    fn effective_limit(&self) -> usize {
        self.limit.load(Ordering::Relaxed)
    }

    /// Mirrors h2's current peer `MAX_CONCURRENT_STREAMS`. Returns the new
    /// effective limit when it changed. A value of 0 means the edge allows
    /// no new CONNECT streams.
    fn set_peer_limit(&self, remote: usize) -> Option<usize> {
        let effective = remote.min(LOCAL_MAX_CONNECT_STREAMS);
        let previous = self.limit.swap(effective, Ordering::Relaxed);
        if previous != effective {
            self.changed.notify_waiters();
            Some(effective)
        } else {
            None
        }
    }

    fn try_acquire(self: &Arc<Self>) -> TryAcquire {
        let limit = self.effective_limit();
        if limit == 0 {
            return TryAcquire::NoStreams;
        }
        let mut active = self.active.lock();
        if *active < limit {
            *active += 1;
            TryAcquire::Acquired(StreamPermit { gate: self.clone() })
        } else {
            TryAcquire::Full {
                active: *active,
                limit,
            }
        }
    }

    #[cfg(test)]
    fn active(&self) -> usize {
        *self.active.lock()
    }
}

/// Waits for a CONNECT stream slot within a short grace period, failing
/// fast with a retryable limit error instead of queueing inside h2 until
/// the session timeout.
async fn acquire_stream_slot(
    gate: &Arc<StreamGate>,
    deadline: tokio::time::Instant,
) -> Result<StreamPermit, SlotError> {
    let wait_deadline = deadline.min(tokio::time::Instant::now() + STREAM_SLOT_GRACE);
    loop {
        let notified = gate.changed.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        match gate.try_acquire() {
            TryAcquire::Acquired(permit) => return Ok(permit),
            TryAcquire::NoStreams => return Err(SlotError::NoStreams),
            TryAcquire::Full { active, limit } => {
                if tokio::time::timeout_at(wait_deadline, notified)
                    .await
                    .is_err()
                {
                    return Err(SlotError::Full { active, limit });
                }
            }
        }
    }
}

/// Drives the h2 connection while mirroring the peer's advertised
/// `MAX_CONCURRENT_STREAMS` into the stream gate.
async fn drive_h2_connection<T>(
    connection: h2::client::Connection<T, Bytes>,
    gate: Arc<StreamGate>,
    host: String,
) -> Result<(), h2::Error>
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let mut connection = Box::pin(connection);
    let mut last_remote = usize::MAX;
    std::future::poll_fn(move |cx| {
        let result = connection.as_mut().poll(cx);
        let remote = connection.max_concurrent_send_streams();
        if remote != last_remote {
            last_remote = remote;
            if let Some(effective) = gate.set_peer_limit(remote) {
                let remote_label = if remote == usize::MAX {
                    "unbounded".to_string()
                } else {
                    remote.to_string()
                };
                tod_core::log::info_at(
                    tod_core::log::Layer::Presentation,
                    format!(
                        "HTTP/2 peer MAX_CONCURRENT_STREAMS={remote_label} effective_limit={effective} host={host}"
                    ),
                );
            }
        }
        result
    })
    .await
}

impl H2Handle {
    pub fn auth_header(&self) -> http::HeaderValue {
        let token = self.token.lock();
        let mut cache = self.auth_cache.lock();
        if let Some((cached_token, value)) = cache.as_ref() {
            if *cached_token == *token {
                return value.clone();
            }
        }
        let value = http::HeaderValue::from_str(&format!("Bearer {token}"))
            .unwrap_or_else(|_| http::HeaderValue::from_static("Bearer "));
        *cache = Some((token.clone(), value.clone()));
        value
    }
    pub fn set_token(&self, t: String) {
        *self.token.lock() = t;
    }
    pub fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// Abort the HTTP/2 driver independently of the last `Arc` reference.
    /// A pending CONNECT owns a session clone, so relying on `Drop` alone
    /// can leave that CONNECT waiting forever after disconnect.
    fn abort(&self) {
        self.alive.store(false, Ordering::Relaxed);
        self.keepalive_abort.abort();
        self.conn_abort.abort();
    }
}

/// Decrements the pending-CONNECT counter even when the setup future is
/// cancelled by disconnect or a request timeout.
struct InFlightGuard {
    counter: Arc<AtomicI64>,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::Relaxed);
    }
}

#[allow(dead_code)]
pub struct MasqueSession {
    handle: Arc<H2Handle>,
    conn: tokio::task::JoinHandle<()>,
    keepalive: tokio::task::JoinHandle<()>,
    watch_dead: tokio::sync::watch::Receiver<bool>,
    dead_tx: tokio::sync::watch::Sender<bool>,
    /// The edge answered a CONNECT with 401/407: it no longer accepts the
    /// proxy pass this session was built with. A replacement must fetch a
    /// new pass instead of dialling with the rejected one.
    pass_rejected: AtomicBool,
}

/// HTTP/2 client settings for the edge connection. The connection-level
/// window is separate from the per-stream one and defaults to 64KB
/// *shared by every stream*: aggregate throughput is then capped at
/// ~64KB per edge RTT (~300KB/s to a European edge), and DATA queued
/// inside the h2 layer for slow readers holds that capacity hostage for
/// all other streams — downloads stall together with connections sitting
/// "active" but transferring nothing. Advertise a window sized for a
/// high-BDP path; total in-flight receive buffering stays bounded by it.
fn client_builder() -> h2::client::Builder {
    // Android phones have far less RAM headroom for in-flight buffering:
    // advertise a smaller window there (1MiB stream / 8MiB connection).
    let (stream_window, conn_window) = if cfg!(target_os = "android") {
        (1024 * 1024, 8 * 1024 * 1024)
    } else {
        (4 * 1024 * 1024, 32 * 1024 * 1024)
    };
    let mut builder = h2::client::Builder::new();
    builder
        .initial_window_size(stream_window)
        .initial_connection_window_size(conn_window)
        .max_header_list_size(16 * 1024)
        .max_frame_size(64 * 1024);
    builder
}

/// Android: connect to the edge on a socket first protected via
/// `VpnService.protect`, so the edge connection itself egresses physically
/// instead of looping into our own TUN.
#[cfg(target_os = "android")]
async fn connect_edge_tcp(
    addr: std::net::SocketAddr,
    timeout: Duration,
) -> anyhow::Result<tokio::net::TcpStream> {
    use std::os::fd::AsRawFd;
    // Non-blocking connect: no spawn_blocking thread left holding the fd
    // after the outer timeout fires. protect() runs on the bare socket
    // before connect so the SYN itself egresses physically.
    let domain = if addr.is_ipv6() {
        socket2::Domain::IPV6
    } else {
        socket2::Domain::IPV4
    };
    let sock = socket2::Socket::new(domain, socket2::Type::STREAM, Some(socket2::Protocol::TCP))?;
    sock.set_nonblocking(true)?;
    // When a VpnService is registered, an unprotected edge socket
    // would loop into our own TUN: fail instead of connecting.
    if crate::process_bypass::protect_registered()
        && !crate::process_bypass::protect_socket(sock.as_raw_fd())
    {
        return Err(anyhow::anyhow!(
            "edge socket could not be protected from the VPN tunnel"
        ));
    }
    // Non-blocking connect: WouldBlock/EINPROGRESS here means "in flight";
    // completion (or failure) is reported via writable + take_error below.
    match sock.connect(&socket2::SockAddr::from(addr)) {
        Ok(()) => {}
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
            ) =>
        {
            // in progress
        }
        Err(e) => {
            // EINPROGRESS can surface as Uncategorized on some libcs; treat
            // any connect error as in-flight and let take_error decide —
            // except errors that are certainly final would still surface
            // immediately there. Fall through only for WouldBlock-like raw
            // OS errors (115 = EINPROGRESS on Linux/Android).
            if e.raw_os_error() != Some(115) {
                return Err(e.into());
            }
        }
    }
    let std_stream = std::net::TcpStream::from(sock);
    let stream = tokio::net::TcpStream::from_std(std_stream)?;
    tokio::time::timeout(timeout, stream.writable())
        .await
        .map_err(|_| anyhow::anyhow!("tcp connect to {addr} timed out"))??;
    if let Some(e) = stream.take_error()? {
        return Err(e.into());
    }
    Ok(stream)
}

fn h2_tls_config() -> anyhow::Result<Arc<rustls::ClientConfig>> {
    static CFG: std::sync::OnceLock<Arc<rustls::ClientConfig>> = std::sync::OnceLock::new();
    if let Some(cfg) = CFG.get() {
        return Ok(cfg.clone());
    }
    let roots = rustls::RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let mut cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_protocol_versions(&[&rustls::version::TLS13, &rustls::version::TLS12])
    .map_err(|e| anyhow::anyhow!("TLS12/13: {e}"))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    cfg.alpn_protocols = vec![b"h2".to_vec()];
    let arc = Arc::new(cfg);
    let _ = CFG.set(arc.clone());
    Ok(arc)
}

type TlsTcpStream = tokio_rustls::client::TlsStream<tokio::net::TcpStream>;

/// One TCP+TLS connect attempt to a single edge address, bounded by
/// `attempt_timeout` (and the overall `deadline` for the TLS leg).
async fn connect_tls_attempt(
    connector: tokio_rustls::client::TlsConnector,
    server_name: rustls::pki_types::ServerName<'static>,
    addr: std::net::SocketAddr,
    host: &str,
    attempt_timeout: Duration,
    deadline: std::time::Instant,
) -> anyhow::Result<TlsTcpStream> {
    tod_core::log::debug_at(
        tod_core::log::Layer::Transport,
        format!("edge TCP connecting peer={addr} host={host}"),
    );
    #[cfg(target_os = "android")]
    let tcp = connect_edge_tcp(addr, attempt_timeout).await?;
    #[cfg(not(target_os = "android"))]
    let tcp = tokio::time::timeout(attempt_timeout, tokio::net::TcpStream::connect(addr))
        .await
        .map_err(|_| anyhow::anyhow!("tcp connect to {addr} timed out"))??;
    let _ = tcp.set_nodelay(true);
    {
        let sock_ref = socket2::SockRef::from(&tcp);
        // RES-A-04: TCP keepalive is a dead-peer backstop only — H2 PINGs
        // reset the idle timer long before this fires (period + 30 s).
        let keepalive = socket2::TcpKeepalive::new()
            .with_time(tcp_keepalive_idle())
            .with_interval(Duration::from_secs(10));
        let _ = sock_ref.set_tcp_keepalive(&keepalive);
        // 1 MiB socket buffers: the H2 connection window advertises 32 MiB
        // (8 MiB Android), but the kernel socket queue was the default
        // (~64-256 KiB), throttling bursts. Large enough to stay above the
        // autotuning knee without pinning excessive memory per session
        // (only one edge socket exists at a time).
        let _ = sock_ref.set_recv_buffer_size(1024 * 1024);
        let _ = sock_ref.set_send_buffer_size(1024 * 1024);
    }
    let tls_started = std::time::Instant::now();
    tod_core::log::debug_at(
        tod_core::log::Layer::Presentation,
        format!("TLS handshake starting host={host} peer={addr}"),
    );
    let tls_remaining = deadline.saturating_duration_since(std::time::Instant::now());
    let tls = tokio::time::timeout(
        tls_remaining.min(attempt_timeout),
        connector.connect(server_name, tcp),
    )
    .await
    .map_err(|_| anyhow::anyhow!("TLS handshake to {host} timed out"))?
    .map_err(|e| anyhow::anyhow!("TLS handshake: {e}"))?;
    let negotiated = tls.get_ref().1.alpn_protocol().map(|p| p.to_vec());
    tod_core::log::debug_at(
        tod_core::log::Layer::Presentation,
        format!(
            "TLS handshake complete host={} alpn={} duration_ms={}",
            host,
            negotiated
                .as_ref()
                .map(|p| String::from_utf8_lossy(p).to_string())
                .unwrap_or_else(|| "none".into()),
            tls_started.elapsed().as_millis()
        ),
    );
    Ok(tls)
}

/// RES-A-04: periodic H2 PING cadence per platform. Android's cellular
/// radio tails make a 30 s ping (~120 promotions/hour idle) the dominant
/// idle-drain cost; 90 s stays well under the edge's few-minutes idle
/// reap while cutting promotions by 3x. Desktop keeps the faster
/// dead-peer detection of 30 s.
fn periodic_ping_for_android(android: bool) -> Duration {
    Duration::from_secs(if android { 90 } else { 30 })
}

fn periodic_ping_period() -> Duration {
    periodic_ping_for_android(cfg!(target_os = "android"))
}

/// RES-A-04: kernel TCP keepalive idle time sits one ping period + 30 s
/// out, so H2 traffic always resets the timer first and the kernel layer
/// only ever probes a genuinely dead peer.
fn tcp_keepalive_idle() -> Duration {
    periodic_ping_period() + Duration::from_secs(30)
}

pub async fn dial_h2(
    edge: &EdgeAddr,
    bearer_token: &str,
    timeout: Duration,
) -> anyhow::Result<MasqueSession> {
    let tls_config = h2_tls_config()?;

    let timeout = if timeout.is_zero() {
        Duration::from_secs(30)
    } else {
        timeout
    };

    // Try each known IP, then fall back to hostname resolution.
    let mut addrs: Vec<std::net::SocketAddr> = edge
        .ips
        .iter()
        .map(|ip| std::net::SocketAddr::new(*ip, edge.port))
        .collect();
    if addrs.is_empty() {
        let lookup = tokio::net::lookup_host((edge.host.as_str(), edge.port))
            .await
            .map_err(|e| anyhow::anyhow!("resolve {}: {e}", edge.host))?;
        addrs = crate::addressing::global_first(crate::addressing::ipv4_first(lookup));
    } else {
        addrs = crate::addressing::global_first(crate::addressing::ipv4_first(addrs));
    }
    anyhow::ensure!(!addrs.is_empty(), "no addresses for {}", edge.host);

    let connector = tokio_rustls::client::TlsConnector::from(tls_config);
    let server_name = rustls::pki_types::ServerName::try_from(edge.host.clone())
        .map_err(|e| anyhow::anyhow!("invalid server name: {e}"))?;
    let deadline = std::time::Instant::now() + timeout;
    let per_addr_cap = if addrs.len() > 1 {
        Duration::from_secs(5).min(timeout)
    } else {
        timeout
    };
    let mut last_err: Option<anyhow::Error> = None;
    let mut tls_stream: Option<TlsTcpStream> = None;
    // Happy Eyeballs: race the top addresses with a 250ms stagger instead of
    // waiting out a blackholed first IP's full per-address cap (was up to 5s
    // of stall on every connect/reconnect). First success wins; the rest of
    // the list is then tried sequentially as before.
    let race_count = addrs.len().min(3);
    if race_count > 1 {
        let mut set = tokio::task::JoinSet::new();
        for (idx, addr) in addrs[..race_count].iter().enumerate() {
            let connector = connector.clone();
            let server_name = server_name.clone();
            let host = edge.host.clone();
            let addr = *addr;
            let started = std::time::Instant::now();
            set.spawn(async move {
                if idx > 0 {
                    tokio::time::sleep(Duration::from_millis(250 * idx as u64)).await;
                }
                let result = connect_tls_attempt(
                    connector,
                    server_name,
                    addr,
                    &host,
                    per_addr_cap,
                    deadline,
                )
                .await;
                (addr, started, result)
            });
        }
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok((addr, started, Ok(t))) => {
                    tod_core::log::info_at(
                        tod_core::log::Layer::Transport,
                        format!(
                            "edge TCP connected host={} peer={addr} connect_ms={}",
                            edge.host,
                            started.elapsed().as_millis()
                        ),
                    );
                    tls_stream = Some(t);
                    break;
                }
                Ok((addr, started, Err(e))) => {
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Transport,
                        format!(
                            "edge TCP failed peer={addr} after_ms={} error={e}",
                            started.elapsed().as_millis()
                        ),
                    );
                    last_err = Some(e);
                }
                Err(e) => {
                    last_err = Some(anyhow::anyhow!("edge connect task failed: {e}"));
                }
            }
        }
        set.abort_all();
        while set.join_next().await.is_some() {}
    }
    if tls_stream.is_none() {
        let seq_start = if race_count > 1 { race_count } else { 0 };
        for addr in &addrs[seq_start..] {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let attempt_timeout = per_addr_cap.min(remaining);
            let tcp_started = std::time::Instant::now();
            match connect_tls_attempt(
                connector.clone(),
                server_name.clone(),
                *addr,
                &edge.host,
                attempt_timeout,
                deadline,
            )
            .await
            {
                Ok(t) => {
                    tod_core::log::info_at(
                        tod_core::log::Layer::Transport,
                        format!(
                            "edge TCP connected host={} peer={addr} connect_ms={}",
                            edge.host,
                            tcp_started.elapsed().as_millis()
                        ),
                    );
                    tls_stream = Some(t);
                    break;
                }
                Err(e) => {
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Transport,
                        format!(
                            "edge TCP failed peer={addr} after_ms={} error={e}",
                            tcp_started.elapsed().as_millis()
                        ),
                    );
                    last_err = Some(e)
                }
            }
        }
    }
    let tls = tls_stream.ok_or_else(|| {
        last_err.unwrap_or_else(|| anyhow::anyhow!("could not connect to edge {}", edge.host))
    })?;
    let proto = tls.get_ref().1.alpn_protocol().map(|p| p.to_vec());
    anyhow::ensure!(
        proto.as_deref() == Some(b"h2"),
        "{}",
        MasqueError::Http2Unavailable
    );

    #[cfg(target_os = "android")]
    let edge_fd = {
        use std::os::fd::AsRawFd;
        Some(tls.get_ref().0.as_raw_fd())
    };
    let h2_started = std::time::Instant::now();
    tod_core::log::debug_at(
        tod_core::log::Layer::Presentation,
        format!("HTTP/2 handshake starting host={}", edge.host),
    );
    let (sender, mut connection) = client_builder()
        .handshake(tls)
        .await
        .map_err(|e| anyhow::anyhow!("HTTP/2 handshake: {e}"))?;
    let ping_pong = connection.ping_pong();
    tod_core::log::debug_at(
        tod_core::log::Layer::Presentation,
        format!(
            "HTTP/2 handshake complete host={} duration_ms={}",
            edge.host,
            h2_started.elapsed().as_millis()
        ),
    );

    let gate = StreamGate::new();
    let alive = Arc::new(AtomicBool::new(true));
    let (dead_tx, dead_rx) = tokio::sync::watch::channel(false);
    let conn_dead = dead_tx.clone();
    let keepalive_dead = dead_tx.clone();
    let alive2 = alive.clone();
    let conn_gate = gate.clone();
    let conn_host = edge.host.clone();
    let conn = tokio::spawn(async move {
        let started = std::time::Instant::now();
        let result = drive_h2_connection(connection, conn_gate, conn_host).await;
        // h2's Debug/Display representations may contain raw remote debug
        // bytes. Log only the protocol reason, never the opaque payload.
        let outcome = match &result {
            Ok(()) => "ok".to_string(),
            Err(error) => format!("reason={:?}", error.reason()),
        };
        tod_core::log::info_at(
            tod_core::log::Layer::Presentation,
            format!(
                "HTTP/2 edge connection closed duration_ms={} result={outcome}",
                started.elapsed().as_millis(),
            ),
        );
        alive2.store(false, Ordering::Relaxed);
        let _ = conn_dead.send(true);
    });
    let conn_abort = conn.abort_handle();

    // The edge closes an otherwise idle HTTP/2 connection after a few
    // minutes. A protocol-level PING keeps the session alive without opening
    // a fake CONNECT stream and without sending the proxy-pass bearer
    // anywhere except the already selected Mozilla edge.
    // RES-A-04: on Android (cellular radio tails) the periodic ping is
    // 90 s instead of 30 s — a third of the idle radio promotions
    // (120/hour → 40/hour) while staying well under the edge's
    // few-minutes idle reap. Desktop keeps 30 s for faster dead-peer
    // detection on wired/Wi-Fi.
    let keepalive_alive = alive.clone();
    let keepalive_conn_abort = conn_abort.clone();
    let probe_notify = Arc::new(tokio::sync::Notify::new());
    let keepalive_probe = probe_notify.clone();
    let probe_force = Arc::new(AtomicBool::new(false));
    let keepalive_probe_force = probe_force.clone();
    let token = Arc::new(parking_lot::Mutex::new(bearer_token.to_string()));
    let in_flight = Arc::new(AtomicI64::new(0));
    let keepalive_in_flight = in_flight.clone();
    let keepalive_host = edge.host.clone();
    let keepalive = tokio::spawn(async move {
        let Some(mut ping_pong) = ping_pong else {
            return;
        };
        const PERIODIC_PING_TIMEOUT: Duration = Duration::from_secs(25);
        const PROBE_PING_TIMEOUT: Duration = Duration::from_secs(8);
        const PROBE_DEBOUNCE: Duration = Duration::from_secs(5);
        let mut interval = tokio::time::interval(periodic_ping_period());
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval.tick().await;
        let mut last_ping_ok: Option<std::time::Instant> = None;
        let mut forced_probe_retried = false;
        let mut retry_forced_now = false;
        while keepalive_alive.load(Ordering::Relaxed) {
            let (mut is_probe, forced) = if retry_forced_now {
                retry_forced_now = false;
                (true, true)
            } else {
                let is_probe = tokio::select! {
                    _ = interval.tick() => false,
                    _ = keepalive_probe.notified() => true,
                };
                if !keepalive_alive.load(Ordering::Relaxed) {
                    break;
                }
                // Forced probes (wake/network-change) bypass the debounce: a ping
                // that succeeded just before a handover says nothing about the
                // new network, and Instant may not advance across S3 sleep.
                let forced = keepalive_probe_force.swap(false, Ordering::Relaxed);
                if is_probe
                    && !forced
                    && last_ping_ok.is_some_and(|at| at.elapsed() < PROBE_DEBOUNCE)
                {
                    continue;
                }
                (is_probe, forced)
            };
            if !keepalive_alive.load(Ordering::Relaxed) {
                break;
            }
            let ping_started = std::time::Instant::now();
            let in_flight_now = keepalive_in_flight.load(Ordering::Relaxed);
            if is_probe {
                tod_core::log::info_at(
                    tod_core::log::Layer::Presentation,
                    format!(
                        "HTTP/2 liveness probe ping starting host={keepalive_host} in_flight={in_flight_now}"
                    ),
                );
            }
            let ping_timeout = if is_probe {
                PROBE_PING_TIMEOUT
            } else {
                PERIODIC_PING_TIMEOUT
            };
            let ping_fut = ping_pong.ping(h2::Ping::opaque());
            tokio::pin!(ping_fut);
            let deadline = tokio::time::sleep(ping_timeout);
            tokio::pin!(deadline);
            let outcome = loop {
                if is_probe {
                    tokio::select! {
                        res = &mut ping_fut => break Ok(res),
                        _ = &mut deadline => break Err(()),
                    }
                } else {
                    tokio::select! {
                        res = &mut ping_fut => break Ok(res),
                        _ = &mut deadline => break Err(()),
                        _ = keepalive_probe.notified() => {
                            // Escalate an already-in-flight 25s periodic ping
                            // down to PROBE_PING_TIMEOUT so DNS/CONNECT
                            // failures don't wait the full 25s.
                            is_probe = true;
                            let elapsed_ms = ping_started.elapsed().as_millis();
                            let new_deadline = tokio::time::Instant::now() + PROBE_PING_TIMEOUT;
                            if new_deadline < deadline.deadline() {
                                deadline.as_mut().reset(new_deadline);
                            }
                            tod_core::log::info_at(
                                tod_core::log::Layer::Presentation,
                                format!(
                                    "HTTP/2 liveness probe escalated in-flight ping host={keepalive_host} elapsed_ms={elapsed_ms} in_flight={}",
                                    keepalive_in_flight.load(Ordering::Relaxed)
                                ),
                            );
                        }
                    }
                }
            };
            let rtt_ms = ping_started.elapsed().as_millis();
            match outcome {
                Ok(Ok(_)) => {
                    forced_probe_retried = false;
                    last_ping_ok = Some(std::time::Instant::now());
                    if is_probe || rtt_ms >= 1000 {
                        tod_core::log::info_at(
                            tod_core::log::Layer::Presentation,
                            format!(
                                "HTTP/2 {} ping ok host={keepalive_host} rtt_ms={rtt_ms} in_flight={}",
                                if is_probe { "liveness probe" } else { "keepalive" },
                                keepalive_in_flight.load(Ordering::Relaxed)
                            ),
                        );
                    }
                }
                Ok(Err(error)) => {
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Presentation,
                        format!(
                            "HTTP/2 keepalive ping failed host={keepalive_host} reason={:?} elapsed_ms={rtt_ms} in_flight={}",
                            error.reason(),
                            keepalive_in_flight.load(Ordering::Relaxed)
                        ),
                    );
                    keepalive_alive.store(false, Ordering::Relaxed);
                    // A failed keepalive means the edge session is dead. Abort
                    // the driver so established streams fail instead of
                    // remaining parked on a black-holed connection.
                    keepalive_conn_abort.abort();
                    let _ = keepalive_dead.send(true);
                    break;
                }
                Err(()) => {
                    // A forced wake/handover probe can race WLAN
                    // re-association/DHCP (often 2-10s): retry once after a
                    // brief pause before tearing down a healthy session.
                    if forced && !forced_probe_retried {
                        forced_probe_retried = true;
                        retry_forced_now = true;
                        tod_core::log::warn_at(
                            tod_core::log::Layer::Presentation,
                            format!(
                                "HTTP/2 forced liveness probe timed out host={keepalive_host}; retrying once after wake grace"
                            ),
                        );
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        continue;
                    }
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Presentation,
                        format!(
                            "HTTP/2 {} ping timed out host={keepalive_host} elapsed_ms={rtt_ms} in_flight={}",
                            if is_probe { "liveness probe" } else { "keepalive" },
                            keepalive_in_flight.load(Ordering::Relaxed)
                        ),
                    );
                    keepalive_alive.store(false, Ordering::Relaxed);
                    keepalive_conn_abort.abort();
                    let _ = keepalive_dead.send(true);
                    break;
                }
            }
        }
    });
    let keepalive_abort = keepalive.abort_handle();
    Ok(MasqueSession {
        handle: Arc::new(H2Handle {
            sender,
            alive,
            token,
            auth_cache: parking_lot::Mutex::new(None),
            in_flight,
            gate,
            next_stream: AtomicU64::new(1),
            proxy_host: if edge.port == 443 {
                edge.host.clone()
            } else {
                format!("{}:{}", edge.host, edge.port)
            },
            timeout,
            conn_abort,
            keepalive_abort,
            probe_notify,
            probe_force,
            #[cfg(target_os = "android")]
            edge_fd,
        }),
        conn,
        keepalive,
        watch_dead: dead_rx,
        dead_tx,
        pass_rejected: AtomicBool::new(false),
    })
}

impl MasqueSession {
    /// Stop the HTTP/2 driver immediately and notify the engine watcher.
    /// This does not depend on dropping the last session reference, so a
    /// pending CONNECT cannot keep the old edge alive after disconnect.
    pub fn close(&self) {
        self.handle.abort();
        let _ = self.dead_tx.send(true);
    }

    /// Android: (re-)protect the edge socket after the VpnService TUN is
    /// established. Protecting before any VPN exists does not stick once
    /// routes change, and an unprotected established edge socket can be
    /// re-routed into our own TUN on its next idle/retransmit, blackholing
    /// the session (keepalive ping times out). No-op elsewhere.
    pub fn protect_edge_socket(&self) {
        #[cfg(target_os = "android")]
        {
            // The stored fd is a raw integer copied from the TCP stream at
            // connect time. If the H2 driver already died and dropped that
            // stream, the kernel may have recycled the fd number for an
            // unrelated socket — protecting it would be wrong. Never touch
            // a dead session's fd.
            if !self.handle.is_alive() {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Session,
                    "edge socket re-protect skipped: session is no longer alive (fd may be recycled)",
                );
                return;
            }
        }
        #[cfg(target_os = "android")]
        if let Some(fd) = self.handle.edge_fd {
            if !crate::process_bypass::protect_registered() {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Session,
                    format!(
                        "edge socket fd={fd} could not be protected: VpnService not registered"
                    ),
                );
            } else if !crate::process_bypass::protect_socket(fd) {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Session,
                    format!("edge socket fd={fd} could not be protected from the VPN tunnel"),
                );
            } else {
                tod_core::log::info_at(
                    tod_core::log::Layer::Session,
                    format!(
                        "edge socket protected fd={fd} host={}",
                        self.handle.proxy_host
                    ),
                );
            }
        }
    }

    /// A receiver that changes when the edge session is no longer usable.
    pub fn dead_receiver(&self) -> tokio::sync::watch::Receiver<bool> {
        self.watch_dead.clone()
    }

    pub fn update_token(&self, token: String) -> anyhow::Result<()> {
        anyhow::ensure!(!token.trim().is_empty(), "empty proxy session token");
        self.handle.set_token(token);
        Ok(())
    }

    pub fn is_alive(&self) -> bool {
        self.handle.is_alive()
    }

    /// True when the edge refused the proxy pass (HTTP 401/407 on CONNECT).
    /// The rest of the session may still look healthy, but nothing can pass
    /// through it, so the engine must replace it with a freshly issued pass.
    pub fn pass_rejected(&self) -> bool {
        self.pass_rejected.load(Ordering::Relaxed)
    }

    pub fn proxy_host(&self) -> &str {
        &self.handle.proxy_host
    }

    /// Wake the keepalive loop promptly to verify the upstream HTTP/2 session
    /// with a short debounced PING instead of waiting for the next 30s tick.
    pub fn request_liveness_probe(&self) {
        self.handle.probe_notify.notify_one();
    }

    /// Like `request_liveness_probe`, but bypasses the debounce and retries
    /// once on timeout — for OS wake-from-sleep and network handovers, where
    /// a just-succeeded ping on the old network proves nothing.
    pub fn request_forced_liveness_probe(&self) {
        self.handle.probe_force.store(true, Ordering::Relaxed);
        self.handle.probe_notify.notify_one();
    }

    /// Open a TCP tunnel to `authority` ("host:port") through the edge.
    pub async fn open_tunnel(
        &self,
        authority: &str,
        flow_id: u64,
    ) -> Result<TunnelConn, MasqueError> {
        if !self.is_alive() {
            return Err(MasqueError::NoSession);
        }
        // Validate before consuming a permit, and bound the whole operation
        // (slot wait included) by the session timeout: with every slot held
        // by idle tunnels, an unbounded acquire would park this task (and
        // its socket) forever with no error to the caller.
        let authority = canonical_authority(authority)?;
        let timeout = self.handle.timeout;
        let started = std::time::Instant::now();
        let deadline = tokio::time::Instant::now() + timeout;
        // Wait for a slot rather than opening an unbounded number of streams.
        // SPD-W-04: the gate is clamped to the peer's MAX_CONCURRENT_STREAMS;
        // the permit is owned so the TunnelConn holds it until it closes.
        let _permit = acquire_stream_slot(&self.handle.gate, deadline)
            .await
            .map_err(|error| match error {
                SlotError::NoStreams => {
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Session,
                        format!(
                            "flow={flow_id} CONNECT refused: edge advertises MAX_CONCURRENT_STREAMS=0 target={authority}"
                        ),
                    );
                    MasqueError::StreamLimit { limit: 0 }
                }
                SlotError::Full { active, limit } => {
                    tod_core::log::throttled_at(
                        tod_core::log::Layer::Session,
                        &format!("stream-limit:{}", self.handle.proxy_host),
                        format!(
                            "flow={flow_id} CONNECT refused at stream limit limit={limit} active={active} target={authority} waited_ms={}",
                            started.elapsed().as_millis()
                        ),
                    );
                    MasqueError::StreamLimit { limit }
                }
            })?;
        let stream_id = self.handle.next_stream.fetch_add(1, Ordering::Relaxed);
        let in_flight = self.handle.in_flight.fetch_add(1, Ordering::Relaxed) + 1;
        let _in_flight_guard = InFlightGuard {
            counter: self.handle.in_flight.clone(),
        };
        if in_flight > 48 {
            tod_core::log::throttled_at(
                tod_core::log::Layer::Session,
                &format!("queue:{}", self.handle.proxy_host),
                format!(
                    "flow={flow_id} upstream has {in_flight} CONNECT streams open (proxy={})",
                    self.handle.proxy_host
                ),
            );
        }
        self.open_tunnel_inner(&authority, stream_id, flow_id, _permit, deadline)
            .await
    }

    async fn open_tunnel_inner(
        &self,
        authority: &str,
        stream_id: u64,
        flow_id: u64,
        permit: StreamPermit,
        deadline: tokio::time::Instant,
    ) -> Result<TunnelConn, MasqueError> {
        let auth_header = self.handle.auth_header();
        let started = std::time::Instant::now();
        tod_core::log::debug_at(
            tod_core::log::Layer::Session,
            format!(
                "flow={flow_id} stream={stream_id} MASQUE CONNECT request target={authority} proxy={} in_flight={}",
                self.handle.proxy_host,
                self.handle.in_flight.load(Ordering::Relaxed)
            ),
        );
        let timeout = self.handle.timeout;
        let mut sender = self.handle.sender.clone();
        sender = tokio::time::timeout_at(deadline, sender.ready())
            .await
            .map_err(|_| {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Session,
                    format!(
                        "flow={flow_id} stream={stream_id} CONNECT timeout phase=h2_ready target={authority} elapsed_ms={} in_flight={}",
                        started.elapsed().as_millis(),
                        self.handle.in_flight.load(Ordering::Relaxed)
                    ),
                );
                self.request_liveness_probe();
                MasqueError::OpenTimeout(timeout)
            })?
            .map_err(|e| MasqueError::Other(anyhow::anyhow!("h2 not ready: {e}")))?;

        let authority = authority.to_string();
        let proxy_host = self.handle.proxy_host.clone();
        let request = http::Request::builder()
            .method("CONNECT")
            .version(http::Version::HTTP_2)
            .uri(format!("http://{authority}"))
            .header("Proxy-Authorization", auth_header)
            .body(())
            .map_err(|e| MasqueError::Other(anyhow::anyhow!("build CONNECT: {e}")))?;

        let send = async {
            sender
                .send_request(request, false)
                .map_err(|e| MasqueError::Other(anyhow::anyhow!("send CONNECT: {e}")))
        };
        let (response_fut, send_stream) = tokio::time::timeout_at(deadline, send)
            .await
            .map_err(|_| {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Session,
                    format!(
                        "flow={flow_id} stream={stream_id} CONNECT timeout phase=send_request target={authority} elapsed_ms={} in_flight={}",
                        started.elapsed().as_millis(),
                        self.handle.in_flight.load(Ordering::Relaxed)
                    ),
                );
                self.request_liveness_probe();
                MasqueError::OpenTimeout(timeout)
            })??;
        let response = tokio::time::timeout_at(deadline, response_fut)
            .await
            .map_err(|_| {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Session,
                    format!(
                        "flow={flow_id} stream={stream_id} CONNECT timeout phase=response_headers target={authority} elapsed_ms={} in_flight={}",
                        started.elapsed().as_millis(),
                        self.handle.in_flight.load(Ordering::Relaxed)
                    ),
                );
                self.request_liveness_probe();
                MasqueError::OpenTimeout(timeout)
            })?
            .map_err(|e| MasqueError::Other(anyhow::anyhow!("CONNECT response: {e}")))?;
        let status = response.status();
        tod_core::log::debug_at(
            tod_core::log::Layer::Session,
            format!(
                "flow={flow_id} stream={stream_id} MASQUE CONNECT response target={authority} status={} duration_ms={}",
                status.as_u16(),
                started.elapsed().as_millis()
            ),
        );
        if !status.is_success() {
            // 401/407 means the edge no longer accepts the proxy pass this
            // session was dialled with — usually because the pass expired
            // while the session stayed up. Retrying the same token would keep
            // failing until the user switched locations, so mark the whole
            // session for replacement and let the engine fetch a fresh pass.
            if matches!(status.as_u16(), 401 | 407) {
                self.pass_rejected.store(true, Ordering::Relaxed);
                tod_core::log::throttled_at(
                    tod_core::log::Layer::Session,
                    &format!("pass-rejected:{}", self.handle.proxy_host),
                    format!(
                        "the edge refused the proxy pass (status={status}); replacing the upstream session"
                    ),
                );
                // The session is unusable for every destination, not just this
                // one, so wake the engine's replacement path now.
                let _ = self.dead_tx.send(true);
            }
            // The refusal reason may live in the Proxy-Status header with an
            // empty body; capture it before the response is consumed.
            let proxy_status = response
                .headers()
                .get("proxy-status")
                .and_then(|value| value.to_str().ok())
                .map(proxy_status_phrase)
                .filter(|phrase| !phrase.is_empty());
            let mut body = response.into_body();
            let mut text = Vec::new();
            loop {
                // The status is already an explicit refusal. A slow error
                // body must not reclassify it as a transport timeout —
                // callers treat OpenTimeout as retryable elsewhere (up to
                // direct fallback), which would defeat the edge's explicit
                // rejection. Keep whatever arrived and report the status.
                let chunk = match tokio::time::timeout_at(deadline, body.data()).await {
                    Ok(chunk) => chunk,
                    Err(_) => break,
                };
                let Some(chunk) = chunk else {
                    break;
                };
                match chunk {
                    Ok(bytes) => {
                        let remaining = 2048usize.saturating_sub(text.len());
                        if remaining == 0 {
                            break;
                        }
                        text.extend_from_slice(&bytes[..bytes.len().min(remaining)]);
                    }
                    Err(_) => break,
                }
            }
            let mut body = String::from_utf8_lossy(&text).trim().to_string();
            if let Some(phrase) = proxy_status {
                if body.is_empty() {
                    body = phrase;
                } else if !body.contains(&phrase) {
                    body = format!("{body} ({phrase})");
                }
            }
            return Err(MasqueError::ConnectRejected {
                status: status.as_u16(),
                body,
            });
        }
        let waited = started.elapsed();
        if waited > Duration::from_secs(3) {
            tod_core::log::debug_at(
                tod_core::log::Layer::Session,
                format!(
                    "flow={flow_id} stream={stream_id} CONNECT {authority} accepted after {waited:?} (inFlight={in_flight2})",
                    in_flight2 = self.handle.in_flight.load(Ordering::Relaxed)
                ),
            );
        }
        let _ = proxy_host;
        Ok(TunnelConn {
            send_stream,
            recv_stream: response.into_body(),
            buf: None,
            send_target: 0,
            _permit: Some(permit),
        })
    }
}

impl Drop for MasqueSession {
    fn drop(&mut self) {
        self.handle.abort();
        let _ = self.dead_tx.send(true);
    }
}

/// Raw TCP stream over one HTTP/2 CONNECT stream.
pub struct TunnelConn {
    send_stream: h2::SendStream<Bytes>,
    recv_stream: h2::RecvStream,
    buf: Option<Bytes>,
    /// The total number of bytes requested from the HTTP/2 send window for
    /// the write currently in progress. `h2::SendStream::reserve_capacity`
    /// treats this as a total, not an increment.
    send_target: usize,
    /// Holds one slot of the upstream CONNECT stream gate until this tunnel
    /// closes, so capacity is bounded by live tunnels, not by accepted ones.
    _permit: Option<StreamPermit>,
}

impl TunnelConn {
    pub fn fail(&mut self, _reason: h2::Reason) {
        self.send_stream.send_reset(h2::Reason::INTERNAL_ERROR);
    }

    /// Return exactly the receive-window capacity for bytes copied to the
    /// caller. A partially consumed DATA frame keeps its tail buffered, and
    /// the remaining capacity is released when that tail is consumed.
    fn release_consumed(&mut self, bytes: usize) -> std::io::Result<()> {
        if bytes == 0 {
            return Ok(());
        }
        self.recv_stream
            .flow_control()
            .release_capacity(bytes)
            .map_err(|e| {
                std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    format!("could not release HTTP/2 receive capacity: {e}"),
                )
            })
    }
}

impl tokio::io::AsyncRead for TunnelConn {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        if let Some(data) = this.buf.take() {
            let n = data.len().min(buf.remaining());
            if n > 0 {
                buf.put_slice(&data[..n]);
                this.release_consumed(n)?;
            }
            if n < data.len() {
                // Re-queue the tail by copying into a smaller Bytes.
                this.buf = Some(data.slice(n..));
            }
            return Poll::Ready(Ok(()));
        }
        match this.recv_stream.poll_data(cx) {
            Poll::Ready(Some(Ok(data))) => {
                let len = data.len();
                let n = len.min(buf.remaining());
                if n > 0 {
                    buf.put_slice(&data[..n]);
                    this.release_consumed(n)?;
                }
                if n < len {
                    this.buf = Some(data.slice(n..));
                }
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Some(Err(error))) => Poll::Ready(Err(std::io::Error::new(
                std::io::ErrorKind::ConnectionReset,
                format!("HTTP/2 stream failed: {:?}", error.reason()),
            ))),
            Poll::Ready(None) => Poll::Ready(Ok(())), // EOF
            Poll::Pending => Poll::Pending,
        }
    }
}

impl tokio::io::AsyncWrite for TunnelConn {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let requested = buf.len();
        if this.send_target != requested
            && (this.send_target != 0 || this.send_stream.capacity() < requested)
        {
            // h2 interprets the argument as the total requested capacity,
            // not as an increment. Requesting only `target - current` could
            // leave the stream permanently short of the bytes being written.
            this.send_stream.reserve_capacity(requested);
            this.send_target = requested;
        }

        if this.send_target != 0 {
            loop {
                let available = this.send_stream.capacity();
                if available > 0 {
                    break;
                }
                match this.send_stream.poll_capacity(cx) {
                    Poll::Ready(Some(Ok(capacity))) => {
                        // h2 may assign only a partial window. Sending that
                        // prefix is valid and lets the caller retry; waiting
                        // for the entire requested amount can stall forever
                        // when the peer advertises a smaller stream window.
                        if capacity > 0 {
                            break;
                        }
                    }
                    Poll::Ready(Some(Err(_))) | Poll::Ready(None) => {
                        this.send_target = 0;
                        return Poll::Ready(Err(std::io::Error::new(
                            std::io::ErrorKind::BrokenPipe,
                            "h2 stream closed",
                        )));
                    }
                    Poll::Pending => return Poll::Pending,
                }
            }
        }
        let available = this.send_stream.capacity();
        if available == 0 {
            return Poll::Pending;
        }
        let n = requested.min(available);
        let chunk = Bytes::copy_from_slice(&buf[..n]);
        match this.send_stream.send_data(chunk, false) {
            Ok(()) => {
                this.send_target = 0;
                Poll::Ready(Ok(n))
            }
            Err(_) => {
                this.send_target = 0;
                Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "h2 stream closed",
                )))
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        let _ = this.send_stream.send_data(Bytes::new(), true);
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn periodic_ping_cadence_is_platform_adaptive() {
        // RES-A-04: Android 90 s (well under the edge's few-minutes idle
        // reap, 1/3 the radio promotions), desktop 30 s; TCP keepalive
        // idle always sits one period + 30 s out (backstop only).
        assert_eq!(periodic_ping_for_android(true), Duration::from_secs(90));
        assert_eq!(periodic_ping_for_android(false), Duration::from_secs(30));
        assert_eq!(
            tcp_keepalive_idle(),
            periodic_ping_period() + Duration::from_secs(30)
        );
        assert!(tcp_keepalive_idle() > periodic_ping_period());
    }

    #[tokio::test]
    async fn tunnel_conn_does_not_wait_when_send_capacity_is_available() {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (mut client, client_connection) = h2::client::handshake(client_io).await.unwrap();
        let client_task = tokio::spawn(async move {
            let _ = client_connection.await;
        });
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();

        let server_task = tokio::spawn(async move {
            let mut server = h2::server::handshake(server_io).await.unwrap();
            let (_request, mut respond) = server.accept().await.unwrap().unwrap();
            let response = http::Response::builder().status(200).body(()).unwrap();
            let _response_body = respond.send_response(response, false).unwrap();
            tokio::select! {
                _ = done_rx => {}
                result = std::future::poll_fn(|cx| server.poll_closed(cx)) => {
                    let _ = result;
                }
            }
        });

        let request = http::Request::builder()
            .method("CONNECT")
            .uri("https://example.test:443")
            .header("host", "example.test:443")
            .body(())
            .unwrap();
        let (response, mut send_stream) = client.send_request(request, false).unwrap();

        // Assign some send capacity before the first write. The old code
        // called poll_capacity even when this capacity was already enough;
        // with no pending reservation that wait never completed.
        send_stream.reserve_capacity(1024);
        let assigned = tokio::time::timeout(std::time::Duration::from_secs(1), async {
            std::future::poll_fn(|cx| match send_stream.poll_capacity(cx) {
                Poll::Ready(Some(Ok(capacity))) => Poll::Ready(capacity),
                Poll::Ready(Some(Err(error))) => panic!("capacity failed: {error}"),
                Poll::Ready(None) => panic!("stream closed while waiting for capacity"),
                Poll::Pending => Poll::Pending,
            })
            .await
        })
        .await
        .expect("send capacity was not assigned");
        assert!(assigned > 0);

        let response = response.await.unwrap();
        let mut tunnel = TunnelConn {
            send_stream,
            recv_stream: response.into_body(),
            buf: None,
            send_target: 0,
            _permit: None,
        };
        tokio::time::timeout(
            std::time::Duration::from_secs(1),
            tunnel.write_all(b"hello"),
        )
        .await
        .expect("first tunnel write stalled")
        .unwrap();

        let _ = done_tx.send(());
        server_task.await.unwrap();
        client_task.abort();
    }

    /// A fake edge that answers every CONNECT with `status` and reports the
    /// `proxy-authorization` header each request carried.
    async fn fake_edge(
        status: u16,
    ) -> (
        MasqueSession,
        tokio::sync::mpsc::UnboundedReceiver<String>,
        tokio::task::JoinHandle<()>,
    ) {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let (sender, client_connection) = h2::client::handshake(client_io).await.unwrap();
        let conn = tokio::spawn(async move {
            let _ = client_connection.await;
        });
        let (header_tx, header_rx) = tokio::sync::mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            let mut server = h2::server::handshake(server_io).await.unwrap();
            while let Some(accepted) = server.accept().await {
                let Ok((request, mut respond)) = accepted else {
                    break;
                };
                let auth = request
                    .headers()
                    .get("proxy-authorization")
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or_default()
                    .to_string();
                let _ = header_tx.send(auth);
                let response = http::Response::builder().status(status).body(()).unwrap();
                let _ = respond.send_response(response, status != 200);
            }
        });
        let keepalive = tokio::spawn(async {});
        let (dead_tx, dead_rx) = tokio::sync::watch::channel(false);
        let session = MasqueSession {
            handle: Arc::new(H2Handle {
                sender,
                alive: Arc::new(AtomicBool::new(true)),
                token: Arc::new(parking_lot::Mutex::new("old".to_string())),
                auth_cache: parking_lot::Mutex::new(None),
                in_flight: Arc::new(AtomicI64::new(0)),
                gate: StreamGate::new(),
                next_stream: AtomicU64::new(1),
                proxy_host: "edge.test:2499".to_string(),
                timeout: Duration::from_secs(5),
                conn_abort: conn.abort_handle(),
                keepalive_abort: keepalive.abort_handle(),
                probe_notify: Arc::new(tokio::sync::Notify::new()),
                probe_force: Arc::new(AtomicBool::new(false)),
            }),
            conn,
            keepalive,
            watch_dead: dead_rx,
            dead_tx,
            pass_rejected: AtomicBool::new(false),
        };
        (session, header_rx, server)
    }

    #[tokio::test]
    async fn stream_gate_clamps_to_peer_limit_and_fails_fast() {
        let gate = StreamGate::new();
        assert_eq!(gate.effective_limit(), LOCAL_MAX_CONNECT_STREAMS);
        assert_eq!(gate.set_peer_limit(2), Some(2));
        let first = match gate.try_acquire() {
            TryAcquire::Acquired(permit) => permit,
            _ => panic!("first slot refused"),
        };
        let second = match gate.try_acquire() {
            TryAcquire::Acquired(permit) => permit,
            _ => panic!("second slot refused"),
        };
        assert_eq!(gate.active(), 2);
        assert!(matches!(
            gate.try_acquire(),
            TryAcquire::Full {
                active: 2,
                limit: 2
            }
        ));

        // A waiter gives up at the deadline instead of queueing forever; a
        // released slot wakes it before the deadline.
        let short_deadline = tokio::time::Instant::now() + Duration::from_millis(30);
        let refused = acquire_stream_slot(&gate, short_deadline).await;
        assert!(matches!(
            refused,
            Err(SlotError::Full {
                active: 2,
                limit: 2
            })
        ));
        let gate2 = gate.clone();
        let waiter = tokio::spawn(async move {
            acquire_stream_slot(&gate2, tokio::time::Instant::now() + Duration::from_secs(2)).await
        });
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(second);
        let got = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("slot waiter hung")
            .unwrap();
        assert!(got.is_ok(), "released slot did not wake the waiter");
        drop(first);
        drop(got);

        // Zero means the edge allows no new streams; larger values are
        // clamped to the local hard cap.
        assert_eq!(gate.set_peer_limit(0), Some(0));
        assert!(matches!(gate.try_acquire(), TryAcquire::NoStreams));
        assert!(matches!(
            acquire_stream_slot(&gate, tokio::time::Instant::now() + Duration::from_secs(1)).await,
            Err(SlotError::NoStreams)
        ));
        assert_eq!(
            gate.set_peer_limit(usize::MAX),
            Some(LOCAL_MAX_CONNECT_STREAMS)
        );
    }

    #[tokio::test]
    async fn h2_driver_mirrors_peer_max_concurrent_streams() {
        let (client_io, server_io) = tokio::io::duplex(16 * 1024);
        let (sender, connection) = client_builder().handshake(client_io).await.unwrap();
        let gate = StreamGate::new();
        let drive_gate = gate.clone();
        let conn = tokio::spawn(async move {
            let _ = drive_h2_connection(connection, drive_gate, "edge.test".to_string()).await;
        });
        let server = tokio::spawn(async move {
            let mut server: h2::server::Connection<_, Bytes> = h2::server::Builder::new()
                .max_concurrent_streams(2)
                .handshake(server_io)
                .await
                .unwrap();
            let _ = server.accept().await;
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while gate.effective_limit() != 2 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(
            gate.effective_limit(),
            2,
            "connection driver did not mirror the peer's MAX_CONCURRENT_STREAMS"
        );
        drop(sender);
        conn.abort();
        server.abort();
    }

    #[tokio::test]
    async fn open_tunnel_fails_fast_at_peer_stream_limit() {
        let (session, _seen, server) = fake_edge(200).await;
        session.handle.gate.set_peer_limit(1);
        let _first = session
            .open_tunnel("example.test:443", 1)
            .await
            .expect("first tunnel should open");
        let started = std::time::Instant::now();
        let second = session.open_tunnel("example.test:443", 2).await;
        assert!(
            matches!(second, Err(MasqueError::StreamLimit { limit: 1 })),
            "expected a retryable stream-limit error, got {:?}",
            second.err()
        );
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "stream-limit failure waited for the session timeout: {:?}",
            started.elapsed()
        );
        session.close();
        server.abort();
    }

    #[tokio::test]
    async fn a_renewed_pass_reaches_the_session_that_is_already_up() {
        let (session, mut seen, server) = fake_edge(200).await;
        let first = session.open_tunnel("example.test:443", 1).await;
        assert!(first.is_ok(), "first CONNECT failed: {:?}", first.err());
        assert_eq!(seen.recv().await.unwrap(), "Bearer old");

        // Renewal must update the live session (Go `adopt` -> `UpdateToken`).
        // Only renewing the stored pass left every CONNECT answered 401 from
        // the old expiry onwards while the UI showed the later one.
        session.update_token("new".to_string()).unwrap();
        let second = session.open_tunnel("example.test:443", 2).await;
        assert!(second.is_ok(), "second CONNECT failed: {:?}", second.err());
        assert_eq!(seen.recv().await.unwrap(), "Bearer new");
        assert!(!session.pass_rejected());

        session.close();
        server.abort();
    }

    #[test]
    fn connect_rejected_display_keeps_the_edge_reason_on_one_line() {
        let refused = MasqueError::ConnectRejected {
            status: 502,
            body: "Destination Port Prohibited\r\ninjected log line".to_string(),
        };
        let rendered = refused.to_string();
        assert_eq!(
            rendered,
            "proxy CONNECT failed: 502: Destination Port Prohibited injected log line"
        );
        assert!(!rendered.contains('\n'));

        let bare = MasqueError::ConnectRejected {
            status: 502,
            body: String::new(),
        };
        assert_eq!(bare.to_string(), "proxy CONNECT failed: 502");

        assert_eq!(
            proxy_status_phrase("destination_port_prohibited"),
            "Destination Port Prohibited"
        );
        assert_eq!(
            proxy_status_phrase("destination_ip_prohibited; epn=\"x\""),
            "Destination IP Prohibited"
        );
    }

    #[tokio::test]
    async fn a_refused_pass_marks_the_session_and_wakes_the_engine() {
        let (session, mut seen, server) = fake_edge(401).await;
        let mut dead = session.dead_receiver();
        let refused = session.open_tunnel("example.test:443", 1).await;
        assert!(
            matches!(
                refused,
                Err(MasqueError::ConnectRejected { status: 401, .. })
            ),
            "expected a refused CONNECT"
        );
        assert_eq!(seen.recv().await.unwrap(), "Bearer old");
        // Without this the engine would wait for an idle close that may never
        // come, and the tunnel would look connected while nothing passes.
        assert!(session.pass_rejected());
        assert!(*dead.borrow_and_update());

        session.close();
        server.abort();
    }

    #[tokio::test]
    async fn normalize_proxy_url_parses_literal_and_caps_resolution() {
        // SPD-W-02: parsing stays intact under the 5 s resolution cap; an
        // IP literal needs no DNS at all.
        let edge = normalize_proxy_url("https://127.0.0.1:2499/path")
            .await
            .unwrap();
        assert_eq!(edge.host, "127.0.0.1");
        assert_eq!(edge.port, 2499);
        assert!(edge.ips.iter().any(|ip| ip.is_ipv4()));
        // An unresolvable name returns (empty ips) instead of hanging the
        // connect path on the OS resolver timeout.
        let started = std::time::Instant::now();
        let edge = normalize_proxy_url("nonexistent-host.invalid:2499")
            .await
            .unwrap();
        assert_eq!(edge.host, "nonexistent-host.invalid");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(8),
            "resolution cap not applied: {:?}",
            started.elapsed()
        );
    }

    /// Regression: with the h2 default connection window (64KiB shared by
    /// all streams), a server that sends on several streams while the
    /// client reads nothing stalls at ~64KiB total. The production builder
    /// advertises 16MiB, so 4×512KiB must flow into h2 buffers un-read.
    /// The duplex pipe is tiny (8KiB) so the h2 windows — not the pipe —
    /// are what admit the data.
    #[tokio::test]
    async fn connection_window_admits_megabytes_across_streams_unread() {
        use std::task::Poll;

        let (client_io, server_io) = tokio::io::duplex(8 * 1024);
        let (sender, client_connection) = client_builder().handshake(client_io).await.unwrap();
        let conn = tokio::spawn(async move {
            let _ = client_connection.await;
        });
        let conn_abort = conn.abort_handle();
        let (done_tx, mut done_rx) = tokio::sync::mpsc::channel::<()>(8);
        let server = tokio::spawn(async move {
            let mut server = h2::server::handshake(server_io).await.unwrap();
            while let Some(accepted) = server.accept().await {
                let Ok((_request, mut respond)) = accepted else {
                    break;
                };
                let response = http::Response::builder().status(200).body(()).unwrap();
                let mut body = match respond.send_response(response, false) {
                    Ok(body) => body,
                    Err(_) => continue,
                };
                let done = done_tx.clone();
                tokio::spawn(async move {
                    let chunk = Bytes::from(vec![b'x'; 16 * 1024]);
                    let mut sent = 0usize;
                    while sent < 512 * 1024 {
                        body.reserve_capacity(chunk.len());
                        let granted = std::future::poll_fn(|cx| match body.poll_capacity(cx) {
                            Poll::Ready(Some(Ok(capacity))) => Poll::Ready(capacity),
                            Poll::Ready(Some(Err(_))) | Poll::Ready(None) => Poll::Ready(0),
                            Poll::Pending => Poll::Pending,
                        })
                        .await;
                        if granted == 0 || body.send_data(chunk.clone(), false).is_err() {
                            return;
                        }
                        sent += chunk.len();
                    }
                    let _ = body.send_data(Bytes::new(), true);
                    let _ = done.send(()).await;
                });
            }
        });
        let keepalive = tokio::spawn(async {});
        let keepalive_abort = keepalive.abort_handle();
        let (dead_tx, dead_rx) = tokio::sync::watch::channel(false);
        let session = MasqueSession {
            handle: Arc::new(H2Handle {
                sender,
                alive: Arc::new(AtomicBool::new(true)),
                token: Arc::new(parking_lot::Mutex::new("tok".to_string())),
                auth_cache: parking_lot::Mutex::new(None),
                in_flight: Arc::new(AtomicI64::new(0)),
                gate: StreamGate::new(),
                next_stream: AtomicU64::new(1),
                proxy_host: "edge.test:2499".to_string(),
                timeout: Duration::from_secs(5),
                conn_abort,
                keepalive_abort,
                probe_notify: Arc::new(tokio::sync::Notify::new()),
                probe_force: Arc::new(AtomicBool::new(false)),
            }),
            conn,
            keepalive,
            watch_dead: dead_rx,
            dead_tx,
            pass_rejected: AtomicBool::new(false),
        };

        let mut tunnels = Vec::new();
        for i in 0..4 {
            tunnels.push(session.open_tunnel("example.test:443", i).await.unwrap());
        }
        // Deliberately read nothing: completion of all four sends proves
        // the connection window admitted 2MiB in flight.
        for _ in 0..4 {
            tokio::time::timeout(Duration::from_secs(5), done_rx.recv())
                .await
                .expect("server send stalled below the advertised connection window")
                .unwrap();
        }
        drop(tunnels);
        session.close();
        server.abort();
    }
}
