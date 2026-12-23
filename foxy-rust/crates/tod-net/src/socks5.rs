//! Minimal SOCKS5 CONNECT server on 127.0.0.1. UDP ASSOCIATE is rejected:
//! the edge only carries TCP CONNECT streams (matching Go `socks5.go`).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::engine::Dialer;
use crate::stats::Stats;

pub struct SocksServer {
    listener: Arc<tokio::net::TcpListener>,
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
    accept_task: Option<tokio::task::JoinHandle<()>>,
    clients: Arc<tokio::sync::Mutex<tokio::task::JoinSet<()>>>,
    closed: Arc<std::sync::atomic::AtomicBool>,
}

/// RES-A-06 / RES-W-09: hard cap on concurrent client tasks per loopback
/// SOCKS5 listener so a runaway local client cannot grow memory unboundedly.
const MAX_CONCURRENT_CLIENTS: usize = 512;

impl SocksServer {
    pub async fn bind(addr: &str, dialer: Arc<Dialer>, stats: Arc<Stats>) -> std::io::Result<Self> {
        let listener = tokio::net::TcpListener::bind(addr).await?;
        Ok(Self::from_listener(Arc::new(listener), dialer, stats))
    }

    pub fn from_listener(
        listener: Arc<tokio::net::TcpListener>,
        dialer: Arc<Dialer>,
        stats: Arc<Stats>,
    ) -> Self {
        Self {
            listener,
            dialer,
            stats,
            accept_task: None,
            clients: Arc::new(tokio::sync::Mutex::new(tokio::task::JoinSet::new())),
            closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    pub fn addr(&self) -> std::io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    pub fn start(&mut self) {
        let listener = self.listener.clone();
        let dialer = self.dialer.clone();
        let stats = self.stats.clone();
        let clients = self.clients.clone();
        let closed = self.closed.clone();
        let task = tokio::spawn(async move {
            loop {
                let (socket, _) = match listener.accept().await {
                    Ok(v) => v,
                    Err(_) => {
                        if closed.load(std::sync::atomic::Ordering::Relaxed) {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        continue;
                    }
                };
                if closed.load(std::sync::atomic::Ordering::Relaxed) {
                    drop(socket);
                    break;
                }
                let dialer = dialer.clone();
                let stats = stats.clone();
                let mut clients = clients.lock().await;
                while clients.try_join_next().is_some() {}
                if clients.len() >= MAX_CONCURRENT_CLIENTS {
                    tod_core::log::throttled_at(
                        tod_core::log::Layer::Transport,
                        "socks5:max-clients",
                        format!("socks5: client cap reached ({MAX_CONCURRENT_CLIENTS}), dropping connection"),
                    );
                    drop(socket);
                    continue;
                }
                clients.spawn(async move {
                    let _ = handle_client(socket, dialer, stats).await;
                });
            }
        });
        self.accept_task = Some(task);
    }

    pub async fn close(mut self) {
        self.closed
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(t) = self.accept_task.take() {
            t.abort();
            let _ = t.await;
        }
        // Every client task owns its socket and any direct-fallback stream.
        // Cancelling them here stops traffic immediately when the tunnel is
        // disconnected, instead of leaving a detached transfer running.
        let mut clients = self.clients.lock().await;
        clients.abort_all();
        while clients.join_next().await.is_some() {}
    }
}

impl Drop for SocksServer {
    /// Last-resort cleanup if a started server is dropped without `close()`
    /// (a slot overwritten at publication, a panic path): dropping the
    /// JoinHandle alone would detach the accept task, keeping the listener
    /// bound and accepting indefinitely.
    fn drop(&mut self) {
        self.closed
            .store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(task) = self.accept_task.take() {
            task.abort();
        }
        if let Ok(mut clients) = self.clients.try_lock() {
            clients.abort_all();
        }
    }
}

async fn handle_client(
    mut socket: tokio::net::TcpStream,
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
) -> std::io::Result<()> {
    let flow_id = tod_core::log::next_flow_id();
    let peer = socket
        .peer_addr()
        .map(|a| a.to_string())
        .unwrap_or_else(|_| "unknown".into());
    tod_core::log::debug_at(
        tod_core::log::Layer::Transport,
        format!("flow={flow_id} SOCKS5 client accepted peer={peer}"),
    );
    let started = std::time::Instant::now();
    let _ = socket.set_nodelay(true);
    tokio::time::timeout(Duration::from_secs(10), handshake(&mut socket))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "socks handshake timeout"))?
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let (cmd, authority) = tokio::time::timeout(Duration::from_secs(10), read_request(&mut socket))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "socks request timeout"))?
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    if cmd != 0x01 {
        let _ = socket
            .write_all(&[0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await;
        return Ok(());
    }
    if crate::bypass::is_private_destination(&authority) {
        tod_core::log::throttled_at(
            tod_core::log::Layer::Security,
            &format!("socks-private:{authority}"),
            format!("SOCKS5 CONNECT refused target={authority}: private address, not carried by the tunnel"),
        );
        let _ = socket
            .write_all(&[0x05, 0x02, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await;
        return Ok(());
    }
    // Attribute before dialing, while the client's socket (and therefore
    // its owner-PID table row) still exists.
    let client_exe = match (socket.local_addr(), socket.peer_addr()) {
        (Ok(local), Ok(peer)) => dialer.exe_for_tuple(local, peer),
        _ => None,
    };
    let mut tunnel = match dialer
        .dial_for_process(authority.clone(), flow_id, client_exe)
        .await
    {
        Ok(t) => t,
        Err(e) => {
            tod_core::log::warn_at(
                tod_core::log::Layer::Session,
                format!("flow={flow_id} SOCKS5 CONNECT target={authority} failed: {e}"),
            );
            let _ = socket
                .write_all(&[0x05, 0x01, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await;
            return Ok(());
        }
    };
    socket
        .write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
        .await?;
    let _connection = stats.connection();
    // The first side is local (upload source) and the second is the
    // destination (download source).
    let copied = crate::stats::copy_bidirectional_counted(&mut socket, &mut tunnel, &stats).await;
    match copied {
        Ok((to_target, from_target)) => {
            tod_core::log::debug_at(
                tod_core::log::Layer::Transport,
                format!(
                    "flow={flow_id} SOCKS5 CONNECT target={authority} closed duration_ms={} to_target={to_target} from_target={from_target}",
                    started.elapsed().as_millis()
                ),
            );
            Ok(())
        }
        Err(e) => Err(e),
    }
}

async fn handshake(socket: &mut tokio::net::TcpStream) -> anyhow::Result<()> {
    let mut ver = [0u8; 1];
    socket.read_exact(&mut ver).await?;
    anyhow::ensure!(ver[0] == 0x05, "not SOCKS5");
    let mut n = [0u8; 1];
    socket.read_exact(&mut n).await?;
    let mut methods = vec![0u8; n[0] as usize];
    if !methods.is_empty() {
        socket.read_exact(&mut methods).await?;
    }
    if !methods.contains(&0x00) {
        socket.write_all(&[0x05, 0xff]).await?;
        anyhow::bail!("no auth method");
    }
    socket.write_all(&[0x05, 0x00]).await?;
    Ok(())
}

async fn read_request(socket: &mut tokio::net::TcpStream) -> anyhow::Result<(u8, String)> {
    let mut hdr = [0u8; 4];
    socket.read_exact(&mut hdr).await?;
    anyhow::ensure!(hdr[0] == 0x05, "not SOCKS5");
    let cmd = hdr[1];
    let atyp = hdr[3];
    let host = match atyp {
        0x01 => {
            let mut b = [0u8; 4];
            socket.read_exact(&mut b).await?;
            std::net::Ipv4Addr::new(b[0], b[1], b[2], b[3]).to_string()
        }
        0x04 => {
            let mut b = [0u8; 16];
            socket.read_exact(&mut b).await?;
            std::net::Ipv6Addr::from(b).to_string()
        }
        0x03 => {
            let mut l = [0u8; 1];
            socket.read_exact(&mut l).await?;
            let mut name = vec![0u8; l[0] as usize];
            socket.read_exact(&mut name).await?;
            String::from_utf8_lossy(&name).to_string()
        }
        _ => anyhow::bail!("unsupported address type"),
    };
    let mut pb = [0u8; 2];
    socket.read_exact(&mut pb).await?;
    let port = u16::from_be_bytes(pb);
    let authority = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    Ok((cmd, authority))
}
