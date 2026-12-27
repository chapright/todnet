//! HTTP proxy on 127.0.0.1: `CONNECT` for TLS and absolute-form for plain
//! HTTP. Matches Go `internal/engine/httpproxy.go` while keeping request
//! framing and end-to-end headers intact.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

use crate::engine::Dialer;
use crate::stats::{ByteDirection, Stats};

const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const BODY_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Idle limit for a response read: each read gets this budget, so a long
/// download with bytes flowing is never cut off (the previous total-cap
/// truncated every >120s response, however active).
const RESPONSE_IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_HEADER_LINE: usize = 8 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_HEADERS: usize = 100;
const MAX_CHUNK_LINE: usize = 1024;
const MAX_TRAILER_BYTES: usize = 16 * 1024;
const COPY_BUFFER: usize = 64 * 1024;

pub struct HttpProxyServer {
    listener: Arc<tokio::net::TcpListener>,
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
    accept_task: Option<tokio::task::JoinHandle<()>>,
    clients: Arc<tokio::sync::Mutex<tokio::task::JoinSet<()>>>,
    closed: Arc<std::sync::atomic::AtomicBool>,
}

/// RES-A-06 / RES-W-09: hard cap on concurrent client tasks per loopback
/// HTTP proxy listener so a runaway local client cannot grow memory unboundedly.
const MAX_CONCURRENT_CLIENTS: usize = 512;

impl HttpProxyServer {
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
                        "httpproxy:max-clients",
                        format!("http proxy: client cap reached ({MAX_CONCURRENT_CLIENTS}), dropping connection"),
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
        // Stop header reads, direct dials and active copies together. A
        // detached client could otherwise continue outside the tunnel after
        // the user pressed Disconnect.
        let mut clients = self.clients.lock().await;
        clients.abort_all();
        while clients.join_next().await.is_some() {}
    }
}

impl Drop for HttpProxyServer {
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

#[derive(Debug, Clone)]
struct Header {
    name: String,
    value: String,
}

#[derive(Debug)]
struct RequestHead {
    method: String,
    target: String,
    version: String,
    headers: Vec<Header>,
}

#[derive(Debug, PartialEq, Eq)]
struct ResolvedTarget {
    authority: String,
    path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BodyFraming {
    None,
    ContentLength(u64),
    Chunked,
}

async fn handle_client(
    socket: tokio::net::TcpStream,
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
        format!("flow={flow_id} HTTP proxy client accepted peer={peer}"),
    );
    let started = std::time::Instant::now();
    let _ = socket.set_nodelay(true);
    // Attribute while the accepted socket (and its owner-PID row) exists.
    let client_exe = match (socket.local_addr(), socket.peer_addr()) {
        (Ok(local), Ok(peer)) => dialer.exe_for_tuple(local, peer),
        _ => None,
    };
    let mut reader = BufReader::new(socket);

    let head = match tokio::time::timeout(HEADER_TIMEOUT, read_request_head(&mut reader)).await {
        Ok(Ok(head)) => head,
        Ok(Err(e)) => {
            // Empty EOF (browser speculative preconnect / WinINET probe that
            // connects and closes): the peer is gone, so don't waste a 400
            // write on a dead socket.
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                return Ok(());
            }
            reject(&mut reader, "400 Bad Request", "malformed HTTP request").await?;
            return Ok(());
        }
        Err(_) => {
            reject(
                &mut reader,
                "408 Request Timeout",
                "request headers timed out",
            )
            .await?;
            return Ok(());
        }
    };

    let mut wants_continue = false;
    for header in &head.headers {
        if !header.name.eq_ignore_ascii_case("expect") {
            continue;
        }
        if !header.value.eq_ignore_ascii_case("100-continue") {
            reject(
                &mut reader,
                "417 Expectation Failed",
                "the requested expectation is not supported",
            )
            .await?;
            return Ok(());
        }
        wants_continue = true;
    }

    let framing = match body_framing(&head.headers) {
        Ok(framing) => framing,
        Err(message) => {
            reject(&mut reader, "400 Bad Request", message).await?;
            return Ok(());
        }
    };

    if wants_continue && framing != BodyFraming::None {
        // The client is waiting for the go-ahead before it sends the body.
        // Answering here keeps large uploads working without asking the
        // origin to take part in the exchange.
        reader
            .get_mut()
            .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
            .await?;
    }

    let target = match resolve_target(&head) {
        Ok(target) => target,
        Err(message) => {
            reject(&mut reader, "400 Bad Request", message).await?;
            return Ok(());
        }
    };

    if crate::bypass::is_private_destination(&target.authority) {
        tod_core::log::throttled_at(
            tod_core::log::Layer::Security,
            &format!("http-private:{}", target.authority),
            format!(
                "HTTP proxy refused target={}: private address, not carried by the tunnel",
                target.authority
            ),
        );
        reject(
            &mut reader,
            "403 Forbidden",
            "private destinations are not carried by the tunnel",
        )
        .await?;
        return Ok(());
    }

    if head.method == "CONNECT" {
        if framing != BodyFraming::None {
            reject(
                &mut reader,
                "400 Bad Request",
                "CONNECT requests must not carry a body",
            )
            .await?;
            return Ok(());
        }
        return handle_connect(reader, target, flow_id, dialer, stats, started, client_exe).await;
    }

    handle_plain_http(
        reader, head, target, framing, flow_id, dialer, stats, started, client_exe,
    )
    .await
}

async fn handle_connect(
    mut reader: BufReader<tokio::net::TcpStream>,
    target: ResolvedTarget,
    flow_id: u64,
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
    started: std::time::Instant,
    client_exe: Option<String>,
) -> std::io::Result<()> {
    let authority = target.authority;
    let mut tunnel = match dialer
        .dial_for_process(authority.clone(), flow_id, client_exe)
        .await
    {
        Ok(tunnel) => tunnel,
        Err(error) => {
            tod_core::log::warn_at(
                tod_core::log::Layer::Session,
                format!("flow={flow_id} HTTP CONNECT target={authority} failed: {error}"),
            );
            reject(
                &mut reader,
                "502 Bad Gateway",
                "the upstream connection could not be opened",
            )
            .await?;
            return Ok(());
        }
    };

    reader
        .get_mut()
        .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
        .await?;

    let _connection = stats.connection();
    let buffered = reader.buffer().to_vec();
    let mut client = reader.into_inner();
    if !buffered.is_empty() {
        write_counted(&mut tunnel, &buffered, &stats).await?;
    }
    let copied = crate::stats::copy_bidirectional_counted(&mut client, &mut tunnel, &stats).await;
    if let Ok((to_target, from_target)) = copied {
        tod_core::log::debug_at(
            tod_core::log::Layer::Transport,
            format!(
                "flow={flow_id} HTTP CONNECT target={authority} closed duration_ms={} to_target={to_target} from_target={from_target}",
                started.elapsed().as_millis()
            ),
        );
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn handle_plain_http(
    mut reader: BufReader<tokio::net::TcpStream>,
    head: RequestHead,
    target: ResolvedTarget,
    framing: BodyFraming,
    flow_id: u64,
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
    started: std::time::Instant,
    client_exe: Option<String>,
) -> std::io::Result<()> {
    // SPD-W-07: sequential requests on one client connection reuse the
    // tunnel (and the client socket) when both sides keep the connection
    // alive and the response framing is known â€” previously every plain
    // HTTP request paid Connection: close + a fresh MASQUE CONNECT.
    // Any framing surprise (close-delimited body, Connection: close,
    // origin EOF) ends the loop after that response, exactly as before.
    let _connection = stats.connection();
    let mut tunnel: Option<BufReader<crate::engine::AnyStream>> = None;
    let mut tunnel_authority = String::new();
    let mut cur_head = head;
    let mut cur_target = target;
    let mut cur_framing = framing;
    let mut served: u64 = 0;

    loop {
        let authority = cur_target.authority.clone();
        if tunnel.is_none() || tunnel_authority != authority {
            drop(tunnel.take());
            match dialer
                .dial_for_process(authority.clone(), flow_id, client_exe.clone())
                .await
            {
                Ok(t) => {
                    tunnel = Some(BufReader::new(t));
                    tunnel_authority = authority.clone();
                }
                Err(error) => {
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Session,
                        format!("flow={flow_id} HTTP proxy target={authority} failed: {error}"),
                    );
                    reject(
                        &mut reader,
                        "502 Bad Gateway",
                        "the upstream connection could not be opened",
                    )
                    .await?;
                    return Ok(());
                }
            }
        }
        let tun = tunnel.as_mut().expect("tunnel just dialled");
        let client_ka = request_keep_alive(&cur_head);
        let forward_head = build_forward_head(&cur_head, &cur_target, cur_framing, client_ka);
        if write_counted_dir(
            tun.get_mut(),
            forward_head.as_bytes(),
            &stats,
            ByteDirection::Up,
        )
        .await
        .is_err()
        {
            break;
        }
        let body_err = match cur_framing {
            BodyFraming::None => Ok(()),
            BodyFraming::ContentLength(length) => {
                relay_fixed_body(
                    &mut reader,
                    tun.get_mut(),
                    length,
                    &stats,
                    ByteDirection::Up,
                )
                .await
            }
            BodyFraming::Chunked => {
                relay_chunked_body(&mut reader, tun.get_mut(), &stats, ByteDirection::Up).await
            }
        };
        if body_err.is_err() {
            break;
        }

        // Response: parse the head so the body boundary (and therefore
        // tunnel reuse) is known instead of copying blindly to EOF.
        let resp = match read_response_head(tun).await {
            Ok(Some(resp)) => resp,
            Ok(None) => break,
            Err(e) => {
                tod_core::log::debug_at(
                    tod_core::log::Layer::Transport,
                    format!("flow={flow_id} HTTP response head read stopped: {e}"),
                );
                break;
            }
        };
        let (raw_head, status, resp_headers) = resp;
        if write_counted_dir(reader.get_mut(), &raw_head, &stats, ByteDirection::Down)
            .await
            .is_err()
        {
            break;
        }
        served += 1;

        enum RespBody {
            None,
            Len(u64),
            Chunked,
            Close,
        }
        let no_body = cur_head.method == "HEAD"
            || ((100..200).contains(&status) && status != 101)
            || status == 204
            || status == 304;
        let resp_body = if no_body {
            RespBody::None
        } else {
            match body_framing(&resp_headers) {
                Ok(BodyFraming::ContentLength(len)) => RespBody::Len(len),
                Ok(BodyFraming::Chunked) => RespBody::Chunked,
                // No length framing (or an ambiguous head): the body runs
                // to EOF, so this tunnel cannot be reused afterwards.
                _ => RespBody::Close,
            }
        };
        let close_delimited = matches!(resp_body, RespBody::Close);
        let relay_err = match resp_body {
            RespBody::None => Ok(()),
            RespBody::Len(len) => {
                relay_fixed_body(tun, reader.get_mut(), len, &stats, ByteDirection::Down).await
            }
            RespBody::Chunked => {
                relay_chunked_body(tun, reader.get_mut(), &stats, ByteDirection::Down).await
            }
            RespBody::Close => relay_until_eof(tun, reader.get_mut(), &stats).await,
        };
        if relay_err.is_err() {
            break;
        }

        let resp_close = connection_has_token(&resp_headers, "close");
        if !client_ka || resp_close || close_delimited || served >= 1000 {
            break;
        }

        // Next sequential request on the same client connection.
        let next_head =
            match tokio::time::timeout(HEADER_TIMEOUT, read_request_head(&mut reader)).await {
                Ok(Ok(h)) => h,
                Ok(Err(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Ok(Err(_)) => {
                    let _ = reject(&mut reader, "400 Bad Request", "malformed HTTP request").await;
                    break;
                }
                Err(_) => break,
            };
        if next_head.method == "CONNECT" {
            break;
        }
        let mut wants_continue = false;
        let mut expect_ok = true;
        for header in &next_head.headers {
            if header.name.eq_ignore_ascii_case("expect") {
                if header.value.eq_ignore_ascii_case("100-continue") {
                    wants_continue = true;
                } else {
                    expect_ok = false;
                }
            }
        }
        if !expect_ok {
            let _ = reject(
                &mut reader,
                "417 Expectation Failed",
                "the requested expectation is not supported",
            )
            .await;
            break;
        }
        let next_framing = match body_framing(&next_head.headers) {
            Ok(f) => f,
            Err(message) => {
                let _ = reject(&mut reader, "400 Bad Request", message).await;
                break;
            }
        };
        let next_target = match resolve_target(&next_head) {
            Ok(t) => t,
            Err(message) => {
                let _ = reject(&mut reader, "400 Bad Request", message).await;
                break;
            }
        };
        if crate::bypass::is_private_destination(&next_target.authority) {
            let _ = reject(
                &mut reader,
                "403 Forbidden",
                "private destinations are not carried by the tunnel",
            )
            .await;
            break;
        }
        if wants_continue
            && next_framing != BodyFraming::None
            && reader
                .get_mut()
                .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
                .await
                .is_err()
        {
            break;
        }
        cur_head = next_head;
        cur_target = next_target;
        cur_framing = next_framing;
    }

    tod_core::log::debug_at(
        tod_core::log::Layer::Transport,
        format!(
            "flow={flow_id} HTTP requests target={} closed duration_ms={} requests_served={served}",
            tunnel_authority,
            started.elapsed().as_millis()
        ),
    );
    Ok(())
}

/// True when the client wants the connection kept alive for a next request
/// (HTTP/1.1 default unless `Connection: close`; HTTP/1.0 only with an
/// explicit `Connection: keep-alive` token).
fn request_keep_alive(head: &RequestHead) -> bool {
    if head.version == "HTTP/1.0" {
        connection_has_token(&head.headers, "keep-alive")
    } else {
        !connection_has_token(&head.headers, "close")
    }
}

fn connection_has_token(headers: &[Header], token: &str) -> bool {
    headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("connection"))
        .flat_map(|h| h.value.split(','))
        .any(|t| t.trim().eq_ignore_ascii_case(token))
}

/// Reads a response head (status line + headers) from the tunnel,
/// returning the verbatim bytes to forward, the status code, and the
/// parsed headers. `Ok(None)` is a clean EOF before any byte.
async fn read_response_head<R>(
    reader: &mut R,
) -> std::io::Result<Option<(Vec<u8>, u16, Vec<Header>)>>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    let mut raw: Vec<u8> = Vec::new();
    let line = match tokio::time::timeout(
        RESPONSE_IDLE_TIMEOUT,
        read_bounded_line(reader, MAX_HEADER_LINE),
    )
    .await
    {
        Ok(Ok(Some(line))) => line,
        Ok(Ok(None)) => return Ok(None),
        Ok(Err(e)) => return Err(e),
        Err(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "response head timed out",
            ));
        }
    };
    let status = {
        let text = std::str::from_utf8(&line).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid status line")
        })?;
        let mut parts = text.split_ascii_whitespace();
        let _version = parts.next();
        let code = parts.next().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "missing status code")
        })?;
        code.parse::<u16>().map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid status code")
        })?
    };
    raw.extend_from_slice(&line);
    let mut headers = Vec::new();
    let mut total = line.len();
    loop {
        let raw_line = tokio::time::timeout(
            RESPONSE_IDLE_TIMEOUT,
            read_bounded_line(reader, MAX_HEADER_LINE),
        )
        .await
        .map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::TimedOut, "response headers timed out")
        })??
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "truncated response headers",
            )
        })?;
        total = total.saturating_add(raw_line.len());
        if total > MAX_HEADER_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "response headers too large",
            ));
        }
        raw.extend_from_slice(&raw_line);
        if raw_line == b"\r\n" || raw_line == b"\n" {
            break;
        }
        let text = std::str::from_utf8(&raw_line)
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid header"))?
            .trim_end_matches(['\r', '\n']);
        let (name, value) = text.split_once(':').ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid header")
        })?;
        let name = name.trim();
        if !is_token(name) || has_ctl(value.as_bytes()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "invalid response header",
            ));
        }
        headers.push(Header {
            name: name.to_string(),
            value: value.trim_matches([' ', '\t']).to_string(),
        });
        if headers.len() > MAX_HEADERS {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "too many response headers",
            ));
        }
    }
    Ok(Some((raw, status, headers)))
}

/// Close-delimited response copy (origin ends the body by closing): per-read
/// idle timeout, counted downstream, ends at EOF.
async fn relay_until_eof<R, W>(reader: &mut R, writer: &mut W, stats: &Stats) -> std::io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let mut buffer = vec![0u8; COPY_BUFFER];
    loop {
        match tokio::time::timeout(RESPONSE_IDLE_TIMEOUT, reader.read(&mut buffer)).await {
            Ok(Ok(0)) => return Ok(()),
            Ok(Ok(n)) => {
                write_counted_dir(writer, &buffer[..n], stats, ByteDirection::Down).await?;
            }
            Ok(Err(e)) => return Err(e),
            Err(_) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "response idle timeout",
                ));
            }
        }
    }
}

async fn reject(
    reader: &mut BufReader<tokio::net::TcpStream>,
    status: &str,
    message: &str,
) -> std::io::Result<()> {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{message}",
        message.len()
    );
    let socket = reader.get_mut();
    let _ = socket.write_all(response.as_bytes()).await;
    let _ = socket.shutdown().await;
    Ok(())
}

/// Read one CRLF-terminated line without allowing an accidental unbounded
/// allocation. `read_line` buffers the entire line before the caller can
/// enforce its limit, so a client could otherwise force arbitrary memory use
/// with one unterminated header.
async fn read_bounded_line<R>(reader: &mut R, max: usize) -> std::io::Result<Option<Vec<u8>>>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    let mut line = Vec::new();
    loop {
        let (taken, found) = {
            let available = reader.fill_buf().await?;
            if available.is_empty() {
                if line.is_empty() {
                    return Ok(None);
                }
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "unterminated HTTP line",
                ));
            }
            let end = available.iter().position(|byte| *byte == b'\n');
            let taken = end.map_or(available.len(), |position| position + 1);
            if line.len().saturating_add(taken) > max {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "HTTP line too long",
                ));
            }
            line.extend_from_slice(&available[..taken]);
            (taken, end.is_some())
        };
        reader.consume(taken);
        if found {
            return Ok(Some(line));
        }
    }
}

async fn read_request_head<R>(reader: &mut R) -> std::io::Result<RequestHead>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    let line = read_bounded_line(reader, MAX_HEADER_LINE)
        .await?
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "empty request"))?;
    let line = std::str::from_utf8(&line)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid request line"))?
        .trim_end_matches(['\r', '\n']);
    let mut parts = line.split_ascii_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing method"))?;
    let target = parts
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing target"))?;
    let version = parts
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "missing version"))?;
    if parts.next().is_some() || !is_token(method) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid request line",
        ));
    }
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unsupported HTTP version",
        ));
    }

    let mut headers = Vec::new();
    let mut total = line.len();
    loop {
        // The count is checked after a header is parsed (below), not before
        // reading the next line: checking here rejected a request with
        // exactly MAX_HEADERS headers before its terminating blank line.
        let raw = read_bounded_line(reader, MAX_HEADER_LINE)
            .await?
            .ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "truncated headers")
            })?;
        total = total.saturating_add(raw.len());
        if total > MAX_HEADER_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "HTTP headers too large",
            ));
        }
        if raw == b"\r\n" || raw == b"\n" {
            break;
        }
        if raw
            .first()
            .is_some_and(|byte| *byte == b' ' || *byte == b'\t')
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "obsolete header folding is not supported",
            ));
        }
        let text = std::str::from_utf8(&raw)
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid header"))?
            .trim_end_matches(['\r', '\n']);
        let (name, value) = text.split_once(':').ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid header")
        })?;
        let name = name.trim();
        if !is_token(name) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "invalid header name",
            ));
        }
        // Lines are split on LF only, so a bare CR inside a value would
        // survive trimming and be forwarded verbatim â€” becoming a second
        // header line at the origin, past this proxy's hop-by-hop and
        // Content-Length sanitization. Reject control bytes (except HTAB,
        // the legal whitespace) anywhere in the value.
        if has_ctl(value.as_bytes()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "control character in header value",
            ));
        }
        headers.push(Header {
            name: name.to_string(),
            value: value.trim_matches([' ', '\t']).to_string(),
        });
        if headers.len() > MAX_HEADERS {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "too many HTTP headers",
            ));
        }
    }

    Ok(RequestHead {
        method: method.to_ascii_uppercase(),
        target: target.to_string(),
        version: version.to_string(),
        headers,
    })
}

/// True when the bytes contain a control character other than HTAB. A
/// trailing CRLF/LF is stripped by callers first where applicable.
fn has_ctl(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .any(|byte| (*byte < 0x20 && *byte != b'\t') || *byte == 0x7f)
}

fn is_token(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            matches!(
                byte,
                b'!' | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'-'
                    | b'.'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'|'
                    | b'~'
                    | b'0'..=b'9'
                    | b'A'..=b'Z'
                    | b'a'..=b'z'
            )
        })
}

fn host_header(headers: &[Header]) -> Result<Option<String>, &'static str> {
    let mut host = None;
    for header in headers {
        if !header.name.eq_ignore_ascii_case("host") {
            continue;
        }
        if host.is_some() {
            return Err("multiple Host headers");
        }
        host = Some(header.value.clone());
    }
    Ok(host)
}

fn canonical_authority(raw: &str, default_port: u16) -> Result<String, &'static str> {
    let (host, port) = crate::bypass::split_authority(raw, default_port)
        .ok_or("invalid or ambiguous destination authority")?;
    if host.contains(':') {
        Ok(format!("[{host}]:{port}"))
    } else {
        Ok(format!("{host}:{port}"))
    }
}

fn resolve_target(head: &RequestHead) -> Result<ResolvedTarget, &'static str> {
    let host = host_header(&head.headers)?;
    if head.method == "CONNECT" {
        if head.target.contains('/') || head.target.contains('?') || head.target.contains('#') {
            return Err("invalid CONNECT target");
        }
        let authority = canonical_authority(&head.target, 443)?;
        if let Some(host) = host {
            if canonical_authority(&host, 443)? != authority {
                return Err("Host header does not match the CONNECT target");
            }
        }
        return Ok(ResolvedTarget {
            authority,
            path: String::new(),
        });
    }

    if head.target.starts_with('/') {
        let host = host.ok_or("origin-form requests require a Host header")?;
        return Ok(ResolvedTarget {
            authority: canonical_authority(&host, 80)?,
            path: head.target.clone(),
        });
    }

    let uri: http::Uri = head.target.parse().map_err(|_| "invalid request target")?;
    match uri.scheme_str() {
        Some("http") => {}
        Some("https") => return Err("absolute https targets are not supported"),
        Some(_) => return Err("unsupported request scheme"),
        None => return Err("unsupported request target"),
    }
    let raw_authority = uri
        .authority()
        .ok_or("absolute request target has no authority")?
        .as_str();
    if raw_authority.contains('@') {
        return Err("URI userinfo is not accepted");
    }
    let authority = canonical_authority(raw_authority, 80)?;
    if let Some(host) = host {
        if canonical_authority(&host, 80)? != authority {
            return Err("Host header does not match the request target");
        }
    }
    let path = uri
        .path_and_query()
        .map(|path| path.as_str().to_string())
        .unwrap_or_else(|| "/".to_string());
    Ok(ResolvedTarget { authority, path })
}

fn body_framing(headers: &[Header]) -> Result<BodyFraming, &'static str> {
    let mut content_length: Option<u64> = None;
    let mut transfer_encoding: Option<String> = None;
    for header in headers {
        match header.name.to_ascii_lowercase().as_str() {
            "content-length" => {
                if content_length.is_some() {
                    return Err("multiple Content-Length headers are ambiguous");
                }
                let value = header.value.trim();
                if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err("invalid Content-Length");
                }
                content_length = Some(value.parse().map_err(|_| "invalid Content-Length")?);
            }
            "transfer-encoding" => {
                if transfer_encoding.is_some() {
                    return Err("multiple Transfer-Encoding headers are ambiguous");
                }
                transfer_encoding = Some(header.value.trim().to_string());
            }
            _ => {}
        }
    }

    if transfer_encoding.is_some() && content_length.is_some() {
        return Err("Content-Length and Transfer-Encoding cannot be combined");
    }
    if let Some(encoding) = transfer_encoding {
        if encoding.eq_ignore_ascii_case("chunked") {
            return Ok(BodyFraming::Chunked);
        }
        return Err("unsupported Transfer-Encoding");
    }
    Ok(match content_length {
        Some(length) => BodyFraming::ContentLength(length),
        None => BodyFraming::None,
    })
}

fn build_forward_head(
    head: &RequestHead,
    target: &ResolvedTarget,
    framing: BodyFraming,
    keep_alive: bool,
) -> String {
    let connection_tokens: Vec<String> = head
        .headers
        .iter()
        .filter(|header| {
            header.name.eq_ignore_ascii_case("connection")
                || header.name.eq_ignore_ascii_case("proxy-connection")
        })
        .flat_map(|header| header.value.split(','))
        .map(|token| token.trim().to_ascii_lowercase())
        .filter(|token| !token.is_empty())
        .collect();

    let mut out = format!("{} {} {}\r\n", head.method, target.path, head.version);
    out.push_str("Host: ");
    out.push_str(&target.authority);
    out.push_str("\r\n");
    for header in &head.headers {
        let name = header.name.to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "host"
                | "content-length"
                | "transfer-encoding"
                | "expect"
                | "connection"
                | "proxy-connection"
                | "keep-alive"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "te"
                | "trailer"
                | "upgrade"
        ) {
            continue;
        }
        if connection_tokens.contains(&name) {
            continue;
        }
        out.push_str(&header.name);
        out.push_str(": ");
        out.push_str(&header.value);
        out.push_str("\r\n");
    }
    match framing {
        BodyFraming::None => {}
        BodyFraming::ContentLength(length) => {
            out.push_str(&format!("Content-Length: {length}\r\n"));
        }
        BodyFraming::Chunked => out.push_str("Transfer-Encoding: chunked\r\n"),
    }
    // SPD-W-07: keep-alive only when the client asked for it and the
    // caller will relay a framed response it can reuse the tunnel after.
    out.push_str(if keep_alive {
        "Connection: keep-alive\r\n\r\n"
    } else {
        "Connection: close\r\n\r\n"
    });
    out
}

async fn write_counted<W>(writer: &mut W, data: &[u8], stats: &Stats) -> std::io::Result<()>
where
    W: tokio::io::AsyncWrite + Unpin + ?Sized,
{
    write_counted_dir(writer, data, stats, ByteDirection::Up).await
}

/// SPD-W-07: direction-aware counted write (response relay counts Down).
async fn write_counted_dir<W>(
    writer: &mut W,
    data: &[u8],
    stats: &Stats,
    dir: ByteDirection,
) -> std::io::Result<()>
where
    W: tokio::io::AsyncWrite + Unpin + ?Sized,
{
    tokio::time::timeout(BODY_READ_TIMEOUT, writer.write_all(data))
        .await
        .map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::TimedOut, "upstream write timed out")
        })??;
    let n = data.len().min(i64::MAX as usize) as i64;
    match dir {
        ByteDirection::Up => stats.add_up(n),
        ByteDirection::Down => stats.add_down(n),
    }
    Ok(())
}

async fn relay_fixed_body<R, W>(
    reader: &mut R,
    writer: &mut W,
    mut remaining: u64,
    stats: &Stats,
    dir: ByteDirection,
) -> std::io::Result<()>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + ?Sized,
{
    let mut buffer = vec![0u8; COPY_BUFFER];
    while remaining > 0 {
        let wanted = remaining.min(buffer.len() as u64) as usize;
        let read = tokio::time::timeout(BODY_READ_TIMEOUT, reader.read(&mut buffer[..wanted]))
            .await
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "request body timed out")
            })??;
        if read == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "request body ended early",
            ));
        }
        write_counted_dir(writer, &buffer[..read], stats, dir).await?;
        remaining -= read as u64;
    }
    Ok(())
}

async fn relay_chunked_body<R, W>(
    reader: &mut R,
    writer: &mut W,
    stats: &Stats,
    dir: ByteDirection,
) -> std::io::Result<()>
where
    R: tokio::io::AsyncBufRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin + ?Sized,
{
    let mut buffer = vec![0u8; COPY_BUFFER];
    loop {
        // Chunk-size and trailer lines get the same read budget as chunk
        // data: without it a client stalling before the CRLF would hold
        // the dialled upstream tunnel indefinitely.
        let line =
            tokio::time::timeout(BODY_READ_TIMEOUT, read_bounded_line(reader, MAX_CHUNK_LINE))
                .await
                .map_err(|_| {
                    std::io::Error::new(std::io::ErrorKind::TimedOut, "chunk-size line timed out")
                })??
                .ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "truncated chunked body")
                })?;
        let size = parse_chunk_size(&line)?;
        write_counted_dir(writer, &line, stats, dir).await?;
        if size == 0 {
            let mut trailer_bytes = 0usize;
            loop {
                let trailer = tokio::time::timeout(
                    BODY_READ_TIMEOUT,
                    read_bounded_line(reader, MAX_HEADER_LINE),
                )
                .await
                .map_err(|_| {
                    std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        "chunk trailer line timed out",
                    )
                })??
                .ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "truncated chunked trailers",
                    )
                })?;
                // Trailers are forwarded verbatim; a bare CR inside one
                // would inject a header line at the origin.
                let content = trailer
                    .strip_suffix(b"\r\n")
                    .or_else(|| trailer.strip_suffix(b"\n"))
                    .unwrap_or(&trailer);
                if has_ctl(content) {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "control character in chunk trailer",
                    ));
                }
                trailer_bytes = trailer_bytes.saturating_add(trailer.len());
                if trailer_bytes > MAX_TRAILER_BYTES {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "chunked trailers too large",
                    ));
                }
                write_counted_dir(writer, &trailer, stats, dir).await?;
                if trailer == b"\r\n" || trailer == b"\n" {
                    break;
                }
            }
            return Ok(());
        }

        let mut remaining = size;
        while remaining > 0 {
            let wanted = remaining.min(buffer.len() as u64) as usize;
            let read = tokio::time::timeout(BODY_READ_TIMEOUT, reader.read(&mut buffer[..wanted]))
                .await
                .map_err(|_| {
                    std::io::Error::new(std::io::ErrorKind::TimedOut, "chunk data timed out")
                })??;
            if read == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "chunk ended early",
                ));
            }
            write_counted_dir(writer, &buffer[..read], stats, dir).await?;
            remaining -= read as u64;
        }

        let mut terminator = [0u8; 2];
        tokio::time::timeout(BODY_READ_TIMEOUT, reader.read_exact(&mut terminator))
            .await
            .map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::TimedOut, "chunk terminator timed out")
            })??;
        if terminator != *b"\r\n" {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "chunk does not end with CRLF",
            ));
        }
        write_counted_dir(writer, &terminator, stats, dir).await?;
    }
}

fn parse_chunk_size(line: &[u8]) -> std::io::Result<u64> {
    let text = std::str::from_utf8(line)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid chunk size"))?;
    let text = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "chunk size is not CRLF terminated",
            )
        })?;
    let size = text.split(';').next().unwrap_or("").trim();
    if size.is_empty() || size.len() > 16 || !size.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid chunk size",
        ));
    }
    u64::from_str_radix(size, 16)
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid chunk size"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(method: &str, target: &str, headers: &[(&str, &str)]) -> RequestHead {
        RequestHead {
            method: method.to_string(),
            target: target.to_string(),
            version: "HTTP/1.1".to_string(),
            headers: headers
                .iter()
                .map(|(name, value)| Header {
                    name: (*name).to_string(),
                    value: (*value).to_string(),
                })
                .collect(),
        }
    }

    #[test]
    fn absolute_target_rejects_userinfo_and_canonicalizes_ipv6() {
        let userinfo = head(
            "GET",
            "http://user:password@example.com/",
            &[("Host", "example.com")],
        );
        assert!(resolve_target(&userinfo).is_err());

        let ipv6 = head("GET", "http://[2001:db8::1]:8080/a", &[]);
        let target = resolve_target(&ipv6).unwrap();
        assert_eq!(target.authority, "[2001:db8::1]:8080");
        assert_eq!(target.path, "/a");
    }

    #[test]
    fn absolute_https_is_rejected() {
        let request = head("GET", "https://example.com/", &[]);
        assert!(resolve_target(&request).is_err());
    }

    #[test]
    fn mismatched_host_header_is_rejected() {
        let request = head(
            "GET",
            "http://example.com/path",
            &[("Host", "attacker.example")],
        );
        assert!(resolve_target(&request).is_err());
    }

    #[test]
    fn framing_rejects_ambiguity() {
        let conflicting = vec![
            Header {
                name: "content-length".into(),
                value: "4".into(),
            },
            Header {
                name: "transfer-encoding".into(),
                value: "chunked".into(),
            },
        ];
        assert!(body_framing(&conflicting).is_err());

        let duplicate = vec![
            Header {
                name: "content-length".into(),
                value: "4".into(),
            },
            Header {
                name: "content-length".into(),
                value: "4".into(),
            },
        ];
        assert!(body_framing(&duplicate).is_err());

        let chunked = vec![Header {
            name: "transfer-encoding".into(),
            value: "chunked".into(),
        }];
        assert_eq!(body_framing(&chunked).unwrap(), BodyFraming::Chunked);

        let length = vec![Header {
            name: "content-length".into(),
            value: "42".into(),
        }];
        assert_eq!(
            body_framing(&length).unwrap(),
            BodyFraming::ContentLength(42)
        );
    }

    #[test]
    fn forward_head_preserves_end_to_end_headers_and_framing() {
        let request = head(
            "POST",
            "http://example.com/upload",
            &[
                ("Host", "example.com"),
                ("Authorization", "Bearer secret"),
                ("Cookie", "a=b"),
                ("Content-Type", "text/plain"),
                ("Content-Length", "5"),
                ("Connection", "x-remove"),
                ("X-Remove", "gone"),
                ("Proxy-Authorization", "Basic c2VjcmV0"),
            ],
        );
        let target = resolve_target(&request).unwrap();
        let framing = body_framing(&request.headers).unwrap();
        let forwarded = build_forward_head(&request, &target, framing, false);
        assert!(forwarded.starts_with("POST /upload HTTP/1.1\r\nHost: example.com:80\r\n"));
        assert!(forwarded.contains("Authorization: Bearer secret\r\n"));
        assert!(forwarded.contains("Cookie: a=b\r\n"));
        assert!(forwarded.contains("Content-Type: text/plain\r\n"));
        assert!(forwarded.contains("Content-Length: 5\r\n"));
        assert!(forwarded.contains("Connection: close\r\n"));
        // SPD-W-07: keep-alive forwarding swaps the hop header, never both.
        let reused = build_forward_head(&request, &target, framing, true);
        assert!(reused.contains("Connection: keep-alive\r\n"));
        assert!(!reused.contains("Connection: close\r\n"));
        assert!(!forwarded.contains("X-Remove"));
        assert!(!forwarded.contains("Proxy-Authorization"));
    }

    #[test]
    fn chunk_sizes_are_validated() {
        assert_eq!(parse_chunk_size(b"a;ext=1\r\n").unwrap(), 10);
        assert_eq!(parse_chunk_size(b"0\r\n").unwrap(), 0);
        assert!(parse_chunk_size(b"\r\n").is_err());
        assert!(parse_chunk_size(b"xyz\r\n").is_err());
        assert!(parse_chunk_size(b"5").is_err());
        // CQ-W-09: 16 hex digits is the widest accepted size and parses
        // exactly (never wraps); 17 digits is rejected outright.
        assert_eq!(parse_chunk_size(b"ffffffffffffffff\r\n").unwrap(), u64::MAX);
        assert!(parse_chunk_size(b"fffffffffffffffff\r\n").is_err());
    }

    #[test]
    fn content_length_overflow_is_rejected_not_wrapped() {
        // CQ-W-09: a Content-Length beyond u64 must error cleanly instead
        // of wrapping to a small relay bound.
        let huge = vec![Header {
            name: "content-length".into(),
            value: "18446744073709551616".into(), // u64::MAX + 1
        }];
        assert!(body_framing(&huge).is_err());
        let max = vec![Header {
            name: "content-length".into(),
            value: "18446744073709551615".into(),
        }];
        assert_eq!(
            body_framing(&max).unwrap(),
            BodyFraming::ContentLength(u64::MAX)
        );
    }

    #[tokio::test]
    async fn response_head_parses_status_headers_and_eof() {
        // SPD-W-07: framed response heads parse (status/headers/raw), and a
        // clean EOF before any byte is None (origin closed the tunnel).
        let mut cur = tokio::io::BufReader::new(std::io::Cursor::new(
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: keep-alive\r\n\r\nhello".to_vec(),
        ));
        let (raw, status, headers) = read_response_head(&mut cur).await.unwrap().unwrap();
        assert_eq!(status, 200);
        assert!(raw.starts_with(b"HTTP/1.1 200 OK\r\n"));
        assert!(raw.ends_with(b"\r\n\r\n"));
        assert_eq!(
            body_framing(&headers).unwrap(),
            BodyFraming::ContentLength(5)
        );
        assert!(!connection_has_token(&headers, "close"));

        let mut empty = tokio::io::BufReader::new(std::io::Cursor::new(Vec::<u8>::new()));
        assert!(read_response_head(&mut empty).await.unwrap().is_none());

        let mut bad = tokio::io::BufReader::new(std::io::Cursor::new(b"garbage\r\n\r\n".to_vec()));
        assert!(read_response_head(&mut bad).await.is_err());
    }

    #[test]
    fn keep_alive_predicates_follow_http_defaults() {
        // SPD-W-07: HTTP/1.1 defaults keep-alive, HTTP/1.0 defaults close;
        // explicit Connection tokens win either way.
        let mk = |version: &str, conn: Option<&str>| RequestHead {
            method: "GET".into(),
            target: "/".into(),
            version: version.into(),
            headers: match conn {
                Some(c) => vec![Header {
                    name: "connection".into(),
                    value: c.into(),
                }],
                None => vec![],
            },
        };
        assert!(request_keep_alive(&mk("HTTP/1.1", None)));
        assert!(!request_keep_alive(&mk("HTTP/1.1", Some("close"))));
        assert!(!request_keep_alive(&mk("HTTP/1.0", None)));
        assert!(request_keep_alive(&mk("HTTP/1.0", Some("keep-alive"))));
        assert!(!request_keep_alive(&mk("HTTP/1.0", Some("close"))));
    }

    #[tokio::test]
    async fn request_head_leaves_pipelined_bytes_buffered() {
        use tokio::io::AsyncReadExt;

        let (mut client, server) = tokio::io::duplex(256);
        let first = b"POST http://example.com/upload HTTP/1.1\r\nHost: example.com\r\nContent-Length: 5\r\n\r\n";
        let second = b"GET http://example.com/second HTTP/1.1\r\n\r\n";
        client.write_all(first).await.unwrap();
        client.write_all(b"hello").await.unwrap();
        client.write_all(second).await.unwrap();
        drop(client);

        let mut reader = BufReader::new(server);
        let head = read_request_head(&mut reader).await.unwrap();
        assert_eq!(head.method, "POST");
        assert_eq!(
            body_framing(&head.headers).unwrap(),
            BodyFraming::ContentLength(5)
        );

        let mut body = [0u8; 5];
        reader.read_exact(&mut body).await.unwrap();
        assert_eq!(&body, b"hello");
        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).await.unwrap();
        assert_eq!(rest, second);
    }

    #[tokio::test]
    async fn fixed_body_relay_never_consumes_the_next_request() {
        use tokio::io::AsyncReadExt;

        let (mut client, server) = tokio::io::duplex(256);
        let (mut upstream, mut upstream_peer) = tokio::io::duplex(256);
        client
            .write_all(b"helloGET /second HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        drop(client);
        let mut reader = BufReader::new(server);
        let stats = Stats::new();

        relay_fixed_body(&mut reader, &mut upstream, 5, &stats, ByteDirection::Up)
            .await
            .unwrap();
        drop(upstream);

        let mut received = Vec::new();
        upstream_peer.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, b"hello");
        assert_eq!(stats.snapshot().2, 5);

        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).await.unwrap();
        assert_eq!(rest, b"GET /second HTTP/1.1\r\n\r\n");
    }

    #[tokio::test]
    async fn chunked_body_relay_preserves_framing_and_stops_after_terminator() {
        use tokio::io::AsyncReadExt;

        let (mut client, server) = tokio::io::duplex(256);
        let (mut upstream, mut upstream_peer) = tokio::io::duplex(256);
        client
            .write_all(b"5\r\nhello\r\n0\r\n\r\nGET /second HTTP/1.1\r\n\r\n")
            .await
            .unwrap();
        drop(client);
        let mut reader = BufReader::new(server);
        let stats = Stats::new();

        relay_chunked_body(&mut reader, &mut upstream, &stats, ByteDirection::Up)
            .await
            .unwrap();
        drop(upstream);

        let mut received = Vec::new();
        upstream_peer.read_to_end(&mut received).await.unwrap();
        assert_eq!(received, b"5\r\nhello\r\n0\r\n\r\n");

        let mut rest = Vec::new();
        reader.read_to_end(&mut rest).await.unwrap();
        assert_eq!(rest, b"GET /second HTTP/1.1\r\n\r\n");
    }
}
