//! DNS relay for TUN mode.
//!
//! The upstream edge only carries TCP CONNECT streams, so UDP cannot be
//! tunnelled. DNS is the one UDP protocol that must still work, and it is
//! answered here instead: the adapter's resolver points at a dedicated
//! address inside the tunnel subnet (see `netcfg::DNS_ADDRESS`), every query
//! that arrives on port 53 is relayed to a DNS-over-HTTPS endpoint *through
//! the same upstream session*, and the answers are cached.
//!
//! Everything else on UDP (QUIC, voice calls) is refused with an ICMP
//! port-unreachable, which makes clients fall back to TCP immediately.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use parking_lot::Mutex;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};

use crate::engine::{AnyStream, Dialer};

/// The primary is Mozilla's resolver (operated by Cloudflare). The fallback
/// is a different operator on purpose: two hostnames on the same service have
/// no redundancy when that service is the thing that is down.
const UPSTREAMS: [(&str, &str); 2] = [
    ("mozilla.cloudflare-dns.com", "/dns-query"),
    ("dns.google", "/dns-query"),
];

const DNS_MAX_RESPONSE: usize = 4096;
/// 1500 (MTU) - 20 (IPv4) - 8 (UDP).
const DNS_MAX_UDP_RESPONSE: usize = 1472;
const DNS_CACHE_MAX_TTL: Duration = Duration::from_secs(300);
const DNS_MAX_CACHE_ENTRIES: usize = 512;
const DNS_MAX_SHARED_ENTRIES: usize = 256;
/// A resolver client gives up long before a full minute: Windows retries
/// after roughly a second and drops the server after a handful. Two DoH
/// attempts have to fit inside that budget, or the answer arrives after the
/// lookup has already been reported as failed.
const DNS_LOOKUP_TIMEOUT: Duration = Duration::from_secs(6);
/// The per-phase budget for one resolver endpoint attempt inside a lookup:
/// connection setup (queue + handshake) and the exchange each get up to
/// this much. Sharing one deadline across both phases starved the exchange
/// whenever a fresh setup took most of the budget — the exchange then timed
/// out, invalidated the just-established healthy connection, and the relay
/// fell into a permanent setup loop. `exchange_uncached` shrinks the phase
/// budget by the lookup time actually remaining, so the phases together
/// still fit the overall lookup timeout.
const DNS_UPSTREAM_TIMEOUT: Duration = Duration::from_secs(4);
/// How long a failing endpoint is benched. A benched endpoint is skipped
/// immediately instead of consuming another tunnel connection per lookup.
const DNS_UPSTREAM_COOLDOWN: Duration = Duration::from_secs(60);
/// How long a pooled DoH connection is kept before it is dropped.
/// SPD-W-06: the old 90 s expiry re-cold every lookup after a short phone/browser
/// pause. An idle HTTP/2 connection sends no keepalive traffic, and its
/// driver clears `alive` when the tunnel or edge drops it, so keeping it
/// pooled much longer costs no radio wakeups and avoids repeated
/// CONNECT+TLS+H2 handshakes across idle gaps.
const DNS_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);
/// SPD-W-06: how long `start_tun` waits for the resolver warm-up before
/// publishing `Connected`. The warm-up task keeps running in the background
/// if it outlives this cap, so the first user lookup still finds it in flight
/// or finished rather than starting a duplicate setup.
pub const DNS_CONNECT_WARM_CAP: Duration = Duration::from_secs(2);
/// A fresh connection setup (MASQUE CONNECT + TLS + HTTP/2) cannot finish
/// in less than this. Attempts whose phase budget is below it (the lookup
/// is nearly out of time) report as contended rather than starting a
/// handshake that is already doomed — and, historically, benching the
/// endpoint for a minute over it.
const DNS_MIN_ATTEMPT_BUDGET: Duration = Duration::from_millis(800);
/// The budget for the warm-up, which runs while nothing is waiting on a
/// lookup.
const DNS_WARMUP_TIMEOUT: Duration = Duration::from_secs(20);
/// At most this many resolver requests may be in flight at once. The
/// semaphore is deliberately much smaller than Windows' retry storm.
const DNS_MAX_IN_FLIGHT: usize = 12;
/// At most this many resolver connections may be established at once.
const DNS_MAX_SETUPS: usize = 2;
/// At most this many UDP answers may wait to be written back to Windows.
const DNS_MAX_UDP_PENDING: usize = 32;

static NEXT_CONN_ID: AtomicU64 = AtomicU64::new(1);

fn epoch_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Marks a pooled resolver connection dead even when its driver task is
/// aborted before it can run its normal cleanup.
struct AliveGuard(Arc<AtomicBool>);

impl Drop for AliveGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

#[derive(Debug)]
enum DohError {
    Http(u16),
    Transport(String),
    Protocol(String),
}

/// Why one attempt against an endpoint failed. The distinction matters for
/// benching: a *contended* attempt never touched the network — it timed out
/// waiting for another lookup's connection setup, or had too little budget
/// left to start one. Benching the endpoint for that punishes an endpoint
/// whose connection may have just become healthy, and under a retry storm
/// the bench horizon kept sliding forward so recovery waited for the storm
/// to pause instead of for the network to come back.
#[derive(Debug)]
enum PostError {
    /// The endpoint was tried and failed (setup or exchange). Bench it.
    Failed(String),
    /// Another lookup is establishing the connection, or this attempt had
    /// no usable budget left to start. Do not bench the endpoint.
    Contended(String),
}

impl PostError {
    fn message(&self) -> &str {
        match self {
            Self::Failed(message) | Self::Contended(message) => message,
        }
    }
}

impl std::fmt::Display for DohError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Http(status) => write!(f, "HTTP {status}"),
            Self::Transport(message) | Self::Protocol(message) => f.write_str(message),
        }
    }
}

/// A live DNS-over-HTTPS connection. One connection carries many HTTP/2
/// request streams; it is never taken exclusively for a single lookup.
struct DohConn {
    id: u64,
    sender: h2::client::SendRequest<Bytes>,
    alive: Arc<AtomicBool>,
    abort: tokio::task::AbortHandle,
    last_used: Arc<AtomicU64>,
    active: Arc<AtomicI64>,
    host: String,
    path: String,
}

impl DohConn {
    fn is_usable(&self) -> bool {
        if !self.alive.load(Ordering::Relaxed) {
            return false;
        }
        // A connection with an active request is not idle. Keep it until the
        // request completes; its own timeout invalidates a wedged stream.
        if self.active.load(Ordering::Relaxed) > 0 {
            return true;
        }
        let now = epoch_millis();
        let last = self.last_used.load(Ordering::Relaxed);
        now.saturating_sub(last) < DNS_IDLE_TIMEOUT.as_millis() as u64
    }

    fn lease(&self) -> DohLease {
        self.active.fetch_add(1, Ordering::Relaxed);
        self.last_used.store(epoch_millis(), Ordering::Relaxed);
        DohLease {
            id: self.id,
            sender: self.sender.clone(),
            alive: self.alive.clone(),
            active: self.active.clone(),
            host: self.host.clone(),
            path: self.path.clone(),
        }
    }
}

impl Drop for DohConn {
    fn drop(&mut self) {
        // Aborting drops the HTTP/2 connection, which drops the TLS stream
        // and with it the tunnel to the resolver. Without this a discarded
        // connection would stay open until the edge closed it.
        self.abort.abort();
    }
}

/// A clone of a pooled connection's request sender. The clone is safe to
/// use concurrently: every request opens its own HTTP/2 stream.
struct DohLease {
    id: u64,
    sender: h2::client::SendRequest<Bytes>,
    alive: Arc<AtomicBool>,
    active: Arc<AtomicI64>,
    host: String,
    path: String,
}

impl Drop for DohLease {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::Relaxed);
    }
}

/// One resolver endpoint and its reusable connection.
struct DohEndpoint {
    host: String,
    path: String,
    conn: AsyncMutex<Option<DohConn>>,
    down_until: Mutex<Option<Instant>>,
}

impl DohEndpoint {
    fn is_benched(&self) -> bool {
        self.down_until
            .lock()
            .is_some_and(|until| until > Instant::now())
    }

    fn bench_until(&self) -> Option<Instant> {
        *self.down_until.lock()
    }

    fn bench(&self, duration: Duration) {
        *self.down_until.lock() = Some(Instant::now() + duration);
    }

    fn clear_bench(&self) {
        *self.down_until.lock() = None;
    }
}

type SharedDnsResult = Result<(Vec<u8>, String), String>;
type SharedDnsValue = Option<SharedDnsResult>;

/// The result shared by callers asking the same DNS question at once.
#[derive(Clone)]
struct SharedExchange {
    id: u64,
    tx: tokio::sync::watch::Sender<SharedDnsValue>,
    rx: tokio::sync::watch::Receiver<SharedDnsValue>,
}

impl SharedExchange {
    fn new(id: u64) -> Self {
        let (tx, rx) = tokio::sync::watch::channel(None);
        Self { id, tx, rx }
    }

    async fn wait(&self) -> Result<(Vec<u8>, String), String> {
        let mut rx = self.rx.clone();
        loop {
            if let Some(result) = rx.borrow().clone() {
                return result;
            }
            if rx.changed().await.is_err() {
                return Err("the DNS lookup was cancelled".to_string());
            }
        }
    }
}

/// Completes or cancels the leader's shared exchange. Its Drop path is the
/// important one: a cancelled lookup must wake every waiter instead of
/// leaving them on a watch channel that will never change.
struct ExchangeGuard<'a> {
    relay: &'a DnsRelay,
    key: Vec<u8>,
    shared: SharedExchange,
    completed: bool,
}

impl<'a> ExchangeGuard<'a> {
    fn new(relay: &'a DnsRelay, key: Vec<u8>, shared: SharedExchange) -> Self {
        Self {
            relay,
            key,
            shared,
            completed: false,
        }
    }

    fn complete(&mut self, result: &Result<(Vec<u8>, String), String>) {
        let _ = self.shared.tx.send(Some(result.clone()));
        self.completed = true;
        self.relay.remove_shared(&self.key, self.shared.id);
    }
}

impl Drop for ExchangeGuard<'_> {
    fn drop(&mut self) {
        if !self.completed {
            let _ = self
                .shared
                .tx
                .send(Some(Err("the DNS lookup was cancelled".to_string())));
            self.relay.remove_shared(&self.key, self.shared.id);
        }
    }
}

type DnsCache = HashMap<Vec<u8>, (Vec<u8>, Instant)>;
type IpHostMap = HashMap<std::net::Ipv4Addr, (String, Instant)>;

const MAX_IP_HOST_ENTRIES: usize = 2048;

/// Relays DNS queries from the tunnel to a DoH resolver, through the tunnel.
pub struct DnsRelay {
    dialer: Arc<Dialer>,
    endpoints: Vec<DohEndpoint>,
    cache: Mutex<DnsCache>,
    /// Fastly MASQUE egress often times out on IP-literal CONNECTs while
    /// accepting hostname CONNECTs in ~100 ms. Recording A-record answers
    /// here lets TUN TCP handlers CONNECT by hostname immediately with zero
    /// sniff/peek delay.
    ip_hosts: Mutex<IpHostMap>,
    in_flight: Mutex<HashMap<Vec<u8>, SharedExchange>>,
    next_exchange: AtomicU64,
    request_limit: Arc<Semaphore>,
    setup_limit: Arc<Semaphore>,
    queries: AtomicI64,
    answered: AtomicI64,
    failed: AtomicI64,
    cache_hits: AtomicI64,
    seen_session_gen: AtomicU64,
    runtime: Option<tokio::runtime::Handle>,
    warm_running: AtomicBool,
}

/// SPD-W-06: the relay belonging to the live TUN forwarder, if any, so an
/// OS network handover can re-warm both resolver endpoints without threading
/// an Arc through the engine.
static ACTIVE_RELAY: Mutex<Option<std::sync::Weak<DnsRelay>>> = Mutex::new(None);

/// Registers the relay created by `start_tun` for network-change warm-ups.
/// The weak reference clears itself when the TUN forwarder drops the relay.
pub fn register_active(relay: &Arc<DnsRelay>) {
    *ACTIVE_RELAY.lock() = Some(Arc::downgrade(relay));
}

impl Drop for DnsRelay {
    fn drop(&mut self) {
        let mut slot = ACTIVE_RELAY.lock();
        if slot
            .as_ref()
            .is_some_and(|weak| weak.as_ptr() == self as *const DnsRelay)
        {
            *slot = None;
        }
    }
}

/// Re-warms the live relay after a network handover (no-op when no TUN
/// relay is active). Called from JNI/watcher threads, so the relay uses the
/// Tokio runtime handle captured when it was created.
pub fn warm_active() {
    let relay = ACTIVE_RELAY.lock().as_ref().and_then(|weak| weak.upgrade());
    if let Some(relay) = relay {
        relay.warm_in_background();
    }
}

impl DnsRelay {
    /// `primary_override` replaces Mozilla's resolver when the user configured
    /// one; the second endpoint stays a different operator for redundancy.
    pub fn new(dialer: Arc<Dialer>, primary_override: &str) -> Self {
        let mut hosts: Vec<(String, String)> = UPSTREAMS
            .iter()
            .map(|(host, path)| (host.to_string(), path.to_string()))
            .collect();
        if !primary_override.trim().is_empty() {
            hosts[0].0 = primary_override.trim().to_string();
        }
        let endpoints = hosts
            .into_iter()
            .map(|(host, path)| DohEndpoint {
                host,
                path,
                conn: AsyncMutex::new(None),
                down_until: Mutex::new(None),
            })
            .collect();
        Self {
            dialer,
            endpoints,
            cache: Mutex::new(HashMap::new()),
            ip_hosts: Mutex::new(HashMap::new()),
            in_flight: Mutex::new(HashMap::new()),
            next_exchange: AtomicU64::new(1),
            request_limit: Arc::new(Semaphore::new(DNS_MAX_IN_FLIGHT)),
            setup_limit: Arc::new(Semaphore::new(DNS_MAX_SETUPS)),
            queries: AtomicI64::new(0),
            answered: AtomicI64::new(0),
            failed: AtomicI64::new(0),
            cache_hits: AtomicI64::new(0),
            seen_session_gen: AtomicU64::new(0),
            runtime: tokio::runtime::Handle::try_current().ok(),
            warm_running: AtomicBool::new(false),
        }
    }

    /// Opens connections to both resolver endpoints while nothing is waiting
    /// on a lookup. A cold TLS handshake through a tunnel that has just come
    /// up can take longer than one attempt's share of the budget, and a
    /// lookup that misses the budget is reported to Windows as a failure even
    /// though nothing is wrong. Warming the fallback too means a primary
    /// failure does not drop the next lookup onto a cold secondary.
    pub async fn warm(&self) {
        let query = build_query("example.com");
        let generation = self.dialer.session_generation();
        let attempts = (0..self.endpoints.len()).map(|idx| {
            let query = &query;
            async move {
                let host = self.endpoints[idx].host.as_str();
                match self.post(idx, query, DNS_WARMUP_TIMEOUT, true).await {
                    Ok(_) => tod_core::log::debug_at(
                        tod_core::log::Layer::Network,
                        format!("DNS-over-HTTPS endpoint warmed up through the tunnel host={host}"),
                    ),
                    Err(e) => {
                        // A contended warm-up means another lookup is already
                        // establishing the connection; only a real failure
                        // benches, and only if the session it failed on is
                        // still the live one (a rebuild clears the bench on
                        // the next lookup, so do not poison the new session).
                        if matches!(e, PostError::Failed(_))
                            && self.dialer.session_generation() == generation
                        {
                            self.mark_down(idx, e.message());
                        }
                        tod_core::log::debug_at(
                            tod_core::log::Layer::Network,
                            format!(
                                "DNS-over-HTTPS warmup failed host={host}: {}",
                                e.message()
                            ),
                        );
                    }
                }
            }
        });
        futures::future::join_all(attempts).await;
    }

    /// Runs the warm-up before `Connected` is published, waiting at most
    /// `cap`. When the cap expires the warm-up task stays alive in the
    /// background instead of being cancelled, so its handshake still feeds
    /// the pool for the first user lookup.
    pub async fn warm_before_connect(self: &Arc<Self>, cap: Duration) -> bool {
        let relay = Arc::clone(self);
        let mut task = tokio::spawn(async move { relay.warm().await });
        match tokio::time::timeout(cap, &mut task).await {
            Ok(Ok(())) => true,
            Ok(Err(_)) => false,
            Err(_) => {
                tod_core::log::debug_at(
                    tod_core::log::Layer::Network,
                    format!(
                        "DNS-over-HTTPS warmup is still running after {}ms; continuing in background",
                        cap.as_millis()
                    ),
                );
                false
            }
        }
    }

    /// Warms both endpoints from a non-async thread (OS network handover),
    /// single-flight so a burst of callbacks does not stack warm-up tasks.
    pub fn warm_in_background(self: &Arc<Self>) {
        if self.warm_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(runtime) = self.runtime.clone() else {
            self.warm_running.store(false, Ordering::SeqCst);
            return;
        };
        let relay = Arc::clone(self);
        runtime.spawn(async move {
            relay.warm().await;
            relay.warm_running.store(false, Ordering::SeqCst);
        });
    }

    /// The counters, for the heartbeat: (queries, answered, failed, cache
    /// hits).
    pub fn snapshot(&self) -> (i64, i64, i64, i64) {
        (
            self.queries.load(Ordering::Relaxed),
            self.answered.load(Ordering::Relaxed),
            self.failed.load(Ordering::Relaxed),
            self.cache_hits.load(Ordering::Relaxed),
        )
    }

    /// Answers one query.
    pub async fn handle(&self, query: &[u8]) -> Result<Vec<u8>, String> {
        // A replacement session invalidates everything failure-shaped from
        // the old one: pooled connections are re-leased lazily, and
        // benches accrued during the dead window must not outlive it.
        let gen = self.dialer.session_generation();
        if self.seen_session_gen.swap(gen, Ordering::Relaxed) != gen {
            for endpoint in &self.endpoints {
                endpoint.clear_bench();
            }
        }
        let n = self.queries.fetch_add(1, Ordering::Relaxed) + 1;
        let started = Instant::now();
        // DNS names are browsing history: never persist them to the log
        // unless the user explicitly enabled verbose logging. Compute the
        // label lazily so the common path does not format it at all.
        let label_for_log = |query: &[u8]| {
            if tod_core::log::is_verbose() {
                question_label(query)
            } else {
                "<redacted>".to_string()
            }
        };
        let result = if let Some(nodata) = Self::aaaa_nodata_response(query) {
            Ok((nodata, "v4-only-nodata".to_string()))
        } else {
            match tokio::time::timeout(DNS_LOOKUP_TIMEOUT, self.exchange(query)).await {
                Ok(result) => result,
                Err(_) => Err("the DNS lookup timed out".to_string()),
            }
        };
        match result {
            Ok((mut resp, source)) => {
                // The transaction ID belongs to this datagram. A coalesced
                // answer was produced for another copy of the same question,
                // so it must be given this query's ID before it is returned.
                if query.len() >= 2 && resp.len() >= 2 {
                    resp[0] = query[0];
                    resp[1] = query[1];
                }
                self.answered.fetch_add(1, Ordering::Relaxed);
                if source == "cache" {
                    self.cache_hits.fetch_add(1, Ordering::Relaxed);
                }
                if n == 1 {
                    // One unconditional line: proof the relay is on the path.
                    // No query name: it would persist browsing history to
                    // app.log by default.
                    tod_core::log::info_at(
                        tod_core::log::Layer::Network,
                        format!(
                            "tun: dns relay is answering through the tunnel (first query via {source})"
                        ),
                    );
                }
                tod_core::log::debug_at(
                    tod_core::log::Layer::Network,
                    format!(
                        "dns query={n} name={} response_bytes={} duration_ms={} via={source}",
                        label_for_log(query),
                        resp.len(),
                        started.elapsed().as_millis()
                    ),
                );
                Ok(resp)
            }
            Err(e) => {
                self.failed.fetch_add(1, Ordering::Relaxed);
                tod_core::log::warn_at(
                    tod_core::log::Layer::Network,
                    format!(
                        "dns query={n} name={} failed duration_ms={} error={e}",
                        label_for_log(query),
                        started.elapsed().as_millis()
                    ),
                );
                Err(e)
            }
        }
    }

    /// Build a minimal NOERROR/NODATA reply for AAAA queries while the tunnel is
    /// IPv4-only, so clients fall straight back to IPv4 instead of hitting the
    /// `::/0` sinkhole.
    fn aaaa_nodata_response(query: &[u8]) -> Option<Vec<u8>> {
        if query.len() < 12 {
            return None;
        }
        let q = question_section(query)?;
        if q.len() < 5 {
            return None;
        }
        let qtype = u16::from_be_bytes([q[q.len() - 4], q[q.len() - 3]]);
        let qclass = u16::from_be_bytes([q[q.len() - 2], q[q.len() - 1]]);
        if qtype != 28 || qclass != 1 {
            return None;
        }
        let mut out = Vec::with_capacity(12 + q.len());
        out.extend_from_slice(&query[0..2]); // transaction ID
        out.extend_from_slice(&[0x81, 0x80]); // QR=1, RD=1, RA=1, NOERROR
        out.extend_from_slice(&[0x00, 0x01]); // QDCOUNT = 1
        out.extend_from_slice(&[0x00, 0x00]); // ANCOUNT = 0
        out.extend_from_slice(&[0x00, 0x00]); // NSCOUNT = 0
        out.extend_from_slice(&[0x00, 0x00]); // ARCOUNT = 0
        out.extend_from_slice(&q);
        Some(out)
    }

    async fn exchange(&self, query: &[u8]) -> Result<(Vec<u8>, String), String> {
        if let Some(key) = semantic_key(query) {
            if let Some(cached) = self.cache_get(&key) {
                return Ok((cached, "cache".to_string()));
            }
            return self.coalesced(key, query).await;
        }
        self.exchange_uncached(query).await
    }

    /// Coalesces identical questions that arrive at the same time. Windows
    /// retries a failed lookup aggressively, and without this every retry
    /// opened its own resolver tunnel.
    async fn coalesced(&self, key: Vec<u8>, query: &[u8]) -> Result<(Vec<u8>, String), String> {
        let bypass_shared = {
            let in_flight = self.in_flight.lock();
            !in_flight.contains_key(&key) && in_flight.len() >= DNS_MAX_SHARED_ENTRIES
        };
        if bypass_shared {
            // A hostile or broken client can ask an unbounded number of
            // distinct questions. Bypass coalescing once the coordinator is
            // full; the request semaphore still bounds upstream work.
            return self.exchange_uncached(query).await;
        }
        let (shared, leader) = {
            let mut in_flight = self.in_flight.lock();
            if let Some(existing) = in_flight.get(&key).cloned() {
                if !existing.tx.is_closed() {
                    (existing, false)
                } else {
                    in_flight.remove(&key);
                    let shared =
                        SharedExchange::new(self.next_exchange.fetch_add(1, Ordering::Relaxed));
                    in_flight.insert(key.clone(), shared.clone());
                    (shared, true)
                }
            } else {
                let shared =
                    SharedExchange::new(self.next_exchange.fetch_add(1, Ordering::Relaxed));
                in_flight.insert(key.clone(), shared.clone());
                (shared, true)
            }
        };

        if !leader {
            let result = shared.wait().await;
            if result.is_err() {
                self.remove_shared(&key, shared.id);
            }
            return result;
        }

        let mut guard = ExchangeGuard::new(self, key.clone(), shared.clone());
        let result = self.exchange_uncached(query).await;
        guard.complete(&result);
        result
    }

    fn remove_shared(&self, key: &[u8], id: u64) {
        let mut in_flight = self.in_flight.lock();
        if in_flight.get(key).is_some_and(|shared| shared.id == id) {
            in_flight.remove(key);
        }
    }

    async fn exchange_uncached(&self, query: &[u8]) -> Result<(Vec<u8>, String), String> {
        let permit = self
            .request_limit
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| "the DNS request limit was closed".to_string())?;
        let _permit = permit;

        let candidates = self.candidates();
        if candidates.is_empty() {
            return Err("all DNS-over-HTTPS endpoints are temporarily unavailable".to_string());
        }

        let mut last = String::new();
        let started = Instant::now();
        let total = candidates.len();
        for (position, (idx, probe)) in candidates.iter().enumerate() {
            // Size this attempt's phase budget by the lookup time actually
            // remaining, reserving a slice for each later candidate so a
            // slow first endpoint cannot starve the fallback of a real
            // attempt. Attempts starting with almost no time left are
            // skipped instead of being cancelled mid-handshake by the
            // outer lookup timeout (which would lose the bench decision).
            let remaining = DNS_LOOKUP_TIMEOUT.saturating_sub(started.elapsed());
            if remaining < DNS_MIN_ATTEMPT_BUDGET {
                break;
            }
            let reserve = Duration::from_secs(1) * (total - position - 1) as u32;
            let budget = remaining
                .saturating_sub(reserve)
                .min(DNS_UPSTREAM_TIMEOUT)
                .max(DNS_MIN_ATTEMPT_BUDGET);
            match self.post(*idx, query, budget, *probe).await {
                Ok(resp) => {
                    self.mark_up(*idx);
                    self.record_ip_hosts(query, &resp);
                    if is_cacheable_dns_response(&resp) {
                        if let Some(key) = semantic_key(query) {
                            self.cache_put(&key, &resp);
                        }
                    }
                    return Ok((resp, self.endpoints[*idx].host.clone()));
                }
                Err(e) => {
                    // Only a real attempt failure benches the endpoint. A
                    // contended attempt (another lookup is establishing the
                    // connection, or this one's budget ran out queued behind
                    // it) says nothing about the endpoint's health.
                    if matches!(e, PostError::Failed(_)) {
                        self.mark_down(*idx, e.message());
                    }
                    last = e.message().to_string();
                }
            }
        }
        Err(if last.is_empty() {
            "no DNS-over-HTTPS endpoint answered".to_string()
        } else {
            last
        })
    }

    async fn post(
        &self,
        idx: usize,
        query: &[u8],
        budget: Duration,
        ignore_bench: bool,
    ) -> Result<Vec<u8>, PostError> {
        let endpoint = &self.endpoints[idx];
        if !ignore_bench && endpoint.is_benched() {
            // Nothing was attempted (another lookup benched it in the
            // meantime), so this must not extend the bench either.
            return Err(PostError::Contended(format!(
                "{} is temporarily benched",
                endpoint.host
            )));
        }

        // Setup and exchange are separate phases with separate budgets
        // (`budget` each, sized by the caller from the lookup time left).
        // Sharing one deadline across both starved the exchange whenever a
        // fresh setup consumed most of it: the exchange timed out, the
        // just-established connection was invalidated and the endpoint
        // benched, and every following lookup repeated the doomed setup —
        // a permanent outage loop after the first transient stall.
        //
        // `lease` holds the endpoint lock across dial+TLS+H2, so its phase
        // timeouts are what bound a stalling setup (warmup has no outer
        // caller timeout to free it).
        let lease = self.lease(idx, budget).await?;
        let result = tokio::time::timeout(budget, self.exchange_doh(&lease, query)).await;
        let failed = |message: String| PostError::Failed(message);
        match result {
            Ok(Ok(response)) => Ok(response),
            Ok(Err(DohError::Http(status))) => {
                Err(failed(format!("{} returned HTTP {status}", endpoint.host)))
            }
            Ok(Err(DohError::Protocol(message))) => {
                Err(failed(format!("{}: {message}", endpoint.host)))
            }
            Ok(Err(DohError::Transport(message))) => {
                self.invalidate(idx, lease.id).await;
                Err(failed(format!("{}: {message}", endpoint.host)))
            }
            Err(_) => {
                // A timed-out request may have left the shared HTTP/2
                // connection wedged. Do not return it to the pool.
                self.invalidate(idx, lease.id).await;
                Err(failed(format!(
                    "{} did not answer within {:?}",
                    self.endpoints[idx].host, budget
                )))
            }
        }
    }

    /// Returns a clone of the endpoint's reusable connection, opening it only
    /// when there is no live one. The endpoint lock makes setup singleflight:
    /// concurrent DNS queries wait for one handshake instead of opening
    /// hundreds of tunnels.
    ///
    /// Each phase gets its own `budget`: waiting for the lock, then (only
    /// if a setup is actually needed) opening the connection. A lookup that
    /// spent its queue budget behind another lookup's successful setup
    /// leases the pooled connection immediately and still gets a full
    /// exchange budget in `post`; a lookup queued behind a *failed* setup
    /// starts its own handshake with a full phase budget rather than a
    /// deadline that expired while it waited. Only a budget too small for
    /// any handshake to finish (`DNS_MIN_ATTEMPT_BUDGET`) reports
    /// `Contended` instead of attempting — and queue timeouts report
    /// `Contended` too, since the attempt in progress belongs to another
    /// lookup and says nothing about this endpoint's health.
    async fn lease(&self, idx: usize, budget: Duration) -> Result<DohLease, PostError> {
        let endpoint = &self.endpoints[idx];
        let contended = || {
            PostError::Contended(format!(
                "{} connection setup is still in progress",
                endpoint.host
            ))
        };
        let mut pooled = tokio::time::timeout(budget, endpoint.conn.lock())
            .await
            .map_err(|_| contended())?;
        if let Some(conn) = pooled.as_ref() {
            if conn.is_usable() {
                return Ok(conn.lease());
            }
        }
        // Drop the stale connection before opening its replacement.
        *pooled = None;

        if budget < DNS_MIN_ATTEMPT_BUDGET {
            return Err(contended());
        }
        let _setup = tokio::time::timeout(budget, self.setup_limit.clone().acquire_owned())
            .await
            .map_err(|_| contended())?
            .map_err(|_| PostError::Failed("the DNS connection limit was closed".to_string()))?;
        let conn = {
            let phase_deadline = Instant::now() + budget;
            loop {
                let remaining = phase_deadline.saturating_duration_since(Instant::now());
                if remaining < DNS_MIN_ATTEMPT_BUDGET {
                    return Err(contended());
                }
                match tokio::time::timeout(remaining, self.connect(idx)).await {
                    Ok(Ok(conn)) => break conn,
                    Ok(Err(error)) if error.contains("no usable upstream proxy session") => {
                        // A session replacement is in flight; wait briefly and
                        // retry within the phase budget instead of failing fast.
                        let wait = Duration::from_millis(250)
                            .min(phase_deadline.saturating_duration_since(Instant::now()));
                        if wait.is_zero() {
                            return Err(contended());
                        }
                        tokio::time::sleep(wait).await;
                    }
                    Ok(Err(error)) => return Err(PostError::Failed(error)),
                    Err(_) => {
                        // A setup that merely ran out of its phase budget says
                        // little about the endpoint: treat it like contention.
                        return Err(PostError::Contended(format!(
                            "{} connection setup timed out",
                            endpoint.host
                        )));
                    }
                }
            }
        };
        let lease = conn.lease();
        *pooled = Some(conn);
        Ok(lease)
    }

    async fn invalidate(&self, idx: usize, id: u64) {
        let mut pooled = self.endpoints[idx].conn.lock().await;
        if pooled.as_ref().is_some_and(|conn| conn.id == id) {
            *pooled = None;
        }
    }

    async fn connect(&self, idx: usize) -> Result<DohConn, String> {
        let host = self.endpoints[idx].host.as_str();
        let path = self.endpoints[idx].path.as_str();
        let authority = format!("{host}:443");
        // Always through the tunnel: a direct dial would be captured by the
        // tunnel's own default route and routed straight back in.
        let connect_started = std::time::Instant::now();
        let flow_id = tod_core::log::next_flow_id();
        tod_core::log::debug_at(
            tod_core::log::Layer::Presentation,
            format!("flow={flow_id} DoH tunnel connection starting host={host}"),
        );
        let stream = self
            .dialer
            .dial_tunnel_flow(authority, flow_id)
            .await
            .map_err(|e| format!("{host}: {e}"))?;
        let tls = tls_connect(stream, host).await?;
        tod_core::log::debug_at(
            tod_core::log::Layer::Presentation,
            format!(
                "flow={flow_id} DoH tunnel connection ready host={host} duration_ms={}",
                connect_started.elapsed().as_millis()
            ),
        );
        // DoH answers are tiny: a 64KiB/256KiB window on Android (instead of
        // desktop-class 4MiB/32MiB) frees mobile RAM without hurting queries.
        let (stream_window, conn_window) = if cfg!(target_os = "android") {
            (64 * 1024, 256 * 1024)
        } else {
            (4 * 1024 * 1024, 32 * 1024 * 1024)
        };
        let (sender, connection) = h2::client::Builder::new()
            .initial_window_size(stream_window)
            // Connection window defaults to 64KB shared across streams
            // (see masque.rs); concurrent queries share it here too.
            .initial_connection_window_size(conn_window)
            .max_header_list_size(16 * 1024)
            .handshake(tls)
            .await
            .map_err(|e| format!("{host}: HTTP/2 handshake: {e}"))?;
        let alive = Arc::new(AtomicBool::new(true));
        let alive_task = alive.clone();
        let task = tokio::spawn(async move {
            let _guard = AliveGuard(alive_task);
            let _ = connection.await;
        });
        let abort = task.abort_handle();
        Ok(DohConn {
            id: NEXT_CONN_ID.fetch_add(1, Ordering::Relaxed),
            sender,
            alive,
            abort,
            last_used: Arc::new(AtomicU64::new(epoch_millis())),
            active: Arc::new(AtomicI64::new(0)),
            host: host.to_string(),
            path: path.to_string(),
        })
    }

    async fn exchange_doh(&self, conn: &DohLease, query: &[u8]) -> Result<Vec<u8>, DohError> {
        if !conn.alive.load(Ordering::Relaxed) {
            return Err(DohError::Transport(
                "the HTTP/2 connection closed".to_string(),
            ));
        }
        let request = http::Request::builder()
            .method("POST")
            .version(http::Version::HTTP_2)
            .uri(format!("https://{}{}", conn.host, conn.path))
            .header("content-type", "application/dns-message")
            .header("accept", "application/dns-message")
            .header("content-length", query.len())
            .body(())
            .map_err(|e| DohError::Protocol(format!("building the DoH request: {e}")))?;
        let mut sender = conn
            .sender
            .clone()
            .ready()
            .await
            .map_err(|e| DohError::Transport(format!("HTTP/2 was not ready: {e}")))?;
        let (response_fut, mut send_stream) = sender
            .send_request(request, false)
            .map_err(|e| DohError::Transport(format!("sending the DoH request: {e}")))?;
        send_stream
            .send_data(Bytes::copy_from_slice(query), true)
            .map_err(|e| DohError::Transport(format!("sending the DNS query: {e}")))?;
        let response = response_fut
            .await
            .map_err(|e| DohError::Transport(format!("reading the DoH response: {e}")))?;
        if !response.status().is_success() {
            // The response body is deliberately not logged. It is bounded,
            // but it can echo resolver diagnostics that have no place in an
            // application log.
            return Err(DohError::Http(response.status().as_u16()));
        }
        if let Some(length) = response.headers().get(http::header::CONTENT_LENGTH) {
            let length = length
                .to_str()
                .map_err(|_| DohError::Protocol("invalid DoH content-length".to_string()))?;
            let length = length
                .parse::<usize>()
                .map_err(|_| DohError::Protocol("invalid DoH content-length".to_string()))?;
            if length > DNS_MAX_RESPONSE {
                return Err(DohError::Protocol(format!(
                    "DoH response exceeds {DNS_MAX_RESPONSE} bytes"
                )));
            }
        }
        let mut body = response.into_body();
        let mut out = Vec::new();
        while let Some(chunk) = body.data().await {
            let bytes =
                chunk.map_err(|e| DohError::Transport(format!("reading the DoH response: {e}")))?;
            if out.len().saturating_add(bytes.len()) > DNS_MAX_RESPONSE {
                // Never return or cache a partial DNS message.
                return Err(DohError::Protocol(format!(
                    "DoH response exceeds {DNS_MAX_RESPONSE} bytes"
                )));
            }
            out.extend_from_slice(&bytes);
        }
        if out.len() < 12 {
            return Err(DohError::Protocol("short DNS response".to_string()));
        }
        validate_dns_response(query, &out)
            .map_err(|message| DohError::Protocol(message.to_string()))?;
        Ok(out)
    }

    /// The endpoints to try, in order, skipping any that failed recently.
    /// When every endpoint is benched, one half-open probe is allowed so two
    /// transient failures cannot turn into a full minute-long DNS outage.
    /// The probe flag must reach `post` as `ignore_bench`: returning the
    /// synthetic "temporarily benched" error for it (and benching on that
    /// error) pushed both horizons forward forever under retry traffic, so
    /// the probe never actually touched the network.
    fn candidates(&self) -> Vec<(usize, bool)> {
        let available: Vec<(usize, bool)> = (0..self.endpoints.len())
            .filter(|idx| !self.endpoints[*idx].is_benched())
            .map(|idx| (idx, false))
            .collect();
        if !available.is_empty() {
            return available;
        }
        let earliest = self
            .endpoints
            .iter()
            .enumerate()
            .filter_map(|(idx, endpoint)| endpoint.bench_until().map(|until| (until, idx)))
            .min_by_key(|(until, _)| *until)
            .map(|(_, idx)| (idx, true));
        earliest.into_iter().collect()
    }

    fn mark_down(&self, idx: usize, err: &str) {
        let endpoint = &self.endpoints[idx];
        let first = !endpoint.is_benched();
        endpoint.bench(DNS_UPSTREAM_COOLDOWN);
        // Both DoH resolvers ride through the tunnel; when one stalls enough
        // to be benched, ask the session keepalive to probe the H2 edge right
        // away rather than waiting for the next 30s periodic PING.
        self.dialer.request_liveness_probe();
        if first {
            tod_core::log::warn_at(
                tod_core::log::Layer::Network,
                format!(
                    "DNS endpoint {} is not answering ({err}); it is benched for {:?}",
                    endpoint.host, DNS_UPSTREAM_COOLDOWN
                ),
            );
        }
    }

    fn mark_up(&self, idx: usize) {
        self.endpoints[idx].clear_bench();
    }

    fn cache_get(&self, key: &[u8]) -> Option<Vec<u8>> {
        let mut cache = self.cache.lock();
        match cache.get(key) {
            Some((resp, expires)) if *expires > Instant::now() => Some(resp.clone()),
            Some(_) => {
                cache.remove(key);
                None
            }
            None => None,
        }
    }

    fn cache_put(&self, key: &[u8], resp: &[u8]) {
        let ttl = min_ttl(resp).unwrap_or(60);
        // A zero TTL means the answer must not be reused. Other short TTLs
        // are honored exactly instead of being extended to a local minimum.
        if ttl == 0 {
            return;
        }
        let ttl = ttl.min(DNS_CACHE_MAX_TTL.as_secs() as u32);
        let expires = Instant::now() + Duration::from_secs(ttl as u64);
        let mut cache = self.cache.lock();
        if cache.len() >= DNS_MAX_CACHE_ENTRIES {
            // Evict expired entries first; if still full, drop only the
            // quarter expiring soonest instead of wiping the whole cache
            // (which caused a thundering re-lookup herd every 512 entries).
            let now = Instant::now();
            cache.retain(|_, (_, exp)| *exp > now);
            if cache.len() >= DNS_MAX_CACHE_ENTRIES {
                let mut by_expiry: Vec<Instant> = cache.values().map(|(_, exp)| *exp).collect();
                by_expiry.sort();
                let cutoff = by_expiry[DNS_MAX_CACHE_ENTRIES / 4];
                cache.retain(|_, (_, exp)| *exp > cutoff);
            }
        }
        cache.insert(key.to_vec(), (resp.to_vec(), expires));
    }

    fn record_ip_hosts(&self, query: &[u8], resp: &[u8]) {
        let Some(host) = question_hostname(query) else {
            return;
        };
        let addrs = extract_ipv4_answers(resp);
        if addrs.is_empty() {
            return;
        }
        let ttl = min_ttl(resp)
            .unwrap_or(60)
            .clamp(30, DNS_CACHE_MAX_TTL.as_secs() as u32);
        let now = Instant::now();
        let expires = now + Duration::from_secs(ttl as u64);
        let mut map = self.ip_hosts.lock();
        if map.len() + addrs.len() > MAX_IP_HOST_ENTRIES {
            map.retain(|_, (_, exp)| *exp > now);
            if map.len() + addrs.len() > MAX_IP_HOST_ENTRIES {
                map.clear();
            }
        }
        for ip in addrs {
            map.insert(ip, (host.clone(), expires));
        }
    }

    /// Returns the most recently resolved DNS hostname for `ip`, if still
    /// fresh. Used so TUN TCP flows can send `CONNECT <host>:<port>` instead
    /// of raw IP literals (which time out at Fastly's MASQUE egress).
    pub fn hostname_for(&self, ip: std::net::IpAddr) -> Option<String> {
        let std::net::IpAddr::V4(v4) = ip else {
            return None;
        };
        let mut map = self.ip_hosts.lock();
        match map.get(&v4) {
            Some((host, exp)) if *exp > Instant::now() => Some(host.clone()),
            Some(_) => {
                map.remove(&v4);
                None
            }
            None => None,
        }
    }
}

/// Answers queries arriving on the tunnel's resolver address.
///
/// Queries are answered concurrently. A Windows resolver retry no longer
/// waits behind the previous lookup, so identical questions can be
/// coalesced instead of arriving as a serial chain of resolver requests.
pub async fn serve_udp<R, W>(mut reader: R, writer: Arc<AsyncMutex<W>>, relay: Arc<DnsRelay>)
where
    R: tokio::io::AsyncRead + Unpin + Send,
    W: tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut pending = tokio::task::JoinSet::new();
    let mut buf = vec![0u8; DNS_MAX_RESPONSE];
    while let Ok(n) = reader.read(&mut buf).await {
        if n == 0 {
            break;
        }
        let query = buf[..n].to_vec();

        while pending.len() >= DNS_MAX_UDP_PENDING {
            let _ = pending.join_next().await;
        }
        let writer = writer.clone();
        let relay = relay.clone();
        pending.spawn(async move {
            let Ok(resp) = relay.handle(&query).await else {
                return;
            };
            // A response that does not fit in one datagram is answered with
            // the truncation bit set, so the client retries over TCP.
            let resp = if resp.len() > DNS_MAX_UDP_RESPONSE {
                truncated_response(&query, &resp)
            } else {
                resp
            };
            let mut stream = writer.lock().await;
            let _ = stream.write_all(&resp).await;
        });
        while pending.try_join_next().is_some() {}
    }

    // Dropping the set aborts answers that are still waiting, so a closed
    // tunnel cannot leave resolver work running in the background.
    pending.abort_all();
    while pending.join_next().await.is_some() {}
}

/// Handles the length-prefixed DNS-over-TCP form, which Windows uses when a
/// response does not fit in a UDP datagram.
pub async fn serve_tcp(mut tcp: ipstack::IpStackTcpStream, relay: Arc<DnsRelay>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // Per-read idle budget: a client that opens DNS-over-TCP and stalls
    // must not hold this task (and its connection slot) indefinitely.
    const READ_TIMEOUT: Duration = Duration::from_secs(10);
    loop {
        let mut len = [0u8; 2];
        match tokio::time::timeout(READ_TIMEOUT, tcp.read_exact(&mut len)).await {
            Ok(Ok(_)) => {}
            _ => return,
        }
        let n = u16::from_be_bytes(len) as usize;
        if n == 0 || n > DNS_MAX_RESPONSE {
            return;
        }
        let mut query = vec![0u8; n];
        match tokio::time::timeout(READ_TIMEOUT, tcp.read_exact(&mut query)).await {
            Ok(Ok(_)) => {}
            _ => return,
        }
        let resp = match relay.handle(&query).await {
            Ok(r) => r,
            Err(_) => return,
        };
        if resp.len() > 0xffff {
            return;
        }
        let mut out = Vec::with_capacity(2 + resp.len());
        out.extend_from_slice(&(resp.len() as u16).to_be_bytes());
        out.extend_from_slice(&resp);
        match tokio::time::timeout(READ_TIMEOUT, tcp.write_all(&out)).await {
            Ok(Ok(())) => {}
            _ => return,
        }
    }
}

fn doh_tls_config() -> Result<Arc<rustls::ClientConfig>, String> {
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
    .map_err(|e| format!("TLS 1.2/1.3: {e}"))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    cfg.alpn_protocols = vec![b"h2".to_vec()];
    let arc = Arc::new(cfg);
    let _ = CFG.set(arc.clone());
    Ok(arc)
}

/// TLS over the tunnel, with the HTTP/2 ALPN the DoH endpoints require.
async fn tls_connect(
    stream: AnyStream,
    host: &str,
) -> Result<tokio_rustls::client::TlsStream<AnyStream>, String> {
    let connector = tokio_rustls::client::TlsConnector::from(doh_tls_config()?);
    let name = rustls::pki_types::ServerName::try_from(host.to_string())
        .map_err(|e| format!("invalid server name {host}: {e}"))?;
    let tls = connector
        .connect(name, stream)
        .await
        .map_err(|e| format!("TLS handshake with {host}: {e}"))?;
    match tls.get_ref().1.alpn_protocol() {
        Some(p) if p == b"h2" => {}
        _ => return Err(format!("{host} did not negotiate HTTP/2")),
    }
    Ok(tls)
}

/* ---------------- DNS wire format ---------------- */

/// The question section of a query: the name, the type and the class.
fn question_section(query: &[u8]) -> Option<Vec<u8>> {
    if query.len() < 12 {
        return None;
    }
    let mut i = 12;
    loop {
        if i >= query.len() {
            return None;
        }
        let len = query[i] as usize;
        i += 1;
        if len == 0 {
            break;
        }
        if len & 0xc0 != 0 {
            // Compression pointers are not legal in a question.
            return None;
        }
        i += len;
    }
    if i + 4 > query.len() {
        return None;
    }
    Some(query[12..i + 4].to_vec())
}

/// A transaction-independent cache/coalescing key. The complete DNS message
/// after the transaction ID is used, so flags, EDNS options and additional
/// sections cannot make two semantically different questions share an
/// answer.
fn semantic_key(query: &[u8]) -> Option<Vec<u8>> {
    if query.len() < 12 {
        return None;
    }
    let flags = u16::from_be_bytes([query[2], query[3]]);
    // Only standard recursive queries are cacheable. A response bit or a
    // non-zero opcode describes a different transaction.
    if flags & 0x8000 != 0 || flags & 0x7800 != 0 {
        return None;
    }
    let qdcount = u16::from_be_bytes([query[4], query[5]]);
    if qdcount != 1 {
        return None;
    }
    question_section(query)?;
    Some(query[2..].to_vec())
}

/// Whether a DNS response may be reused. Resolver failures are returned to
/// the client but are not cached as successful answers.
fn is_cacheable_dns_response(response: &[u8]) -> bool {
    if response.len() < 12 {
        return false;
    }
    let flags = u16::from_be_bytes([response[2], response[3]]);
    flags & 0x8000 != 0 && flags & 0x000f == 0
}

/// Validate that a resolver answer belongs to this exact question.
fn validate_dns_response(query: &[u8], response: &[u8]) -> Result<(), &'static str> {
    if response.len() < 12 {
        return Err("short DNS response");
    }
    let flags = u16::from_be_bytes([response[2], response[3]]);
    if flags & 0x8000 == 0 {
        return Err("DNS response has the query bit set");
    }
    let qdcount = u16::from_be_bytes([response[4], response[5]]);
    if qdcount != 1 {
        return Err("DNS response does not contain one question");
    }
    let query_question = question_section(query).ok_or("malformed DNS question")?;
    let response_question = question_section(response).ok_or("malformed DNS response question")?;
    if query_question != response_question {
        return Err("DNS response question does not match the query");
    }
    Ok(())
}

/// A short label for the log: the name and the record type.
fn question_label(query: &[u8]) -> String {
    let Some(q) = question_section(query) else {
        return "?".to_string();
    };
    if q.len() < 5 {
        return "?".to_string();
    }
    let qtype = u16::from_be_bytes([q[q.len() - 4], q[q.len() - 3]]);
    let mut name = String::new();
    let mut i = 0;
    while i < q.len() - 4 {
        let l = q[i] as usize;
        if l == 0 {
            break;
        }
        if i + 1 + l > q.len() - 4 {
            break;
        }
        if !name.is_empty() {
            name.push('.');
        }
        let label = String::from_utf8_lossy(&q[i + 1..i + 1 + l]);
        for character in label.chars() {
            if character.is_control() {
                name.push_str(&format!("\\x{:02x}", character as u32));
            } else {
                name.push(character);
            }
        }
        i += 1 + l;
    }
    if name.is_empty() {
        name.push('.');
    }
    format!("{name} {}", qtype_name(qtype))
}

fn qtype_name(t: u16) -> &'static str {
    match t {
        1 => "A",
        2 => "NS",
        5 => "CNAME",
        6 => "SOA",
        12 => "PTR",
        15 => "MX",
        16 => "TXT",
        28 => "AAAA",
        33 => "SRV",
        65 => "HTTPS",
        _ => "TYPE",
    }
}

/// The smallest TTL among the answer records, in seconds.
fn min_ttl(resp: &[u8]) -> Option<u32> {
    if resp.len() < 12 {
        return None;
    }
    let qd = u16::from_be_bytes([resp[4], resp[5]]) as usize;
    let an = u16::from_be_bytes([resp[6], resp[7]]) as usize;
    let mut i = 12;
    for _ in 0..qd {
        i = skip_name(resp, i)?;
        i += 4;
    }
    let mut min: Option<u32> = None;
    for _ in 0..an {
        i = skip_name(resp, i)?;
        if i + 10 > resp.len() {
            return min;
        }
        let ttl = u32::from_be_bytes([resp[i + 4], resp[i + 5], resp[i + 6], resp[i + 7]]);
        let rdlen = u16::from_be_bytes([resp[i + 8], resp[i + 9]]) as usize;
        i += 10 + rdlen;
        if i > resp.len() {
            return min;
        }
        min = Some(min.map_or(ttl, |m: u32| m.min(ttl)));
    }
    min
}

/// Extracts the lowercased question hostname from a DNS query/response packet.
fn question_hostname(msg: &[u8]) -> Option<String> {
    if msg.len() < 13 || u16::from_be_bytes([msg[4], msg[5]]) == 0 {
        return None;
    }
    let mut i = 12;
    let mut labels = Vec::new();
    while i < msg.len() {
        let len = msg[i] as usize;
        if len == 0 {
            if labels.is_empty() {
                return None;
            }
            return Some(labels.join("."));
        }
        if len & 0xc0 != 0 || i + 1 + len > msg.len() {
            return None;
        }
        let label = std::str::from_utf8(&msg[i + 1..i + 1 + len]).ok()?;
        labels.push(label.to_ascii_lowercase());
        i += 1 + len;
    }
    None
}

/// Extracts all IPv4 `A` record addresses from the answer section.
fn extract_ipv4_answers(resp: &[u8]) -> Vec<std::net::Ipv4Addr> {
    if resp.len() < 12 {
        return Vec::new();
    }
    let qd = u16::from_be_bytes([resp[4], resp[5]]) as usize;
    let an = u16::from_be_bytes([resp[6], resp[7]]) as usize;
    let mut i = 12;
    for _ in 0..qd {
        let Some(next) = skip_name(resp, i) else {
            return Vec::new();
        };
        i = next + 4;
    }
    let mut out = Vec::new();
    for _ in 0..an {
        let Some(next) = skip_name(resp, i) else {
            break;
        };
        i = next;
        if i + 10 > resp.len() {
            break;
        }
        let rtype = u16::from_be_bytes([resp[i], resp[i + 1]]);
        let rclass = u16::from_be_bytes([resp[i + 2], resp[i + 3]]);
        let rdlen = u16::from_be_bytes([resp[i + 8], resp[i + 9]]) as usize;
        i += 10;
        if i + rdlen > resp.len() {
            break;
        }
        if rtype == 1 && rclass == 1 && rdlen == 4 {
            out.push(std::net::Ipv4Addr::new(
                resp[i],
                resp[i + 1],
                resp[i + 2],
                resp[i + 3],
            ));
        }
        i += rdlen;
    }
    out
}

/// The offset just past a (possibly compressed) name.
fn skip_name(buf: &[u8], mut i: usize) -> Option<usize> {
    loop {
        if i >= buf.len() {
            return None;
        }
        let len = buf[i] as usize;
        if len == 0 {
            return Some(i + 1);
        }
        if len & 0xc0 == 0xc0 {
            return Some(i + 2);
        }
        i += 1 + len;
    }
}

/// A response that says "ask again over TCP".
fn truncated_response(query: &[u8], resp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + 32);
    out.extend_from_slice(&resp[0..2]);
    let flags = u16::from_be_bytes([resp[2], resp[3]]) | 0x0200;
    out.extend_from_slice(&flags.to_be_bytes());
    out.extend_from_slice(&resp[4..6]); // QDCOUNT
    out.extend_from_slice(&[0, 0]); // ANCOUNT
    out.extend_from_slice(&[0, 0]); // NSCOUNT
    out.extend_from_slice(&[0, 0]); // ARCOUNT
    if let Some(q) = question_section(query) {
        out.extend_from_slice(&q);
    }
    out
}

/// Builds a query for one name, used by the warm-up.
fn build_query(name: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(32 + name.len());
    out.extend_from_slice(&0x5a5au16.to_be_bytes()); // ID
    out.extend_from_slice(&0x0100u16.to_be_bytes()); // recursion desired
    out.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
    out.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT
    for label in name.split('.') {
        if label.is_empty() {
            continue;
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    out.extend_from_slice(&1u16.to_be_bytes()); // TYPE A
    out.extend_from_slice(&1u16.to_be_bytes()); // CLASS IN
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_question_section() {
        let q = build_query("example.com");
        let sec = question_section(&q).expect("question section");
        // The question section is kept in wire format: the length-prefixed
        // labels, the root label, then the type and the class.
        assert_eq!(sec[0], 7);
        assert_eq!(&sec[1..8], b"example");
        assert_eq!(sec[8], 3);
        assert_eq!(&sec[9..12], b"com");
        assert_eq!(sec[12], 0);
        assert_eq!(u16::from_be_bytes([sec[13], sec[14]]), 1); // TYPE A
        assert_eq!(u16::from_be_bytes([sec[15], sec[16]]), 1); // CLASS IN
        assert_eq!(question_label(&q), "example.com A");
    }

    #[test]
    fn reads_the_minimum_ttl() {
        // Header with no question and one answer: a name pointer, type A,
        // ttl 42.
        let mut resp = Vec::new();
        resp.extend_from_slice(&0x1234u16.to_be_bytes());
        resp.extend_from_slice(&0x8180u16.to_be_bytes());
        resp.extend_from_slice(&0u16.to_be_bytes()); // QDCOUNT
        resp.extend_from_slice(&1u16.to_be_bytes()); // ANCOUNT
        resp.extend_from_slice(&0u16.to_be_bytes());
        resp.extend_from_slice(&0u16.to_be_bytes());
        resp.extend_from_slice(&[0xc0, 0x0c]); // pointer to the question
        resp.extend_from_slice(&1u16.to_be_bytes()); // TYPE A
        resp.extend_from_slice(&1u16.to_be_bytes()); // CLASS IN
        resp.extend_from_slice(&42u32.to_be_bytes()); // TTL
        resp.extend_from_slice(&4u16.to_be_bytes()); // RDLENGTH
        resp.extend_from_slice(&[1, 2, 3, 4]);
        assert_eq!(min_ttl(&resp), Some(42));
    }

    #[tokio::test]
    async fn one_dns_answer_releases_every_waiter() {
        let shared = SharedExchange::new(1);
        let mut waiters = Vec::new();
        for _ in 0..3 {
            let waiter = shared.clone();
            waiters.push(tokio::spawn(async move { waiter.wait().await }));
        }
        tokio::task::yield_now().await;
        shared
            .tx
            .send(Some(Ok((vec![1, 2, 3], "test".to_string()))))
            .unwrap();
        for waiter in waiters {
            let (answer, source) = waiter.await.unwrap().unwrap();
            assert_eq!(answer, vec![1, 2, 3]);
            assert_eq!(source, "test");
        }
    }

    #[tokio::test]
    async fn cancelled_dns_leader_releases_waiters() {
        let session = Arc::new(Mutex::new(None::<Arc<crate::masque::MasqueSession>>));
        let bypass = Arc::new(crate::bypass::SharedBypass::new(&[]));
        let relay = DnsRelay::new(Arc::new(Dialer::new(session, bypass, false)), "");
        let key = question_section(&build_query("example.com")).unwrap();
        let shared = SharedExchange::new(1);
        relay.in_flight.lock().insert(key.clone(), shared.clone());
        let waiter = shared.clone();
        let waiting = tokio::spawn(async move { waiter.wait().await });

        let guard = ExchangeGuard::new(&relay, key.clone(), shared);
        drop(guard);
        assert!(waiting.await.unwrap().is_err());
        assert!(relay.in_flight.lock().get(&key).is_none());
    }

    fn relay_without_session() -> DnsRelay {
        let session = Arc::new(Mutex::new(None::<Arc<crate::masque::MasqueSession>>));
        let bypass = Arc::new(crate::bypass::SharedBypass::new(&[]));
        DnsRelay::new(Arc::new(Dialer::new(session, bypass, false)), "")
    }

    #[tokio::test]
    async fn warm_before_connect_returns_at_the_cap_and_keeps_warming() {
        let relay = Arc::new(relay_without_session());
        let started = Instant::now();
        let finished = relay.warm_before_connect(Duration::from_millis(50)).await;
        assert!(
            !finished,
            "warm-up cannot complete without an upstream session"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "warm_before_connect ignored its cap: {:?}",
            started.elapsed()
        );
        // The relay carries both resolver endpoints (primary and fallback).
        assert_eq!(relay.endpoints.len(), 2);
    }

    #[tokio::test]
    async fn lease_waiting_on_another_setup_is_contended_not_failed() {
        let relay = relay_without_session();
        // Another lookup is holding the endpoint lock to establish the
        // connection. A waiter whose budget expires in the queue has not
        // tried the endpoint at all: classifying it as a failure benching
        // the endpoint for 60s is what turned a brief upstream stall into
        // a minute-long DNS outage under Windows' retry storm.
        let _setup_in_progress = relay.endpoints[0].conn.lock().await;
        let err = match relay.lease(0, Duration::from_millis(50)).await {
            Ok(_) => panic!("lease should fail"),
            Err(e) => e,
        };
        assert!(
            matches!(err, PostError::Contended(_)),
            "expected contended, got {err:?}"
        );
        assert!(err.message().contains("still in progress"));
    }

    #[tokio::test]
    async fn lease_without_a_session_is_contended_not_failed() {
        let relay = relay_without_session();
        // No upstream session means an engine replacement is in flight;
        // the endpoint itself was never tried, so this must not bench it.
        let err = match relay.lease(0, DNS_UPSTREAM_TIMEOUT).await {
            Ok(_) => panic!("lease should fail"),
            Err(e) => e,
        };
        assert!(
            matches!(err, PostError::Contended(_)),
            "expected contended, got {err:?}"
        );
    }

    #[tokio::test]
    async fn contended_attempts_do_not_bench_endpoints() {
        let relay = relay_without_session();
        let query = build_query("example.com");
        // Endpoint 0's setup is owned by another lookup (lock held);
        // endpoint 1 has no upstream session behind the dialer. Both
        // attempts are contended, so neither endpoint may be benched.
        let _setup_in_progress = relay.endpoints[0].conn.lock().await;
        let err = match relay.exchange_uncached(&query).await {
            Ok(_) => panic!("exchange should fail"),
            Err(e) => e,
        };
        assert!(
            !relay.endpoints[0].is_benched(),
            "a contended attempt must not bench the endpoint"
        );
        assert!(
            !relay.endpoints[1].is_benched(),
            "a contended attempt must not bench the endpoint"
        );
        // The reported error is the last attempt's.
        assert!(
            err.contains("dns.google") && err.contains("still in progress"),
            "unexpected error: {err}"
        );
    }
}
