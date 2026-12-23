//! Android TUN via `VpnService`: the Java service establishes a TUN fd
//! (routing 0.0.0.0/0 + ::/0 into it, DNS 198.18.0.2) and hands the fd to
//! Rust over JNI. This module pumps raw IP packets between that fd and the
//! same userspace ipstack the Windows TUN uses, so DNS relay, per-app
//! bypass (protected sockets, no route pinning), and the IPv6 sinkhole
//! refusal behave identically. There is no netsh/route configuration on
//! Android — the Builder owns routes, and the fd dies with the service.

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::unix::io::{AsRawFd as _, FromRawFd as _, RawFd};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use parking_lot::Mutex;
use tokio::io::{AsyncRead, AsyncWrite};

use super::{dns, icmp, TunHandle};
use crate::engine::Dialer;
use crate::stats::Stats;

type EstablishHook = Arc<dyn Fn() -> Option<RawFd> + Send + Sync>;

static TUN_FILE: Mutex<Option<File>> = Mutex::new(None);
static ESTABLISH_HOOK: Mutex<Option<EstablishHook>> = Mutex::new(None);
/// Woken when a TUN fd is parked or the establish hook registers, so
/// `acquire_tun_file` waits on a Notify instead of 250ms polling.
static TUN_FILE_READY: std::sync::LazyLock<tokio::sync::Notify> =
    std::sync::LazyLock::new(tokio::sync::Notify::new);

/// Called from JNI (`TodnetVpnService`): park an established TUN fd for
/// the next `start_tun`. Ownership transfers to Rust; replacing a parked
/// fd closes the previous one (dropping the old `File`).
pub fn provide_tun_fd(fd: i32) {
    if fd < 0 {
        return;
    }
    // SAFETY: fd from VpnService establish().detachFd(), ownership ours.
    let file = unsafe { File::from_raw_fd(fd) };
    *TUN_FILE.lock() = Some(file);
    TUN_FILE_READY.notify_one();
}

/// Drop any parked fd (revoked tunnel / runtime stop). Closing it ends
/// the Java service's TUN interface as well.
pub fn clear_tun_fd() {
    let _ = TUN_FILE.lock().take();
}

/// Registry for the re-establish callback: when no fd is parked, Rust asks
/// the Java service to establish a fresh one (each connect after a
/// disconnect closed the previous fd).
pub fn set_establish_hook(hook: Option<EstablishHook>) {
    let notify = hook.is_some();
    *ESTABLISH_HOOK.lock() = hook;
    if notify {
        TUN_FILE_READY.notify_one();
    }
}

fn parked_file() -> Option<File> {
    TUN_FILE.lock().take()
}

/// Acquire the TUN fd: a parked one if the service already established
/// it, else via the Java establish hook. The service registers its hooks
/// shortly after launch, and a TUN connect can race that — wait briefly
/// for registration instead of failing the first connect.
pub(crate) async fn acquire_tun_file() -> Option<File> {
    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    loop {
        if let Some(file) = parked_file() {
            return Some(file);
        }
        let hook = ESTABLISH_HOOK.lock().clone();
        if let Some(hook) = hook {
            // The hook runs Java Builder.establish() over JNI: keep it
            // off the async workers.
            if let Ok(Some(fd)) = tokio::task::spawn_blocking(move || hook()).await {
                if fd >= 0 {
                    // SAFETY: fd ownership transferred via detachFd().
                    return Some(unsafe { File::from_raw_fd(fd) });
                }
            }
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return None;
        }
        // Sleep until provide_tun_fd/set_establish_hook wakes us (or the
        // deadline), instead of polling every 250ms.
        let _ = tokio::time::timeout(remaining, TUN_FILE_READY.notified()).await;
    }
}

/// Wrapper to register a non-owning TUN fd with Tokio's epoll via `AsyncFd`.
struct WriteFd(RawFd);

impl std::os::unix::io::AsRawFd for WriteFd {
    fn as_raw_fd(&self) -> RawFd {
        self.0
    }
}

/// Owning wrapper for the read end of the TUN fd (a dup'd File), registered
/// with AsyncFd for readable readiness.
struct ReadFd(File);

impl std::os::unix::io::AsRawFd for ReadFd {
    fn as_raw_fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

struct AndroidDevice {
    writer: Arc<Mutex<File>>,
    write_ready: Option<tokio::io::unix::AsyncFd<WriteFd>>,
    reader_ready: Option<tokio::io::unix::AsyncFd<ReadFd>>,
}

impl Drop for AndroidDevice {
    fn drop(&mut self) {
        // Deregister epoll fds before the underlying Files can be closed.
        drop(self.write_ready.take());
        drop(self.reader_ready.take());
    }
}

impl AsyncRead for AndroidDevice {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let Some(reader) = self.reader_ready.as_ref() else {
            return Poll::Ready(Ok(()));
        };
        // Read straight into the caller's buffer on readable readiness: no
        // reader thread, channel, or per-packet heap copy (the TUN fd is
        // datagram-like, so one read returns exactly one packet).
        //
        // CRITICAL: Tokio's AsyncFd uses edge-triggered epoll (EPOLLET).
        // Clearing readiness on `Ok(n)` leaves any additional already-queued
        // packets stranded in the kernel until another unrelated packet
        // arrives — stalling DNS, TCP handshakes, and TLS ClientHellos by
        // seconds or hanging them outright. Only clear readiness on WouldBlock.
        loop {
            match reader.poll_read_ready(cx) {
                Poll::Ready(Ok(mut guard)) => {
                    let mut file_ref = &reader.get_ref().0;
                    let filled = out.initialize_unfilled();
                    match file_ref.read(filled) {
                        Ok(n) => {
                            out.advance(n);
                            return Poll::Ready(Ok(()));
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            guard.clear_ready();
                            continue;
                        }
                        Err(e) => {
                            guard.clear_ready();
                            return Poll::Ready(Err(e));
                        }
                    }
                }
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

impl AsyncWrite for AndroidDevice {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        // Non-blocking write with epoll readiness via AsyncFd so we never
        // block a Tokio worker thread or spin-wake under TUN backpressure.
        loop {
            match self.writer.lock().write(buf) {
                Ok(n) => return Poll::Ready(Ok(n)),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Poll::Ready(Err(e)),
            }
            let Some(write_ready) = self.write_ready.as_ref() else {
                return Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "TUN writer not ready and AsyncFd unavailable",
                )));
            };
            match write_ready.poll_write_ready(cx) {
                Poll::Ready(Ok(mut guard)) => {
                    match self.writer.lock().write(buf) {
                        Ok(n) => return Poll::Ready(Ok(n)),
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            guard.clear_ready();
                            continue;
                        }
                        Err(e) => {
                            guard.clear_ready();
                            return Poll::Ready(Err(e));
                        }
                    }
                }
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => return Poll::Pending,
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

struct AndroidEmitter {
    writer: Arc<Mutex<File>>,
}

impl AndroidEmitter {
    /// SPD-A-08/SPD-A-07: one non-blocking write attempt, matching the
    /// Windows emitter. Under TUN backpressure a refusal packet is dropped
    /// (debug-logged) instead of parking one of the two Tokio workers in a
    /// blocking poll() loop for up to ~100 ms.
    fn emit(&self, packet: &[u8]) {
        let mut writer = self.writer.lock();
        loop {
            match writer.write(packet) {
                Ok(n) if n == packet.len() => return,
                Ok(n) => {
                    tod_core::log::debug_at(
                        tod_core::log::Layer::DataLink,
                        format!(
                            "tun(android): dropped raw packet after partial write ({n}/{} bytes)",
                            packet.len()
                        ),
                    );
                    return;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    tod_core::log::debug_at(
                        tod_core::log::Layer::DataLink,
                        "tun(android): dropped raw packet (TUN not writable)",
                    );
                    return;
                }
                Err(e) => {
                    tod_core::log::debug_at(
                        tod_core::log::Layer::DataLink,
                        format!("tun(android): could not write a raw packet: {e}"),
                    );
                    return;
                }
            }
        }
    }
}

fn is_sinkholed_ipv6(ip: std::net::IpAddr) -> bool {
    matches!(ip, std::net::IpAddr::V6(v6) if v6.to_ipv4_mapped().is_none())
}

fn ipv4_of(ip: std::net::IpAddr) -> Option<std::net::Ipv4Addr> {
    match ip {
        std::net::IpAddr::V4(v4) => Some(v4),
        std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped(),
    }
}

/// REL-A-08: resolve configured bypass domains to IPs for per-flow
/// matching in the Android TUN handler (flows carry bare IPs).
async fn resolve_bypass_ips(
    dialer: &Dialer,
) -> std::collections::HashSet<std::net::IpAddr> {
    let mut ips = std::collections::HashSet::new();
    for pattern in dialer.bypass_patterns() {
        let host = pattern.strip_prefix("*.").unwrap_or(&pattern).to_string();
        if host.is_empty() {
            continue;
        }
        let resolved = tokio::time::timeout(
            Duration::from_secs(3),
            tokio::net::lookup_host((host.as_str(), 443)),
        )
        .await;
        if let Ok(Ok(addrs)) = resolved {
            for addr in addrs {
                ips.insert(addr.ip());
            }
        }
    }
    if !ips.is_empty() {
        tod_core::log::info_at(
            tod_core::log::Layer::Network,
            format!("tun(android): {} bypass destination IP(s) pinned", ips.len()),
        );
    }
    ips
}

pub async fn start(
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
    doh_host: &str,
) -> Result<TunHandle, String> {
    let file = acquire_tun_file()
        .await
        .ok_or_else(|| "Android VPN service is not ready yet; reconnect in a moment".to_string())?;
    // The VpnService now owns the route table; re-protect the established
    // edge socket before the resolver warm-up dials through it (SPD-W-06).
    dialer.protect_live_session();
    // Non-blocking: readiness is driven by AsyncFd (epoll) for both the
    // reader and writer ends, so no thread ever blocks in read().
    {
        use std::os::fd::AsFd;
        let flags = unsafe { libc::fcntl(file.as_fd().as_raw_fd(), libc::F_GETFL) };
        if flags >= 0 {
            unsafe {
                libc::fcntl(
                    file.as_fd().as_raw_fd(),
                    libc::F_SETFL,
                    flags | libc::O_NONBLOCK,
                );
            };
        }
    }
    let reader_file = file
        .try_clone()
        .map_err(|e| format!("cloning the TUN fd: {e}"))?;
    let writer = Arc::new(Mutex::new(file));

    // SAFETY: ReadFd owns its File for the AsyncFd's lifetime; WriteFd's raw
    // fd is borrowed from the writer File kept alive by AndroidDevice until
    // the AsyncFd is dropped in Drop (deregistered before the File closes).
    let reader_ready = unsafe {
        tokio::io::unix::AsyncFd::register_with_interest(
            ReadFd(reader_file),
            tokio::io::Interest::READABLE,
        )
    }
    .ok();

    let write_ready = {
        let fd = writer.lock().as_raw_fd();
        // SAFETY: see above — writer Arc outlives write_ready in the device.
        unsafe {
            tokio::io::unix::AsyncFd::register_with_interest(
                WriteFd(fd),
                tokio::io::Interest::WRITABLE,
            )
        }
        .ok()
    };
    let device = AndroidDevice {
        writer: writer.clone(),
        write_ready,
        reader_ready,
    };
    let emitter = Arc::new(AndroidEmitter {
        writer: writer.clone(),
    });
    let mut stack_config = ipstack::IpStackConfig::default();
    stack_config.mtu = 1500;
    stack_config.udp_timeout = Duration::from_secs(30);
    {
        let mut tcp_config = ipstack::TcpConfig::default();
        tcp_config.read_buffer_size = 256 * 1024;
        tcp_config.max_unacked_bytes = 256 * 1024;
        stack_config.tcp_config = Arc::new(tcp_config);
    }
    let stack = ipstack::IpStack::new(stack_config, device);
    let dns = Arc::new(dns::DnsRelay::new(dialer.clone(), doh_host));
    let warm_dns = dns.clone();
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let drain = Arc::new(AtomicBool::new(false));
    let closing = Arc::new(AtomicBool::new(false));
    // REL-A-08: resolve bypass domains to IPs now (own process is
    // excluded from the TUN, so physical DNS works). Flows to these IPs
    // dial direct over protected sockets, like Windows DestPins.
    let bypass_ips = Arc::new(resolve_bypass_ips(&dialer).await);
    let task = tokio::spawn(forward_loop_android(
        stack,
        dialer,
        stats,
        dns,
        emitter,
        shutdown_rx,
        drain.clone(),
        closing.clone(),
        bypass_ips,
    ));
    tod_core::log::info_at(
        tod_core::log::Layer::DataLink,
        "tun(android): VpnService fd pumping (0.0.0.0/0 + IPv6 sinkhole ::/0)",
    );
    let handle = TunHandle {
        adapter_name: "Todnet".to_string(),
        adapter_ip: "198.18.0.1/32".to_string(),
        task: Some(task),
        shutdown: shutdown_tx,
        drain,
        closing,
        ipv6_sinkhole: true,
    };
    // SPD-W-06: gate Connected on the cold DoH handshake, capped at 2 s;
    // the warm-up keeps running in the background if it takes longer.
    dns::register_active(&warm_dns);
    warm_dns
        .warm_before_connect(dns::DNS_CONNECT_WARM_CAP)
        .await;
    Ok(handle)
}

/// RES-A-06: hard cap on concurrent TUN flow tasks so a runaway local app
/// cannot exhaust memory with unbounded spawned streams.
const MAX_CONCURRENT_FLOWS: usize = 512;

#[allow(clippy::too_many_arguments)]
async fn forward_loop_android(
    mut stack: ipstack::IpStack,
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
    dns: Arc<dns::DnsRelay>,
    raw: Arc<AndroidEmitter>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
    drain: Arc<AtomicBool>,
    _closing: Arc<AtomicBool>,
    bypass_ips: Arc<std::collections::HashSet<std::net::IpAddr>>,
) {
    let mut children = tokio::task::JoinSet::new();
    // The DoH relay warm-up is started by `start()` and gated before
    // Connected (SPD-W-06); children only own per-flow tasks.
    let mut draining = false;
    loop {
        if drain.load(Ordering::SeqCst) {
            // Kill switch: keep pumping (and sinkholing) but refuse every
            // flow — packets are dropped, never forwarded.
            if !draining {
                children.abort_all();
                draining = true;
                tod_core::log::warn_at(
                    tod_core::log::Layer::DataLink,
                    "tun(android): kill switch active — draining packets",
                );
            }
            tokio::select! {
                _ = shutdown.changed() => break,
                res = stack.accept() => {
                    if res.is_err() {
                        tod_core::log::error_at(
                            tod_core::log::Layer::Network,
                            "tun(android): packet pump ended while draining",
                        );
                        crate::tun::notify_tunnel_lost(
                            "packet pump ended while draining (TUN reader closed)",
                        );
                        break;
                    }
                }
            }
            continue;
        }
        tokio::select! {
            _ = shutdown.changed() => break,
            res = stack.accept() => {
                while children.try_join_next().is_some() {}
                match res {
                    Ok(ipstack::IpStackStream::Tcp(tcp)) => {
                        if children.len() >= MAX_CONCURRENT_FLOWS {
                            tod_core::log::throttled_at(
                                tod_core::log::Layer::Transport,
                                "tun(android):max-flows",
                                format!("tun(android): flow cap reached ({MAX_CONCURRENT_FLOWS}), dropping TCP flow"),
                            );
                            drop(tcp);
                            continue;
                        }
                        let dialer = dialer.clone();
                        let stats = stats.clone();
                        let dns = dns.clone();
                        let bypass_ips = bypass_ips.clone();
                        let raw = raw.clone();
                        children.spawn(async move {
                            handle_tcp_android(tcp, dialer, stats, dns, bypass_ips, raw).await;
                        });
                    }
                    Ok(ipstack::IpStackStream::Udp(udp)) => {
                        if children.len() >= MAX_CONCURRENT_FLOWS {
                            tod_core::log::throttled_at(
                                tod_core::log::Layer::Transport,
                                "tun(android):max-flows",
                                format!("tun(android): flow cap reached ({MAX_CONCURRENT_FLOWS}), dropping UDP flow"),
                            );
                            drop(udp);
                            continue;
                        }
                        let dns = dns.clone();
                        let raw = raw.clone();
                        children.spawn(async move {
                            handle_udp_android(udp, dns, raw).await;
                        });
                    }
                    Ok(ipstack::IpStackStream::UnknownTransport(_)) => {}
                    Ok(ipstack::IpStackStream::UnknownNetwork(data)) => {
                        if let Some(packet) = icmp::destination_unreachable_v6(&data) {
                            raw.emit(&packet);
                        }
                    }
                    Err(e) => {
                        tod_core::log::error_at(
                            tod_core::log::Layer::Network,
                            format!("tun(android): packet pump ended: {e}"),
                        );
                        crate::tun::notify_tunnel_lost(
                            "packet pump ended (TUN reader closed)",
                        );
                        break;
                    }
                }
            }
        }
    }
    children.abort_all();
    while children.join_next().await.is_some() {}
}

async fn handle_tcp_android(
    tcp: ipstack::IpStackTcpStream,
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
    dns: Arc<dns::DnsRelay>,
    bypass_ips: Arc<std::collections::HashSet<std::net::IpAddr>>,
    raw: Arc<AndroidEmitter>,
) {
    let flow_id = tod_core::log::next_flow_id();
    let client = tcp.local_addr();
    let dest = tcp.peer_addr();

    if is_sinkholed_ipv6(dest.ip()) {
        icmp::note_sinkhole_refusal();
        // REL-A-13 / REL-W-14: ipstack only drops the stream here (no RST),
        // so answer with the same ICMPv6 unreachable UDP refusals get and let
        // the client fail over to IPv4 immediately.
        if let (std::net::IpAddr::V6(client_ip), std::net::IpAddr::V6(server_ip)) =
            (client.ip(), dest.ip())
        {
            if let Some(packet) = icmp::tcp_syn_unreachable_v6(
                client_ip,
                client.port(),
                server_ip,
                dest.port(),
            ) {
                raw.emit(&packet);
            }
        }
        tod_core::log::debug_at(
            tod_core::log::Layer::Transport,
            format!("flow={flow_id} refusing IPv6 flow {client} -> {dest} (sinkhole)"),
        );
        return;
    }
    if dest.port() != 53
        && ipv4_of(dest.ip()).is_some_and(|v4| {
            v4 == std::net::Ipv4Addr::new(198, 18, 0, 2)
                || (v4.octets()[0] == 198 && (v4.octets()[1] & 0xfe) == 18)
        })
    {
        tod_core::log::debug_at(
            tod_core::log::Layer::Transport,
            format!("flow={flow_id} refusing flow to the tunnel resolver address {dest}"),
        );
        return;
    }
    if dest.port() == 53 {
        dns::serve_tcp(tcp, dns).await;
        return;
    }

    let authority = match dest.ip() {
        std::net::IpAddr::V4(v4) => format!("{v4}:{}", dest.port()),
        std::net::IpAddr::V6(v6) => format!("[{v6}]:{}", dest.port()),
    };

    // Fast path: if this IP came from our own DoH relay, CONNECT by hostname
    // immediately with zero peek/sniff delay (Fastly MASQUE egress often
    // times out on IP-literal CONNECTs while answering hostnames in ~100 ms).
    let dns_authority = dns
        .hostname_for(dest.ip())
        .map(|host| format!("{host}:{}", dest.port()));

    // SNI/Host sniffing happens inside dial_tunnel_sniff_retry as fallback when
    // no DNS reverse-map hit exists; consumed bytes accumulate in first_chunk.
    let mut tcp = tcp;
    let mut first_chunk: Vec<u8> = Vec::new();

    // REL-A-08: domain bypass — destination IP pinned from the configured
    // bypass domains at TUN start; direct over a protected socket.
    let domain_bypass = !dialer.is_blocked() && bypass_ips.contains(&dest.ip());

    // Per-app bypass: on Android the direct socket is protected at dial
    // time (see Dialer::dial_direct_bypass), no route pinning needed.
    // (Per-flow attribution can never match on Android — no UID in TUN
    // packets — the Builder-level package exclusion in TodnetVpnService
    // is the platform mechanism; this gate stays for parity.)
    let bypass_exe = if dialer.has_process_bypass() && !dialer.is_blocked() {
        dialer
            .exe_for_tuple(client, dest)
            .filter(|exe| dialer.is_process_bypassed(exe))
    } else {
        None
    };

    let dial_result = match bypass_exe.as_deref() {
        Some(exe) => {
            tokio::time::timeout(
                Duration::from_secs(40),
                dialer.dial_direct_bypass(authority.clone(), flow_id, exe),
            )
            .await
        }
        None if domain_bypass => {
            tokio::time::timeout(
                Duration::from_secs(40),
                dialer.dial_direct_bypass(authority.clone(), flow_id, "domain-bypass"),
            )
            .await
        }
        None => {
            if let Some(host_auth) = dns_authority {
                tod_core::log::debug_at(
                    tod_core::log::Layer::Transport,
                    format!("flow={flow_id} tun: CONNECT by dns-hostname {host_auth} (dest {authority})"),
                );
                tokio::time::timeout(
                    Duration::from_secs(40),
                    dialer.dial_tunnel_flow(host_auth, flow_id),
                )
                .await
            } else {
                tokio::time::timeout(
                    Duration::from_secs(40),
                    super::dial_tunnel_sniff_retry(
                        &dialer,
                        flow_id,
                        &authority,
                        dest.port(),
                        &mut tcp,
                        &mut first_chunk,
                    ),
                )
                .await
            }
        }
    };
    let upstream = match dial_result {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            if e.contains("Prohibited") {
                tod_core::log::throttled_info_at(
                    tod_core::log::Layer::Session,
                    &format!("dial-policy:{authority}"),
                    format!(
                        "flow={flow_id} tun: cannot reach {authority} (from {client}): {e} (edge egress policy refusal — expected)"
                    ),
                );
            } else {
                tod_core::log::throttled_at(
                    tod_core::log::Layer::Session,
                    &format!("dial:{authority}:{e}"),
                    format!("flow={flow_id} tun: cannot reach {authority} (from {client}): {e}"),
                );
            }
            return;
        }
        Err(_) => return,
    };

    let _connection = stats.connection();
    let _ = splice_android(tcp, upstream, stats.clone(), first_chunk).await;
}

async fn splice_android(
    client: ipstack::IpStackTcpStream,
    upstream: crate::engine::AnyStream,
    stats: Arc<Stats>,
    first_chunk: Vec<u8>,
) -> (u64, u64) {
    let (mut client_read, mut client_write) = tokio::io::split(client);
    let (mut up_read, mut up_write) = tokio::io::split(upstream);
    // Replay the sniffed first chunk before the splice copies take over.
    if !first_chunk.is_empty() {
        use tokio::io::AsyncWriteExt as _;
        if up_write.write_all(&first_chunk).await.is_err() {
            return (0, 0);
        }
        stats.add_up(first_chunk.len().min(i64::MAX as usize) as i64);
    }
    let up_stats = stats.clone();
    let up = async {
        crate::stats::copy_counted(
            &mut client_read,
            &mut up_write,
            &up_stats,
            crate::stats::ByteDirection::Up,
        )
        .await
        .unwrap_or(0)
    };
    let down_stats = stats.clone();
    let down = async {
        crate::stats::copy_counted(
            &mut up_read,
            &mut client_write,
            &down_stats,
            crate::stats::ByteDirection::Down,
        )
        .await
        .unwrap_or(0)
    };
    tokio::join!(up, down)
}

async fn handle_udp_android(
    mut udp: ipstack::IpStackUdpStream,
    dns: Arc<dns::DnsRelay>,
    raw: Arc<AndroidEmitter>,
) {
    use tokio::io::AsyncReadExt as _;

    let dest = udp.peer_addr();
    if is_sinkholed_ipv6(dest.ip()) {
        let client = udp.local_addr();
        if let (std::net::IpAddr::V6(client_ip), std::net::IpAddr::V6(server_ip)) =
            (client.ip(), dest.ip())
        {
            // Stack-built synthetic IPv6/UDP header (48 bytes): no heap
            // allocation on this refusal path.
            let mut original = [0u8; 48];
            original[0] = 0x60;
            original[4..6].copy_from_slice(&8u16.to_be_bytes());
            original[6] = 17;
            original[7] = 64;
            original[8..24].copy_from_slice(&client_ip.octets());
            original[24..40].copy_from_slice(&server_ip.octets());
            original[40..42].copy_from_slice(&client.port().to_be_bytes());
            original[42..44].copy_from_slice(&dest.port().to_be_bytes());
            original[44..46].copy_from_slice(&8u16.to_be_bytes());
            original[46..48].copy_from_slice(&0u16.to_be_bytes());
            if let Some(packet) = icmp::destination_unreachable_v6(&original) {
                raw.emit(&packet);
            }
        }
        return;
    }
    if dest.port() == 53 {
        let (reader, writer) = tokio::io::split(udp);
        let writer = Arc::new(tokio::sync::Mutex::new(writer));
        dns::serve_udp(reader, writer, dns).await;
        return;
    }
    let client = udp.local_addr();
    let mut buf = [0u8; 2048];
    // SPD-A-08: same 200 ms per-flow refusal throttle as Windows. Only the
    // first ICMP error matters (it fails the client's socket); a QUIC or
    // WebRTC retry loop must not generate an ICMP packet per datagram.
    let mut refusal = icmp::RefusalThrottle::new();
    loop {
        let n = match udp.read(&mut buf).await {
            Ok(n) => n,
            Err(_) => return,
        };
        if n == 0 {
            return;
        }
        if !refusal.should_emit() {
            continue;
        }
        if let (Some(server), Some(client_ip)) = (ipv4_of(dest.ip()), ipv4_of(client.ip())) {
            let packet = icmp::port_unreachable(server, client_ip, client.port(), dest.port());
            raw.emit(&packet);
        }
    }
}
