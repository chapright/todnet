//! Android TUN via `VpnService`: the Java service establishes a TUN fd
//! (routing 0.0.0.0/0 + ::/0 into it, DNS 198.18.0.2) and hands the fd to
//! Rust over JNI. This module pumps raw IP packets between that fd and the
//! same userspace ipstack the Windows TUN uses, so DNS relay, per-app
//! bypass (protected sockets, no route pinning), and the IPv6 sinkhole
//! refusal behave identically. There is no netsh/route configuration on
//! Android — the Builder owns routes, and the fd dies with the service.

use std::fs::File;
use std::io::{Read as _, Write as _};
use std::os::unix::io::{FromRawFd, RawFd};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use parking_lot::Mutex;
use tokio::io::{AsyncRead, AsyncWrite};

use super::{dns, icmp, TunHandle};
use crate::engine::Dialer;
use crate::stats::Stats;

static TUN_FD: Mutex<Option<RawFd>> = Mutex::new(None);
static ESTABLISH_HOOK: Mutex<Option<Arc<dyn Fn() -> Option<RawFd> + Send + Sync>>> =
    Mutex::new(None);

/// Called from JNI (`TodnetVpnService`): publish an established TUN fd for
/// the next `start_tun`. Ownership transfers to Rust.
pub fn provide_tun_fd(fd: i32) {
    if fd >= 0 {
        *TUN_FD.lock() = Some(fd);
    }
}

/// Registry for the re-establish callback: when no fd is parked, Rust asks
/// the Java service to establish a fresh one (each connect after a
/// disconnect closed the previous fd).
pub fn set_establish_hook(hook: Arc<dyn Fn() -> Option<RawFd> + Send + Sync>) {
    *ESTABLISH_HOOK.lock() = Some(hook);
}

fn take_tun_file() -> Option<File> {
    let parked = TUN_FD.lock().take();
    let fd = parked.or_else(|| {
        ESTABLISH_HOOK
            .lock()
            .as_ref()
            .and_then(|hook| hook())
            .filter(|fd| *fd >= 0)
    })?;
    // SAFETY: the fd came from VpnService.detached establish(), ownership
    // transferred to us; nobody else closes it.
    Some(unsafe { File::from_raw_fd(fd) })
}

struct AndroidDevice {
    rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
    cur: Vec<u8>,
    pos: usize,
    writer: Arc<Mutex<File>>,
}

impl AsyncRead for AndroidDevice {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.pos >= self.cur.len() {
            match self.rx.poll_recv(cx) {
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
        _cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let mut guard = self.writer.lock();
        match guard.write(buf) {
            Ok(n) => Poll::Ready(Ok(n)),
            Err(e) => Poll::Ready(Err(e)),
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
            foxy_core::log::debug_at(
                foxy_core::log::Layer::DataLink,
                format!("tun(android): could not write a raw packet: {e}"),
            );
        }
    }
}

fn is_sinkholed_ipv6(ip: std::net::IpAddr) -> bool {
    matches!(ip, std::net::IpAddr::V6(v6) if v6.to_ipv4_mapped().is_none())
}

pub async fn start(
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
    doh_host: &str,
) -> Result<TunHandle, String> {
    let file = take_tun_file()
        .ok_or_else(|| "Android VPN service is not ready yet; reconnect in a moment".to_string())?;
    let reader_file = file
        .try_clone()
        .map_err(|e| format!("cloning the TUN fd: {e}"))?;
    let writer = Arc::new(Mutex::new(file));

    let (tx, rx) = tokio::sync::mpsc::channel::<Vec<u8>>(128);
    std::thread::spawn(move || {
        let mut reader = reader_file;
        let mut buf = vec![0u8; 65535];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if tx.blocking_send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let device = AndroidDevice {
        rx,
        cur: Vec::new(),
        pos: 0,
        writer: writer.clone(),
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
    let task = tokio::spawn(forward_loop_android(
        stack,
        dialer,
        stats,
        dns,
        emitter,
        shutdown_rx,
    ));
    foxy_core::log::info_at(
        foxy_core::log::Layer::DataLink,
        "tun(android): VpnService fd pumping (0.0.0.0/0 + IPv6 sinkhole ::/0)",
    );
    Ok(TunHandle {
        adapter_name: "Todnet".to_string(),
        adapter_ip: "198.18.0.1/32".to_string(),
        task: Some(task),
        shutdown: shutdown_tx,
    })
}

async fn forward_loop_android(
    mut stack: ipstack::IpStack,
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
    dns: Arc<dns::DnsRelay>,
    raw: Arc<AndroidEmitter>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let mut children = tokio::task::JoinSet::new();
    loop {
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
                    Err(_) => break,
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
    let flow_id = foxy_core::log::next_flow_id();
    let client = tcp.local_addr();
    let dest = tcp.peer_addr();

    if is_sinkholed_ipv6(dest.ip()) {
        foxy_core::log::throttled_at(
            foxy_core::log::Layer::Transport,
            &format!("ipv6-sinkhole:{dest}"),
            format!("flow={flow_id} refusing IPv6 flow {client} -> {dest} (sinkhole)"),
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
            foxy_core::log::throttled_at(
                foxy_core::log::Layer::Session,
                &format!("dial:{authority}:{e}"),
                format!("flow={flow_id} tun: cannot reach {authority} (from {client}): {e}"),
            );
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
        if let (std::net::IpAddr::V4(server), std::net::IpAddr::V4(client_ip)) =
            (dest.ip(), client.ip())
        {
            let packet = icmp::port_unreachable(server, client_ip, client.port(), dest.port());
            raw.emit(&packet);
        }
    }
}
