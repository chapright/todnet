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
    *ESTABLISH_HOOK.lock() = hook;
}

fn parked_file() -> Option<File> {
    TUN_FILE.lock().take()
}

/// Acquire the TUN fd: a parked one if the service already established
/// it, else via the Java establish hook. The service registers its hooks
/// shortly after launch, and a TUN connect can race that — wait briefly
/// for registration instead of failing the first connect.
async fn acquire_tun_file() -> Option<File> {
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
        if std::time::Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Wrapper to register a non-owning TUN fd with Tokio's epoll via `AsyncFd`.
struct WriteFd(RawFd);

impl std::os::unix::io::AsRawFd for WriteFd {
    fn as_raw_fd(&self) -> RawFd {
        self.0
    }
}

struct AndroidDevice {
    rx: Option<tokio::sync::mpsc::Receiver<Vec<u8>>>,
    cur: Vec<u8>,
    pos: usize,
    writer: Arc<Mutex<File>>,
    write_ready: Option<tokio::io::unix::AsyncFd<WriteFd>>,
    reader_alive: Arc<AtomicBool>,
    wake_wr: RawFd,
    reader_handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for AndroidDevice {
    fn drop(&mut self) {
        self.reader_alive.store(false, Ordering::SeqCst);
        // Drop the receiver BEFORE joining the reader thread so a reader
        // blocked in `blocking_send` on a full channel exits immediately
        // instead of deadlocking.
        drop(self.rx.take());
        // Deregister epoll fd before the underlying File can be closed.
        drop(self.write_ready.take());
        if self.wake_wr >= 0 {
            let b = [1u8];
            unsafe { libc::write(self.wake_wr, b.as_ptr().cast(), 1) };
        }
        if let Some(handle) = self.reader_handle.take() {
            let _ = handle.join();
        }
        if self.wake_wr >= 0 {
            unsafe { libc::close(self.wake_wr) };
            self.wake_wr = -1;
        }
    }
}

impl AsyncRead for AndroidDevice {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.pos >= self.cur.len() {
            let Some(rx) = self.rx.as_mut() else {
                return Poll::Ready(Ok(()));
            };
            match rx.poll_recv(cx) {
                Poll::Ready(Some(packet)) => {
                    self.cur = packet;
                    self.pos = 0;
                }
                Poll::Ready(None) => return Poll::Ready(Ok(())), // EOF
                Poll::Pending => return Poll::Pending,
            }
        }
        let n = (self.cur.len() - self.pos).min(out.remaining());
        out.put_slice(&self.cur[self.pos..self.pos + n]);
        self.pos += n;
        Poll::Ready(Ok(()))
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
                    guard.clear_ready();
                    match self.writer.lock().write(buf) {
                        Ok(n) => return Poll::Ready(Ok(n)),
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                        Err(e) => return Poll::Ready(Err(e)),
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
    fn emit(&self, packet: &[u8]) {
        let mut guard = self.writer.lock();
        if let Err(e) = guard.write_all(packet) {
            tod_core::log::debug_at(
                tod_core::log::Layer::DataLink,
                format!("tun(android): could not write a raw packet: {e}"),
            );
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

pub async fn start(
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
    doh_host: &str,
) -> Result<TunHandle, String> {
    let file = acquire_tun_file()
        .await
        .ok_or_else(|| "Android VPN service is not ready yet; reconnect in a moment".to_string())?;
    // Non-blocking so the reader thread can poll its alive flag and exit
    // deterministically on drop instead of blocking in read() forever.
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

    // Self-pipe so Drop wakes the blocking poll() reader immediately
    // with zero idle wakeups (saving battery on Android).
    let mut wake_fds = [-1i32; 2];
    if unsafe { libc::pipe(wake_fds.as_mut_ptr()) } != 0 {
        return Err(format!(
            "creating TUN wakeup pipe: {}",
            std::io::Error::last_os_error()
        ));
    }
    let wake_rd = wake_fds[0];
    let wake_wr = wake_fds[1];
    unsafe {
        for fd in [wake_rd, wake_wr] {
            let f = libc::fcntl(fd, libc::F_GETFL);
            if f >= 0 {
                libc::fcntl(fd, libc::F_SETFL, f | libc::O_NONBLOCK);
            }
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }

    let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(128);
    let reader_alive = Arc::new(AtomicBool::new(true));
    let reader_alive_thread = reader_alive.clone();
    let reader_handle = std::thread::spawn(move || {
        let mut reader = reader_file;
        let tun_fd = reader.as_raw_fd();
        let mut buf = vec![0u8; 65535];
        let mut pfds = [
            libc::pollfd {
                fd: tun_fd,
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: wake_rd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        while reader_alive_thread.load(Ordering::SeqCst) {
            pfds[0].revents = 0;
            pfds[1].revents = 0;
            let rc = unsafe { libc::poll(pfds.as_mut_ptr(), 2, -1) };
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if (pfds[1].revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP)) != 0 {
                break;
            }
            if (pfds[0].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
                break;
            }
            if (pfds[0].revents & libc::POLLIN) == 0 {
                continue;
            }
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.blocking_send(buf[..n].to_vec()).is_err() {
                            unsafe { libc::close(wake_rd) };
                            return;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        unsafe { libc::close(wake_rd) };
                        return;
                    }
                }
            }
        }
        unsafe { libc::close(wake_rd) };
    });

    let write_ready = {
        let fd = writer.lock().as_raw_fd();
        tokio::io::unix::AsyncFd::with_interest(WriteFd(fd), tokio::io::Interest::WRITABLE).ok()
    };
    let device = AndroidDevice {
        rx: Some(rx),
        cur: Vec::new(),
        pos: 0,
        writer: writer.clone(),
        write_ready,
        reader_alive,
        wake_wr,
        reader_handle: Some(reader_handle),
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
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let drain = Arc::new(AtomicBool::new(false));
    let closing = Arc::new(AtomicBool::new(false));
    let task = tokio::spawn(forward_loop_android(
        stack,
        dialer,
        stats,
        dns,
        emitter,
        shutdown_rx,
        drain.clone(),
        closing.clone(),
    ));
    tod_core::log::info_at(
        tod_core::log::Layer::DataLink,
        "tun(android): VpnService fd pumping (0.0.0.0/0 + IPv6 sinkhole ::/0)",
    );
    Ok(TunHandle {
        adapter_name: "Todnet".to_string(),
        adapter_ip: "198.18.0.1/32".to_string(),
        task: Some(task),
        shutdown: shutdown_tx,
        drain,
        closing,
        ipv6_sinkhole: true,
    })
}

async fn forward_loop_android(
    mut stack: ipstack::IpStack,
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
    dns: Arc<dns::DnsRelay>,
    raw: Arc<AndroidEmitter>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
    drain: Arc<AtomicBool>,
    _closing: Arc<AtomicBool>,
) {
    let mut children = tokio::task::JoinSet::new();
    // Warm the DoH relay now so the first user query doesn't pay setup.
    let warm_dns = dns.clone();
    children.spawn(async move { warm_dns.warm().await });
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
                        let dialer = dialer.clone();
                        let stats = stats.clone();
                        let dns = dns.clone();
                        children.spawn(async move {
                            handle_tcp_android(tcp, dialer, stats, dns).await;
                        });
                    }
                    Ok(ipstack::IpStackStream::Udp(udp)) => {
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
) {
    let flow_id = tod_core::log::next_flow_id();
    let client = tcp.local_addr();
    let dest = tcp.peer_addr();

    if is_sinkholed_ipv6(dest.ip()) {
        icmp::note_sinkhole_refusal();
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

    // Per-app bypass: on Android the direct socket is protected at dial
    // time (see Dialer::dial_direct_bypass), no route pinning needed.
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
        None => {
            tokio::time::timeout(
                Duration::from_secs(40),
                dialer.dial_tunnel_flow(authority.clone(), flow_id),
            )
            .await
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
    let _ = splice_android(tcp, upstream, stats.clone()).await;
}

async fn splice_android(
    client: ipstack::IpStackTcpStream,
    upstream: crate::engine::AnyStream,
    stats: Arc<Stats>,
) -> (u64, u64) {
    let (mut client_read, mut client_write) = tokio::io::split(client);
    let (mut up_read, mut up_write) = tokio::io::split(upstream);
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
            let mut original = Vec::with_capacity(48);
            original.push(0x60);
            original.extend_from_slice(&[0, 0, 0]);
            original.extend_from_slice(&8u16.to_be_bytes());
            original.push(17);
            original.push(64);
            original.extend_from_slice(&client_ip.octets());
            original.extend_from_slice(&server_ip.octets());
            original.extend_from_slice(&client.port().to_be_bytes());
            original.extend_from_slice(&dest.port().to_be_bytes());
            original.extend_from_slice(&8u16.to_be_bytes());
            original.extend_from_slice(&0u16.to_be_bytes());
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
    loop {
        let n = match udp.read(&mut buf).await {
            Ok(n) => n,
            Err(_) => return,
        };
        if n == 0 {
            return;
        }
        if let (Some(server), Some(client_ip)) = (ipv4_of(dest.ip()), ipv4_of(client.ip())) {
            let packet = icmp::port_unreachable(server, client_ip, client.port(), dest.port());
            raw.emit(&packet);
        }
    }
}
