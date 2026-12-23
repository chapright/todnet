use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

/// Log severity. Matches Go `engine.Level` strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Level {
    DEBUG,
    INFO,
    WARN,
    ERROR,
}

impl std::fmt::Display for Level {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Level::DEBUG => "DEBUG",
            Level::INFO => "INFO",
            Level::WARN => "WARN",
            Level::ERROR => "ERROR",
        };
        write!(f, "{s}")
    }
}

/// The protocol layer an event belongs to.
///
/// The tags are deliberately short and stable so a support log can be
/// filtered with a text editor. They describe where a failure happened in
/// the stack, not a claim that every event maps perfectly to one OSI layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// Process, operating-system and desktop-shell events.
    Platform,
    /// Link availability and adapter state.
    Physical,
    /// Frames and the virtual adapter's data link.
    DataLink,
    /// Addressing, routing, DNS and IP packets.
    Network,
    /// TCP/UDP endpoints, listeners and byte streams.
    Transport,
    /// MASQUE/CONNECT sessions and proxy-pass lifecycle.
    Session,
    /// TLS, ALPN and HTTP/2 encoding.
    Presentation,
    /// The control API, authentication and user-visible application flow.
    Application,
    /// Authentication, authorization and credential handling.
    Security,
}

impl std::fmt::Display for Layer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let tag = match self {
            Layer::Platform => "SYS",
            Layer::Physical => "L1/PHY",
            Layer::DataLink => "L2/DLL",
            Layer::Network => "L3/NET",
            Layer::Transport => "L4/TCP",
            Layer::Session => "L5/SES",
            Layer::Presentation => "L6/PRES",
            Layer::Application => "L7/APP",
            Layer::Security => "SEC",
        };
        write!(f, "{tag}")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub time: String, // RFC3339
    pub level: Level,
    pub message: String,
}

pub struct LogRecord {
    pub seq: i64,
    pub entry: LogEntry,
}

struct State {
    ring: VecDeque<LogRecord>,
    seq: i64,
    verbose: bool,
    sinks: Vec<std::sync::Arc<dyn Fn(LogEntry) + Send + Sync>>,
    file: Option<std::io::BufWriter<std::fs::File>>,
    file_path: String,
    file_error: Option<String>,
    /// RES-W-03: tracked approximate file length so rotation doesn't call
    /// `metadata()` on every single log record.
    bytes_written: u64,
    /// Records written since the last `metadata()` / periodic flush check.
    records_since_stat: u32,
}

/// CQ-A-01/CQ-W-03: poison-tolerant lock. A panic while holding the log
/// mutex must not make every later log call panic again (fatal under
/// panic="abort"); recover the guard and keep logging.
fn lock_state() -> std::sync::MutexGuard<'static, State> {
    state().lock().unwrap_or_else(|e| e.into_inner())
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| {
        Mutex::new(State {
            ring: VecDeque::new(),
            seq: 0,
            verbose: false,
            sinks: vec![],
            file: None,
            file_path: String::new(),
            file_error: None,
            bytes_written: 0,
            records_since_stat: 0,
        })
    })
}

const RING_SIZE: usize = 2_000;
const FILE_MAX: u64 = 8 << 20;
const FILE_SUFFIX: &str = ".old";
/// RES-W-03: refresh file size via `metadata()` and flush buffered INFO/DEBUG
/// lines at most once every N records (WARN/ERROR always flush immediately).
const STAT_INTERVAL: u32 = 64;

static FLOW_ID: AtomicU64 = AtomicU64::new(1);

/// Returns a process-local identifier used to correlate one flow across the
/// proxy, MASQUE and transport log lines.
pub fn next_flow_id() -> u64 {
    FLOW_ID.fetch_add(1, Ordering::Relaxed)
}

/// Open (or reopen) the rolling file log.
///
/// `app.log` is rotated to `app.log.old` before it grows beyond 8 MiB. The
/// file is flushed after every record so a crash cannot lose the events that
/// explain the crash.
pub fn enable_file_logging(path: &str) -> std::io::Result<()> {
    {
        let mut s = lock_state();
        s.file = None;
        s.file_path = path.to_string();
        s.file_error = None;
    }
    let rotation_error = rotate_file(path)
        .err()
        .map(|e| format!("rotating {path}: {e}"));
    if let Some(dir) = std::path::Path::new(path).parent() {
        if let Err(e) = std::fs::create_dir_all(dir) {
            let error = format!("creating {}: {e}", dir.display());
            lock_state().file_error = Some(error.clone());
            return Err(std::io::Error::new(e.kind(), error));
        }
    }
    let f = match open_log_file(path) {
        Ok(file) => file,
        Err(e) => {
            let error = format!("opening {path}: {e}");
            lock_state().file_error = Some(error.clone());
            return Err(std::io::Error::new(e.kind(), error));
        }
    };
    let initial_len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut s = lock_state();
    s.file = Some(std::io::BufWriter::new(f));
    s.bytes_written = initial_len;
    s.records_since_stat = 0;
    s.file_error = rotation_error;
    Ok(())
}

/// Stop persisting new records. The path remains available for diagnostics.
pub fn disable_file_logging() {
    let mut s = lock_state();
    if let Some(mut f) = s.file.take() {
        let _ = f.flush();
    }
    s.bytes_written = 0;
    s.records_since_stat = 0;
    s.file_error = None;
}

/// Enable or disable the rolling file log in one operation.
pub fn set_file_logging(enabled: bool, path: &str) -> std::io::Result<()> {
    if enabled {
        enable_file_logging(path)
    } else {
        disable_file_logging();
        Ok(())
    }
}

/// The configured file path, whether logging is currently enabled or not.
pub fn file_path() -> String {
    lock_state().file_path.clone()
}

/// Whether records are currently being persisted.
pub fn file_enabled() -> bool {
    lock_state().file.is_some()
}

/// The last file-write/open error, if any.
pub fn file_error() -> Option<String> {
    lock_state().file_error.clone()
}

fn open_log_file(path: &str) -> std::io::Result<std::fs::File> {
    // The log can contain connection metadata; on Unix/Android create it
    // owner-only (0o600) from the start, and tighten pre-existing files too.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut opts = std::fs::OpenOptions::new();
        let file = opts.create(true).append(true).mode(0o600).open(path)?;
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        Ok(file)
    }
    #[cfg(not(unix))]
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
}

fn rotate_file(path: &str) -> std::io::Result<()> {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if meta.len() <= FILE_MAX {
        return Ok(());
    }
    let old = format!("{path}{FILE_SUFFIX}");
    // Windows cannot rename over an existing file. Keep one previous
    // generation and replace it atomically enough for a diagnostic log.
    match std::fs::remove_file(&old) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    std::fs::rename(path, old)
}

static VERBOSE_FAST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_verbose(v: bool) {
    VERBOSE_FAST.store(v, std::sync::atomic::Ordering::Relaxed);
    lock_state().verbose = v;
}

pub fn is_verbose() -> bool {
    VERBOSE_FAST.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn add_sink(f: std::sync::Arc<dyn Fn(LogEntry) + Send + Sync>) {
    lock_state().sinks.push(f);
}

/// Record an event and attach its protocol-layer tag.
pub fn record(layer: Layer, level: Level, message: impl Into<String>) {
    push(level, format!("[{layer}] {}", message.into()));
}

pub fn debug_at(layer: Layer, message: impl Into<String>) {
    if !VERBOSE_FAST.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    record(layer, Level::DEBUG, message);
}

/// RES-W-03: lazy debug helper — avoids evaluating `format!(...)` when verbose
/// logging is disabled (default).
pub fn debug_at_lazy<S: Into<String>>(layer: Layer, make_message: impl FnOnce() -> S) {
    if !VERBOSE_FAST.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    record(layer, Level::DEBUG, make_message());
}

pub fn info_at(layer: Layer, message: impl Into<String>) {
    record(layer, Level::INFO, message);
}

pub fn warn_at(layer: Layer, message: impl Into<String>) {
    record(layer, Level::WARN, message);
}

pub fn error_at(layer: Layer, message: impl Into<String>) {
    record(layer, Level::ERROR, message);
}

/// Install a process-wide panic hook that records the panic in `app.log`
/// before the release profile's `panic = "abort"` ends the process.
///
/// Without this, a panic in a release build (windowed subsystem on Windows,
/// NativeActivity on Android) disappears with no diagnostic at all.
///
/// The hook must never block on the log lock: a panic raised while `push`
/// holds the (non-reentrant) mutex would deadlock the process — window up,
/// locks held, `panic = "abort"` never reached — instead of dying with a
/// log line. `catch_unwind` cannot help there (a block is not an unwind),
/// so the hook uses `try_lock` and records into the ring best-effort.
pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let payload = info.payload();
        let message = if let Some(s) = payload.downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = payload.downcast_ref::<String>() {
            s.clone()
        } else {
            "non-string panic payload".to_string()
        };
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".to_string());
        let line = format!("panic at {location}: {message}");
        // Non-blocking, but poison-tolerant: a panic that poisoned the
        // lock is exactly the one whose record must not be lost.
        let locked = match state().try_lock() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::Poisoned(e)) => Some(e.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        };
        if let Some(mut s) = locked {
            s.seq += 1;
            let seq = s.seq;
            let entry = LogEntry {
                time: chrono::Utc::now().to_rfc3339(),
                level: Level::ERROR,
                message: line.clone(),
            };
            s.ring.push_back(LogRecord {
                seq,
                entry: entry.clone(),
            });
            while s.ring.len() > RING_SIZE {
                s.ring.pop_front();
            }
            if let Some(f) = &mut s.file {
                use std::io::Write as _;
                let _ = writeln!(f, "{} {} {}", entry.time, entry.level, entry.message)
                    .and_then(|_| f.flush());
            }
            drop(s);
        }
        eprintln!("{line}");
    }));
}

fn push(level: Level, message: String) {
    if level == Level::DEBUG && !VERBOSE_FAST.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let entry = LogEntry {
        time: chrono::Utc::now().to_rfc3339(),
        level,
        message,
    };
    let mut s = lock_state();
    // Verbose gate: DEBUG only when verbose, exactly like Go.
    if level == Level::DEBUG && !s.verbose {
        return;
    }
    s.seq += 1;
    let rec = LogRecord {
        seq: s.seq,
        entry: entry.clone(),
    };
    s.ring.push_back(rec);
    while s.ring.len() > RING_SIZE {
        s.ring.pop_front();
    }
    let sinks = s.sinks.clone();
    let should_rotate = if s.file.is_some() {
        s.records_since_stat = s.records_since_stat.saturating_add(1);
        let check_stat = s.bytes_written >= FILE_MAX || s.records_since_stat >= STAT_INTERVAL;
        if check_stat {
            s.records_since_stat = 0;
            // Flush before stat so buffered INFO/DEBUG bytes are reflected in
            // the on-disk file length (otherwise metadata() under-reports).
            if let Some(w) = s.file.as_mut() {
                let _ = w.flush();
            }
            if let Some(len) = s
                .file
                .as_ref()
                .and_then(|w| w.get_ref().metadata().ok())
                .map(|m| m.len())
            {
                s.bytes_written = len;
            }
        }
        s.bytes_written >= FILE_MAX
    } else {
        false
    };
    if should_rotate {
        let path = s.file_path.clone();
        // Flush and drop the handle before renaming: Windows does not allow
        // renaming an open log file. Reopen the new generation immediately so
        // persistence continues without a gap.
        if let Some(mut f) = s.file.take() {
            let _ = f.flush();
        }
        match rotate_file(&path) {
            Ok(()) => match open_log_file(&path) {
                Ok(file) => {
                    s.bytes_written = file.metadata().map(|m| m.len()).unwrap_or(0);
                    s.records_since_stat = 0;
                    s.file = Some(std::io::BufWriter::new(file));
                    s.file_error = None;
                }
                Err(e) => {
                    s.file_error = Some(format!("opening rotated log {}: {e}", path));
                }
            },
            Err(e) => {
                s.file_error = Some(format!("rotating {}: {e}", path));
                // Rotation can fail while the current file is still usable.
                // Reopen it and keep recording rather than losing the log.
                match open_log_file(&path) {
                    Ok(file) => {
                        s.bytes_written = file.metadata().map(|m| m.len()).unwrap_or(0);
                        s.records_since_stat = 0;
                        s.file = Some(std::io::BufWriter::new(file));
                    }
                    Err(open_error) => {
                        s.file_error = Some(format!(
                            "rotating {}: {e}; reopening failed: {open_error}",
                            path
                        ));
                    }
                }
            }
        }
    }
    let flush_now = matches!(level, Level::WARN | Level::ERROR) || s.records_since_stat == 0;
    if let Some(f) = &mut s.file {
        let line_bytes = (entry.time.len() + 1 + 5 + 1 + entry.message.len() + 1) as u64;
        let write_res = writeln!(f, "{} {} {}", entry.time, entry.level, entry.message)
            .and_then(|_| if flush_now { f.flush() } else { Ok(()) });
        if let Err(e) = write_res {
            s.file_error = Some(format!("writing {}: {e}", s.file_path));
        } else {
            s.bytes_written = s.bytes_written.saturating_add(line_bytes);
        }
    }
    drop(s);
    for sink in sinks {
        sink(entry.clone());
    }
}

pub fn info(msg: String) {
    push(Level::INFO, msg);
}
pub fn warn(msg: String) {
    push(Level::WARN, msg);
}
pub fn error(msg: String) {
    push(Level::ERROR, msg);
}
pub fn debug(msg: String) {
    push(Level::DEBUG, msg);
}

/// Records since `since` seq (0 = all). Matches `/api/logs?since=`.
pub fn since(since: i64) -> Vec<LogRecord> {
    let s = lock_state();
    s.ring
        .iter()
        .filter(|r| r.seq > since)
        .map(|r| LogRecord {
            seq: r.seq,
            entry: r.entry.clone(),
        })
        .collect()
}

/// Throttled warn: one line per key per 60s. Matches Go `LogThrottled`.
pub fn throttled(key: &str, msg: String) {
    throttled_at(Layer::Platform, key, msg);
}

/// Bounded throttle state. Keys can include a destination authority supplied
/// by a local proxy client, so an unbounded map is a memory-growth vector.
struct ThrottleState {
    last: std::collections::HashMap<String, std::time::Instant>,
    order: std::collections::VecDeque<String>,
}

const MAX_THROTTLE_KEYS: usize = 4096;

/// Layer-aware throttled warning: one line per key per 60 seconds.
pub fn throttled_at(layer: Layer, key: &str, msg: String) {
    throttled_at_level(layer, Level::WARN, key, msg);
}

/// Throttled info: for expected-but-noteworthy events (e.g. edge egress
/// policy refusals) that must not read as faults in the log views.
pub fn throttled_info_at(layer: Layer, key: &str, msg: String) {
    throttled_at_level(layer, Level::INFO, key, msg);
}

fn throttled_at_level(layer: Layer, level: Level, key: &str, msg: String) {
    static LAST: OnceLock<Mutex<ThrottleState>> = OnceLock::new();
    let map = LAST.get_or_init(|| {
        Mutex::new(ThrottleState {
            last: std::collections::HashMap::new(),
            order: std::collections::VecDeque::new(),
        })
    });
    let mut m = map.lock().unwrap_or_else(|e| e.into_inner());
    let now = std::time::Instant::now();
    if let Some(t) = m.last.get(key) {
        if now.duration_since(*t) < std::time::Duration::from_secs(60) {
            return;
        }
    } else {
        // Only new keys grow the map; refresh an existing one in place.
        while m.order.len() >= MAX_THROTTLE_KEYS {
            if let Some(old) = m.order.pop_front() {
                m.last.remove(&old);
            }
        }
        m.order.push_back(key.to_string());
    }
    m.last.insert(key.to_string(), now);
    drop(m);
    record(layer, level, msg);
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn file_logging_persists_layer_tags_and_flushes() {
        let _guard = TEST_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.log");
        let path_text = path.to_string_lossy().to_string();

        enable_file_logging(&path_text).unwrap();
        info_at(Layer::Security, "file logging probe");
        disable_file_logging();

        let contents = std::fs::read_to_string(&path).unwrap();
        assert!(contents.contains("[SEC] file logging probe"));
        assert!(contents.ends_with("file logging probe\n"));
    }

    #[test]
    fn logging_survives_a_poisoned_state_lock() {
        // CQ-A-01/CQ-W-03: a panic while holding the log lock poisons the
        // std mutex; later log calls must recover, not panic again.
        let _guard = TEST_LOCK.lock().unwrap();
        let panicked = std::panic::catch_unwind(|| {
            let _s = lock_state();
            panic!("poison the log lock");
        });
        assert!(panicked.is_err());
        info("after poison".to_string());
        assert!(since(0)
            .iter()
            .any(|r| r.entry.message.contains("after poison")));
        // Throttle map is poison-tolerant too.
        throttled_info_at(
            Layer::Platform,
            "probe",
            "after poison throttle".to_string(),
        );
    }

    #[test]
    fn debug_at_lazy_skips_closure_when_verbose_is_off() {
        let _guard = TEST_LOCK.lock().unwrap();
        let prev = is_verbose();
        set_verbose(false);
        let mut called = false;
        debug_at_lazy(Layer::Transport, || {
            called = true;
            "should not evaluate".to_string()
        });
        assert!(
            !called,
            "debug_at_lazy must not evaluate closure when verbose is off"
        );
        set_verbose(true);
        debug_at_lazy(Layer::Transport, || {
            called = true;
            "lazy verbose probe".to_string()
        });
        set_verbose(prev);
        assert!(called);
        assert!(since(0)
            .iter()
            .any(|r| r.entry.message.contains("lazy verbose probe")));
    }

    #[test]
    fn file_logging_rotates_while_the_app_is_running() {
        let _guard = TEST_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.log");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&path)
            .unwrap();
        file.set_len(FILE_MAX - 8).unwrap();
        drop(file);

        let path_text = path.to_string_lossy().to_string();
        enable_file_logging(&path_text).unwrap();
        info_at(Layer::Platform, "record before rotation");
        info_at(Layer::Application, "record after rotation");
        disable_file_logging();

        let old = dir.path().join("app.log.old");
        assert!(old.exists(), "the previous log generation was not kept");
        let current = std::fs::read_to_string(&path).unwrap();
        assert!(current.contains("record after rotation"));
        assert!(!current.contains("record before rotation"));
    }

    #[test]
    fn disabling_file_logging_stops_new_records() {
        let _guard = TEST_LOCK.lock().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.log");
        let path_text = path.to_string_lossy().to_string();

        enable_file_logging(&path_text).unwrap();
        disable_file_logging();
        info_at(Layer::Application, "must not be persisted");

        let contents = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(!contents.contains("must not be persisted"));
    }

    #[test]
    fn panic_hook_records_the_panic_before_abort() {
        let _guard = TEST_LOCK.lock().unwrap();
        let previous = std::panic::take_hook();
        install_panic_hook();
        let before = since(0).last().map(|r| r.seq).unwrap_or(0);
        let result = std::panic::catch_unwind(|| panic!("phase0 panic hook probe"));
        std::panic::set_hook(previous);
        assert!(result.is_err());

        let records = since(before);
        assert!(
            records
                .iter()
                .any(|r| r.entry.message.contains("phase0 panic hook probe")),
            "the panic was not written to the log ring"
        );
    }
}
