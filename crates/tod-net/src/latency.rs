//! Edge latency cache + concurrent TCP probes. Matches Go `latency.go`.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::RwLock;

use tod_core::Location;

pub const DEFAULT_TTL: Duration = Duration::from_secs(300);
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// Happy Eyeballs stagger between the top probe addresses, matching the
/// MASQUE dial path.
const PROBE_STAGGER: Duration = Duration::from_millis(250);
const PROBE_RACE_ADDRESSES: usize = 3;
const PROBE_SAMPLES: usize = 2;

#[derive(Debug, Clone, Copy)]
struct ProbeMeasurement {
    /// Time spent resolving the hostname, reported separately and never
    /// added to `latency_ms` (a resolver stall is not edge RTT).
    dns_ms: i64,
    /// Best TCP connect time across the raced addresses / samples.
    tcp_ms: i64,
}

#[derive(Clone)]
struct Entry {
    ms: i64,
    at: Instant,
}

pub struct LatencyCache {
    values: RwLock<HashMap<String, Entry>>,
    /// Hosts with a probe already in flight. Without this, every Locations
    /// request started another copy of the whole probe batch.
    probing: parking_lot::Mutex<HashSet<String>>,
    ttl: Duration,
}

impl Default for LatencyCache {
    fn default() -> Self {
        Self::new(DEFAULT_TTL)
    }
}

impl LatencyCache {
    pub fn new(ttl: Duration) -> Self {
        Self {
            values: RwLock::new(HashMap::new()),
            probing: parking_lot::Mutex::new(HashSet::new()),
            ttl,
        }
    }

    pub fn get(&self, host: &str) -> Option<i64> {
        let expired = {
            let v = self.values.read();
            let e = v.get(host)?;
            if e.at.elapsed() > self.ttl {
                true
            } else {
                return Some(e.ms);
            }
        };
        if expired {
            // Evict on access: `prune()` has no periodic caller, so without
            // this, expired entries for hosts never probed again accumulate
            // for the process lifetime.
            let mut v = self.values.write();
            if v.get(host).is_some_and(|e| e.at.elapsed() > self.ttl) {
                v.remove(host);
            }
        }
        None
    }

    pub fn set(&self, host: &str, ms: i64) {
        if host.is_empty() {
            return;
        }
        self.values.write().insert(
            host.to_string(),
            Entry {
                ms,
                at: Instant::now(),
            },
        );
    }

    pub fn prune(&self) {
        let now = Instant::now();
        let ttl = self.ttl;
        let mut expired = 0usize;
        self.values.write().retain(|_, e| {
            let keep = now.duration_since(e.at) <= ttl;
            if !keep {
                expired += 1;
            }
            keep
        });
        if expired > 0 {
            tod_core::log::debug_at(
                tod_core::log::Layer::Physical,
                format!("pruned {expired} expired latency measurement(s)"),
            );
        }
    }

    /// Claims a host for one probe. The caller must release it with
    /// `finish_probe`, including after a failed measurement.
    pub fn begin_probe(&self, host: &str) -> bool {
        self.probing.lock().insert(host.to_string())
    }

    pub fn finish_probe(&self, host: &str) {
        self.probing.lock().remove(host);
    }

    pub fn is_probing(&self, host: &str) -> bool {
        self.probing.lock().contains(host)
    }
}

pub async fn measure_edge_latency(host_port: &str) -> Option<i64> {
    let (host, port) = match parse_probe_target(host_port) {
        Ok(target) => target,
        Err(_) => {
            // Do not echo the malformed value: it may have come from an
            // untrusted configuration source and could contain credentials.
            tod_core::log::warn_at(
                tod_core::log::Layer::Physical,
                "latency probe target is malformed".to_string(),
            );
            return None;
        }
    };
    let label = format_probe_target(&host, port);
    let started = Instant::now();
    let deadline = started + PROBE_TIMEOUT;
    // The deadline covers DNS resolution and every address attempt, so a
    // resolver that never answers cannot hold this probe open indefinitely.
    let res = tokio::time::timeout(PROBE_TIMEOUT, probe_target(&host, port, deadline)).await;
    match res {
        Ok(Ok(measurement)) => {
            let elapsed = elapsed_ms(started);
            tod_core::log::debug_at(
                tod_core::log::Layer::Physical,
                format!(
                    "latency probe target={label} dns_ms={} tcp_ms={} elapsed_ms={elapsed}",
                    measurement.dns_ms, measurement.tcp_ms
                ),
            );
            Some(measurement.tcp_ms)
        }
        Ok(Err(e)) => {
            tod_core::log::warn_at(
                tod_core::log::Layer::Physical,
                format!("latency probe target={label} failed: {e}"),
            );
            None
        }
        Err(_) => {
            tod_core::log::warn_at(
                tod_core::log::Layer::Physical,
                format!(
                    "latency probe target={label} timed out after {} ms",
                    PROBE_TIMEOUT.as_millis()
                ),
            );
            None
        }
    }
}

fn elapsed_ms(started: Instant) -> i64 {
    started.elapsed().as_millis().min(i64::MAX as u128) as i64
}

/// Orders probe addresses exactly like the MASQUE dial: IPv4 first, globally
/// routable addresses before fake-IP/unroutable answers.
fn order_probe_addresses(addrs: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    crate::addressing::global_first(crate::addressing::ipv4_first(addrs))
}

/// Resolves the hostname (timed separately) and measures the TCP connect RTT
/// to the edge. DNS time is excluded from the returned `tcp_ms`, and at most
/// three addresses are raced with a 250 ms stagger. A response address is
/// sampled twice and the minimum kept so one jittery handshake does not pin
/// a slow value in the cache for the whole TTL.
async fn probe_target(
    host: &str,
    port: u16,
    deadline: Instant,
) -> Result<ProbeMeasurement, String> {
    let dns_started = Instant::now();
    let lookup = tokio::net::lookup_host((host.to_string(), port))
        .await
        .map_err(|e| format!("DNS resolution failed: {e}"))?;
    let dns_ms = elapsed_ms(dns_started);
    let addresses = order_probe_addresses(lookup);
    if addresses.is_empty() {
        return Err("DNS resolution returned no addresses".to_string());
    }

    let (winner, mut best) = connect_race(&addresses, deadline).await?;
    for _ in 1..PROBE_SAMPLES {
        match connect_once(winner, deadline).await {
            Ok(sample) if sample < best => best = sample,
            Ok(_) => {}
            // The first sample is still valid if a follow-up cannot complete
            // before the shared deadline.
            Err(_) => break,
        }
    }
    // Never report 0 ms: a sub-millisecond loopback connect would otherwise
    // be treated as "unmeasured" by `fastest_location`.
    let tcp_ms = best.as_millis().clamp(1, i64::MAX as u128) as i64;
    Ok(ProbeMeasurement { dns_ms, tcp_ms })
}

async fn connect_once(address: SocketAddr, deadline: Instant) -> Result<Duration, String> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err("probe deadline elapsed".to_string());
    }
    let started = Instant::now();
    match tokio::time::timeout(remaining, tokio::net::TcpStream::connect(address)).await {
        Ok(Ok(stream)) => {
            drop(stream);
            Ok(started.elapsed())
        }
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("connect timed out".to_string()),
    }
}

/// Races up to three addresses (250 ms stagger) and falls back to the
/// remaining addresses sequentially. Returns the winning address and the
/// connect duration measured from when that attempt actually started.
async fn connect_race(
    addresses: &[SocketAddr],
    deadline: Instant,
) -> Result<(SocketAddr, Duration), String> {
    let race_count = addresses.len().min(PROBE_RACE_ADDRESSES);
    let mut last_err: Option<String> = None;
    if race_count > 0 {
        let mut set = tokio::task::JoinSet::new();
        for (idx, addr) in addresses[..race_count].iter().copied().enumerate() {
            set.spawn(async move {
                if idx > 0 {
                    let delay = PROBE_STAGGER.saturating_mul(idx as u32);
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if delay >= remaining {
                        return (addr, Err("probe deadline elapsed".to_string()));
                    }
                    tokio::time::sleep(delay).await;
                }
                let result = connect_once(addr, deadline).await;
                (addr, result)
            });
        }
        let mut winner = None;
        while let Some(joined) = set.join_next().await {
            match joined {
                Ok((addr, Ok(duration))) => {
                    winner = Some((addr, duration));
                    break;
                }
                Ok((_, Err(e))) => last_err = Some(e),
                Err(e) => last_err = Some(format!("probe task failed: {e}")),
            }
        }
        set.abort_all();
        while set.join_next().await.is_some() {}
        if let Some(winner) = winner {
            return Ok(winner);
        }
    }
    for addr in &addresses[race_count..] {
        if Instant::now() >= deadline {
            break;
        }
        match connect_once(*addr, deadline).await {
            Ok(duration) => return Ok((*addr, duration)),
            Err(e) => last_err = Some(e),
        }
    }
    Err(format!(
        "TCP connection failed: {}",
        last_err.unwrap_or_else(|| "no address was tried".to_string())
    ))
}

/// Parses `host`, `host:port`, `[ipv6]`, or `[ipv6]:port`.
fn parse_probe_target(target: &str) -> Result<(String, u16), String> {
    let target = target.trim();
    if target.is_empty() {
        return Err("empty probe target".to_string());
    }

    if let Some(rest) = target.strip_prefix('[') {
        let end = rest
            .find(']')
            .ok_or_else(|| "unterminated IPv6 literal".to_string())?;
        let host = &rest[..end];
        if host.is_empty() {
            return Err("empty IPv6 literal".to_string());
        }
        let tail = &rest[end + 1..];
        let port = if tail.is_empty() {
            443
        } else {
            tail.strip_prefix(':')
                .ok_or_else(|| "unexpected characters after IPv6 literal".to_string())?
                .parse::<u16>()
                .map_err(|_| "invalid port".to_string())?
        };
        if port == 0 {
            return Err("port zero".to_string());
        }
        return Ok((host.to_string(), port));
    }

    let colon_count = target.bytes().filter(|b| *b == b':').count();
    if colon_count == 1 {
        let (host, port) = target
            .rsplit_once(':')
            .ok_or_else(|| "invalid host and port".to_string())?;
        if host.is_empty() {
            return Err("empty hostname".to_string());
        }
        let port = port
            .parse::<u16>()
            .map_err(|_| "invalid port".to_string())?;
        if port == 0 {
            return Err("port zero".to_string());
        }
        return Ok((host.to_string(), port));
    }

    // A bare IPv6 literal contains several colons and uses the default port.
    Ok((target.to_string(), 443))
}

fn format_probe_target(host: &str, port: u16) -> String {
    // Userinfo is not meaningful for an edge address and must not reach a
    // log line.
    let host = host.rsplit('@').next().unwrap_or(host);
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Probe missing/stale edges with at most 6 in flight. Returns new measurements.
pub async fn measure_latencies(
    hosts: &[String],
    cache: &Arc<LatencyCache>,
) -> HashMap<String, i64> {
    let todo: Vec<String> = hosts
        .iter()
        .filter(|h| !h.is_empty() && cache.get(h).is_none())
        .filter(|h| cache.begin_probe(h))
        .cloned()
        .collect();
    let mut out = HashMap::new();
    if todo.is_empty() {
        return out;
    }
    let requested = todo.len();
    let sem = Arc::new(tokio::sync::Semaphore::new(6));
    let mut handles = Vec::new();
    for host in todo {
        let cache2 = cache.clone();
        let sem2 = sem.clone();
        handles.push(tokio::spawn(async move {
            let _perm = sem2.acquire().await.ok();
            let measured = measure_edge_latency(&host).await;
            cache2.finish_probe(&host);
            if let Some(ms) = measured {
                cache2.set(&host, ms);
                (host, ms)
            } else {
                (host, -1)
            }
        }));
    }
    for h in handles {
        if let Ok((host, ms)) = h.await {
            if ms >= 0 {
                out.insert(host, ms);
            }
        }
    }
    tod_core::log::debug_at(
        tod_core::log::Layer::Physical,
        format!(
            "latency probe batch requested={requested} succeeded={} failed={}",
            out.len(),
            requested.saturating_sub(out.len())
        ),
    );
    out
}

pub fn apply_latency(locs: &mut [Location], cache: &LatencyCache) {
    for l in locs.iter_mut() {
        l.latency_ms = cache.get(&l.host);
    }
}

pub fn fastest_location(candidates: &[Location]) -> Option<Location> {
    if candidates.is_empty() {
        return None;
    }
    let mut best: Option<&Location> = None;
    let mut best_ms = i64::MAX;
    for c in candidates {
        if let Some(ms) = c.latency_ms {
            if ms >= 0 && ms < best_ms {
                best_ms = ms;
                best = Some(c);
            }
        }
    }
    if let Some(best) = best {
        tod_core::log::debug_at(
            tod_core::log::Layer::Physical,
            format!(
                "selected edge={} latency_ms={best_ms} from {} candidate(s)",
                best.host,
                candidates.len()
            ),
        );
        return Some(best.clone());
    }
    let fallback = candidates.first().cloned();
    if let Some(first) = &fallback {
        tod_core::log::debug_at(
            tod_core::log::Layer::Physical,
            format!(
                "no measured edge was usable; falling back to the first candidate={}",
                first.host
            ),
        );
    }
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hostname_and_port_targets() {
        assert_eq!(
            parse_probe_target("edge.example.test").unwrap(),
            ("edge.example.test".to_string(), 443)
        );
        assert_eq!(
            parse_probe_target("edge.example.test:2499").unwrap(),
            ("edge.example.test".to_string(), 2499)
        );
        assert_eq!(
            parse_probe_target("[2606:4700::1111]:2499").unwrap(),
            ("2606:4700::1111".to_string(), 2499)
        );
        assert!(parse_probe_target("edge.example.test:0").is_err());
        assert!(parse_probe_target("edge.example.test:not-a-port").is_err());
    }

    #[test]
    fn chooses_the_fastest_measured_candidate() {
        let candidates = vec![
            Location {
                country_name: "Test".to_string(),
                country_code: "TS".to_string(),
                city_name: "One".to_string(),
                city_code: "one".to_string(),
                host: "slow.example.test".to_string(),
                latency_ms: Some(80),
            },
            Location {
                country_name: "Test".to_string(),
                country_code: "TS".to_string(),
                city_name: "Two".to_string(),
                city_code: "two".to_string(),
                host: "fast.example.test".to_string(),
                latency_ms: Some(20),
            },
        ];
        let selected = fastest_location(&candidates).expect("a location");
        assert_eq!(selected.host, "fast.example.test");
    }

    #[test]
    fn zero_latency_is_a_valid_measurement() {
        let candidates = vec![
            Location {
                country_name: "Test".to_string(),
                country_code: "TS".to_string(),
                city_name: "One".to_string(),
                city_code: "one".to_string(),
                host: "fast.example.test".to_string(),
                latency_ms: Some(0),
            },
            Location {
                country_name: "Test".to_string(),
                country_code: "TS".to_string(),
                city_name: "Two".to_string(),
                city_code: "two".to_string(),
                host: "slow.example.test".to_string(),
                latency_ms: Some(20),
            },
        ];
        let selected = fastest_location(&candidates).expect("a location");
        assert_eq!(selected.host, "fast.example.test");
    }

    #[test]
    fn probe_addresses_are_global_ipv4_first() {
        let ordered = order_probe_addresses([
            "[2001:db8::1]:443".parse().unwrap(), // documentation (not global)
            "198.18.0.1:443".parse().unwrap(),    // fake-IP range
            "[2606:4700::1111]:443".parse().unwrap(), // global IPv6
            "203.0.113.10:2499".parse().unwrap(), // documentation (not global)
            "8.8.8.8:443".parse().unwrap(),       // global IPv4
        ]);
        assert_eq!(ordered[0], "8.8.8.8:443".parse().unwrap());
        assert_eq!(ordered[1], "[2606:4700::1111]:443".parse().unwrap());
        assert_eq!(ordered.len(), 5);
    }

    #[tokio::test]
    async fn probe_measures_tcp_for_a_local_listener() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let host_port = format!("127.0.0.1:{}", addr.port());
        let measured = measure_edge_latency(&host_port)
            .await
            .expect("probe result");
        assert!(measured >= 1, "measured={measured}");
    }

    #[tokio::test]
    async fn race_connects_to_a_live_address() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let live = listener.local_addr().unwrap();
        // A local port with no listener refuses fast; the live listener is
        // then reached on its staggered slot.
        let unused = {
            let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            probe.local_addr().unwrap()
        };
        let deadline = Instant::now() + Duration::from_secs(2);
        let (winner, duration) = connect_race(&[unused, live], deadline)
            .await
            .expect("live address wins");
        assert_eq!(winner, live);
        assert!(duration < Duration::from_secs(2));
    }
}
