use std::pin::Pin;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite};

pub struct Stats {
    pub active_conns: AtomicI64,
    pub total_conns: AtomicI64,
    pub bytes_up: AtomicI64,
    pub bytes_down: AtomicI64,
}

impl Default for Stats {
    fn default() -> Self {
        Self::new()
    }
}

impl Stats {
    pub fn new() -> Self {
        Self {
            active_conns: AtomicI64::new(0),
            total_conns: AtomicI64::new(0),
            bytes_up: AtomicI64::new(0),
            bytes_down: AtomicI64::new(0),
        }
    }

    /// Track one open connection. The guard closes the accounting entry on
    /// every path, including a failed first write or a cancelled task.
    pub fn connection(self: &Arc<Self>) -> ConnectionGuard {
        self.conn_opened();
        ConnectionGuard {
            stats: self.clone(),
        }
    }

    pub fn add_up(&self, n: i64) {
        self.bytes_up.fetch_add(n, Ordering::Relaxed);
    }
    pub fn add_down(&self, n: i64) {
        self.bytes_down.fetch_add(n, Ordering::Relaxed);
    }
    pub fn conn_opened(&self) {
        self.active_conns.fetch_add(1, Ordering::Relaxed);
        self.total_conns.fetch_add(1, Ordering::Relaxed);
    }
    pub fn conn_closed(&self) {
        // A task may finish after a session reset. Never expose a negative
        // active-connection count while the next session is starting.
        let _ = self
            .active_conns
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                Some((value - 1).max(0))
            });
    }

    pub fn snapshot(&self) -> (i64, i64, i64, i64) {
        (
            self.active_conns.load(Ordering::Relaxed),
            self.total_conns.load(Ordering::Relaxed),
            self.bytes_up.load(Ordering::Relaxed),
            self.bytes_down.load(Ordering::Relaxed),
        )
    }

    pub fn reset(&self) {
        self.active_conns.store(0, Ordering::Relaxed);
        self.total_conns.store(0, Ordering::Relaxed);
        self.bytes_up.store(0, Ordering::Relaxed);
        self.bytes_down.store(0, Ordering::Relaxed);
    }
}

/// Decrements the active-connection count exactly once, even when a handler
/// returns early or is cancelled.
pub struct ConnectionGuard {
    stats: Arc<Stats>,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.stats.conn_closed();
    }
}

/// The direction in which bytes are counted.
#[derive(Clone, Copy)]
pub(crate) enum ByteDirection {
    Up,
    Down,
}

/// A writer that updates the live byte counter after every successful write.
///
/// Counting at the destination is important: bytes read from the source but
/// lost because the destination write failed were not transferred and must not
/// appear in the Home totals.
pub(crate) struct CountingWriter<'a, W> {
    inner: W,
    stats: &'a Stats,
    direction: ByteDirection,
}

impl<'a, W> CountingWriter<'a, W> {
    pub(crate) fn new(inner: W, stats: &'a Stats, direction: ByteDirection) -> Self {
        Self {
            inner,
            stats,
            direction,
        }
    }

    fn count(&self, bytes: usize) {
        let bytes = bytes.min(i64::MAX as usize) as i64;
        match self.direction {
            ByteDirection::Up => self.stats.add_up(bytes),
            ByteDirection::Down => self.stats.add_down(bytes),
        }
    }
}

impl<W: AsyncWrite + Unpin> AsyncWrite for CountingWriter<'_, W> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_write(cx, buf) {
            Poll::Ready(Ok(written)) => {
                this.count(written);
                Poll::Ready(Ok(written))
            }
            other => other,
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}

/// Copies one direction and updates the counter as chunks are written. The
/// destination is shut down after EOF, matching the half-close behaviour of
/// [`tokio::io::copy_bidirectional`].
pub(crate) async fn copy_counted<R, W>(
    reader: &mut R,
    writer: &mut W,
    stats: &Stats,
    direction: ByteDirection,
) -> std::io::Result<u64>
where
    R: AsyncRead + Unpin + ?Sized,
    W: AsyncWrite + Unpin + ?Sized,
{
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut writer = CountingWriter::new(writer, stats, direction);
    // Buffered copy with a large buffer instead of tokio::io::copy's small
    // one: over the tunnel each read is at most one HTTP/2 DATA frame, and
    // release_capacity/WINDOW_UPDATE traffic per 8KB chunk adds noticeable
    // overhead at high RTT. Counting still happens in the writer, after
    // successful writes only.
    // 64KiB on both desktop and Android: avoids 4x extra HTTP/2 WINDOW_UPDATE
    // and lock/syscall cycles per MiB on mobile downloads (each flow pair is
    // 128KiB, negligible on modern phones).
    const COPY_BUF: usize = 64 * 1024;
    let mut buffer = vec![0u8; COPY_BUF];
    let mut total: u64 = 0;
    let result = loop {
        match reader.read(&mut buffer).await {
            Ok(0) => break Ok(total),
            Ok(n) => {
                total += n as u64;
                if let Err(e) = writer.write_all(&buffer[..n]).await {
                    break Err(e);
                }
            }
            Err(e) => break Err(e),
        }
    };
    let _ = writer.shutdown().await;
    result
}

/// A bidirectional stream whose successful writes are counted immediately.
///
/// The local side counts downloads and the remote side counts uploads because
/// `copy_bidirectional` writes local -> remote through the remote wrapper and
/// remote -> local through the local wrapper.
struct CountingStream<'a, S> {
    inner: S,
    stats: &'a Stats,
    direction: ByteDirection,
}

impl<S: AsyncRead + Unpin> AsyncRead for CountingStream<'_, S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for CountingStream<'_, S> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let this = self.get_mut();
        match Pin::new(&mut this.inner).poll_write(cx, buf) {
            Poll::Ready(Ok(written)) => {
                let bytes = written.min(i64::MAX as usize) as i64;
                match this.direction {
                    ByteDirection::Up => this.stats.add_up(bytes),
                    ByteDirection::Down => this.stats.add_down(bytes),
                }
                Poll::Ready(Ok(written))
            }
            other => other,
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}

/// Copies bytes in both directions and records them with one direction
/// convention: the first side is local (upload source) and the second side
/// is remote (download source).
///
/// Counters are updated after each successful write, so the UI can display
/// traffic while the connection is still open. The returned totals remain the
/// number of bytes copied in each direction.
pub async fn copy_bidirectional_counted<R, W>(
    local: &mut R,
    remote: &mut W,
    stats: &Stats,
) -> std::io::Result<(u64, u64)>
where
    R: AsyncRead + AsyncWrite + Unpin + ?Sized,
    W: AsyncRead + AsyncWrite + Unpin + ?Sized,
{
    let mut local = CountingStream {
        inner: local,
        stats,
        direction: ByteDirection::Down,
    };
    let mut remote = CountingStream {
        inner: remote,
        stats,
        direction: ByteDirection::Up,
    };
    const COPY_BUF: usize = if cfg!(target_os = "android") {
        16 * 1024
    } else {
        64 * 1024
    };
    tokio::io::copy_bidirectional_with_sizes(&mut local, &mut remote, COPY_BUF, COPY_BUF).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn counted_copy_uses_upload_and_download_directions() {
        let (mut local, local_peer) = tokio::io::duplex(64);
        let (mut remote, remote_peer) = tokio::io::duplex(64);
        let (mut local_read, mut local_write) = tokio::io::split(local_peer);
        let (mut remote_read, mut remote_write) = tokio::io::split(remote_peer);
        let stats = Arc::new(Stats::new());
        let copy_stats = stats.clone();

        let copy = tokio::spawn(async move {
            copy_bidirectional_counted(&mut local, &mut remote, &copy_stats)
                .await
                .unwrap()
        });
        let local_peer_task = tokio::spawn(async move {
            local_write.write_all(b"up").await.unwrap();
            local_write.shutdown().await.unwrap();
            let mut received = [0u8; 5];
            local_read.read_exact(&mut received).await.unwrap();
            assert_eq!(&received, b"down!");
        });
        let remote_peer_task = tokio::spawn(async move {
            remote_write.write_all(b"down!").await.unwrap();
            remote_write.shutdown().await.unwrap();
            let mut received = [0u8; 2];
            remote_read.read_exact(&mut received).await.unwrap();
            assert_eq!(&received, b"up");
        });

        let copied = copy.await.unwrap();
        local_peer_task.await.unwrap();
        remote_peer_task.await.unwrap();
        assert_eq!(copied, (2, 5));
        let (_, _, up, down) = stats.snapshot();
        assert_eq!((up, down), (2, 5));
    }

    #[tokio::test]
    async fn counted_copy_updates_totals_before_eof() {
        let (mut local, mut local_peer) = tokio::io::duplex(64);
        let (mut remote, mut remote_peer) = tokio::io::duplex(64);
        let stats = Arc::new(Stats::new());
        let copy_stats = stats.clone();

        let copy = tokio::spawn(async move {
            copy_bidirectional_counted(&mut local, &mut remote, &copy_stats)
                .await
                .unwrap()
        });

        local_peer.write_all(b"up").await.unwrap();
        let mut uploaded = [0u8; 2];
        remote_peer.read_exact(&mut uploaded).await.unwrap();
        assert_eq!(&uploaded, b"up");
        let (_, _, up, down) = stats.snapshot();
        assert_eq!((up, down), (2, 0));

        remote_peer.write_all(b"down").await.unwrap();
        let mut downloaded = [0u8; 4];
        local_peer.read_exact(&mut downloaded).await.unwrap();
        assert_eq!(&downloaded, b"down");
        let (_, _, up, down) = stats.snapshot();
        assert_eq!((up, down), (2, 4));

        // The connection is still open at the assertions above. Closing both
        // halves now lets the copy task finish without changing those totals.
        local_peer.shutdown().await.unwrap();
        remote_peer.shutdown().await.unwrap();
        let copied = tokio::time::timeout(std::time::Duration::from_secs(1), copy)
            .await
            .expect("copy did not finish")
            .unwrap();
        assert_eq!(copied, (2, 4));
    }
}
