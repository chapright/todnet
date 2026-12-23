//! Per-process bypass: attribute a flow's 4-tuple to its owning Windows
//! process and match the exe path against the user's bypass list.
//!
//! Attribution uses `GetExtendedTcpTable(TCP_TABLE_OWNER_PID_ALL)`: the OS
//! socket behind a TUN flow keeps its real 4-tuple
//! (`198.18.0.1:<ephemeral>` -> destination), and a proxy-mode flow's tuple
//! is the accepted loopback socket's. Decisions are made once, at flow
//! start, while the owning socket still exists. The process *name* is
//! resolved with `QueryFullProcessImageNameW`, cached by (PID, creation
//! time) so a recycled PID cannot inherit another process's identity.
//!
//! Matching is by full exe path (configurable list), case-insensitive.
//! Todnet's own exe is always excluded: exit verification dials through the
//! local proxy, so attributing it to ourselves must never bypass.

use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr};
#[cfg(target_os = "android")]
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

/// Normalized form used for every path comparison: lowercase, backslashes,
/// no surrounding quotes or whitespace.
pub fn normalize_exe_path(path: &str) -> String {
    path.trim()
        .trim_matches('"')
        .replace('/', "\\")
        .to_lowercase()
}

/// Live-updatable set of bypassed exe paths, modelled on `SharedBypass`
/// so settings changes apply to new flows without a reconnect.
pub struct SharedProcessBypass {
    inner: Mutex<HashSet<String>>,
}

impl SharedProcessBypass {
    pub fn new(paths: &[String]) -> Self {
        Self {
            inner: Mutex::new(paths.iter().map(|p| normalize_exe_path(p)).collect()),
        }
    }

    pub fn rebuild(&self, paths: &[String]) {
        *self.inner.lock() = paths.iter().map(|p| normalize_exe_path(p)).collect();
    }

    pub fn is_empty(&self) -> bool {
        self.inner.lock().is_empty()
    }

    /// True when `exe_path` is on the list. Todnet itself never matches.
    pub fn matches_exe(&self, exe_path: &str) -> bool {
        let normalized = normalize_exe_path(exe_path);
        if normalized.is_empty() || normalized == self_exe_normalized() {
            return false;
        }
        self.inner.lock().contains(&normalized)
    }
}

fn self_exe_path() -> &'static str {
    static SELF_EXE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SELF_EXE.get_or_init(|| {
        std::env::current_exe()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default()
    })
}

/// Normalized self path, computed once (matches_exe runs on every flow).
fn self_exe_normalized() -> &'static str {
    static SELF_NORMALIZED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SELF_NORMALIZED.get_or_init(|| normalize_exe_path(self_exe_path()))
}

/// One owner-PID table row key.
pub type TupleKey = (Ipv4Addr, u16, Ipv4Addr, u16);

/// Android `VpnService.protect(fd)` hook, registered by the app host at
/// startup. Sockets for the VPN edge itself and for per-app-bypassed
/// flows must be protected so they egress physically instead of looping
/// into our own TUN. Returns false on other platforms / when unset.
#[cfg(target_os = "android")]
pub type ProtectHookFn = Arc<dyn Fn(std::os::unix::io::RawFd) -> bool + Send + Sync>;

#[cfg(target_os = "android")]
static PROTECT_HOOK: Mutex<Option<ProtectHookFn>> = Mutex::new(None);

#[cfg(target_os = "android")]
pub fn set_protect_hook(hook: Option<ProtectHookFn>) {
    *PROTECT_HOOK.lock() = hook;
}

#[cfg(target_os = "android")]
pub fn protect_registered() -> bool {
    PROTECT_HOOK.lock().is_some()
}

#[cfg(target_os = "android")]
pub fn protect_socket(fd: std::os::unix::io::RawFd) -> bool {
    // Clone the hook out first: never hold the registry lock across a JNI
    // callback (which can re-enter Rust).
    let hook = PROTECT_HOOK.lock().clone();
    match hook {
        Some(hook) => hook(fd),
        None => false,
    }
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const AF_INET: u32 = 2;
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
const TCP_TABLE_OWNER_PID_ALL: u32 = 5;
/// MIB_TCPROW_OWNER_PID is six u32s.
const ROW_SIZE: usize = 24;
/// Table snapshots are reused for this long; a miss refreshes sooner, since
/// the flow being attributed may be younger than the cached table.
const TABLE_FRESH: Duration = Duration::from_millis(300);
const TABLE_RETRY_AFTER: Duration = Duration::from_millis(50);
/// RES-W-07: reuse PID -> (creation stamp, exe) across flows for this long
/// before re-running OpenProcess + GetProcessTimes.
const PID_STAMP_TTL: Duration = Duration::from_secs(5);

#[cfg(target_os = "windows")]
#[link(name = "iphlpapi")]
extern "system" {
    fn GetExtendedTcpTable(
        table: *mut u8,
        size: *mut u32,
        order: i32,
        address_family: u32,
        table_class: u32,
        reserved: u32,
    ) -> u32;
}

/// Parses a `MIB_TCPTABLE_OWNER_PID` buffer into (local, remote) -> PID.
/// Kept pure over bytes so the layout is unit-testable without Windows.
pub fn parse_owner_pids(bytes: &[u8]) -> HashMap<TupleKey, u32> {
    let mut out = HashMap::new();
    if bytes.len() < 4 {
        return out;
    }
    let count = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let read_u32 = |off: usize| -> u32 {
        u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
    };
    // Ports are stored in network byte order in the low 16 bits.
    let port = |word: u32| -> u16 { (word as u16).swap_bytes() };
    // Addresses are stored as in_addr octets in memory order.
    let addr = |word: u32| -> Ipv4Addr { Ipv4Addr::from(word.to_le_bytes()) };
    for i in 0..count {
        let base = 4 + i * ROW_SIZE;
        if base + ROW_SIZE > bytes.len() {
            break;
        }
        let pid = read_u32(base + 20);
        if pid == 0 {
            continue;
        }
        let key = (
            addr(read_u32(base + 4)),
            port(read_u32(base + 8)),
            addr(read_u32(base + 12)),
            port(read_u32(base + 16)),
        );
        out.insert(key, pid);
    }
    out
}

/// Snapshots the OS owner-PID table. Windows-only; empty elsewhere.
#[cfg(target_os = "windows")]
fn snapshot_owner_pids() -> HashMap<TupleKey, u32> {
    unsafe {
        let mut size: u32 = 0;
        let rc = GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut size,
            0,
            AF_INET,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
        // ERROR_INSUFFICIENT_BUFFER (122) is the expected first-call result.
        if rc != 122 || size == 0 {
            return HashMap::new();
        }
        // The table can grow between the sizing call and this call under
        // connection churn; retry a few times on ERROR_INSUFFICIENT_BUFFER
        // instead of silently returning an empty attribution table.
        for _ in 0..4 {
            let mut buf = vec![0u8; size as usize];
            let rc = GetExtendedTcpTable(
                buf.as_mut_ptr(),
                &mut size,
                0,
                AF_INET,
                TCP_TABLE_OWNER_PID_ALL,
                0,
            );
            if rc == 0 {
                buf.truncate(size as usize);
                return parse_owner_pids(&buf);
            }
            if rc != 122 || size == 0 {
                return HashMap::new();
            }
        }
        HashMap::new()
    }
}

#[cfg(not(target_os = "windows"))]
fn snapshot_owner_pids() -> HashMap<TupleKey, u32> {
    HashMap::new()
}

/// PID -> (process creation stamp, exe path, fetched_at), plus the table.
#[derive(Default)]
pub struct ProcessResolver {
    table: Mutex<Option<(Instant, HashMap<TupleKey, u32>)>>,
    exe_cache: Mutex<HashMap<u32, (u64, String, Instant)>>,
}

impl ProcessResolver {
    pub fn new() -> Self {
        Self::default()
    }

    fn pid_for(&self, key: &TupleKey) -> Option<u32> {
        let mut guard = self.table.lock();
        let refreshed = |guard: &mut Option<(Instant, HashMap<TupleKey, u32>)>| {
            let fresh = snapshot_owner_pids();
            *guard = Some((Instant::now(), fresh));
        };
        let stale = match &*guard {
            Some((at, _)) => at.elapsed() > TABLE_FRESH,
            None => true,
        };
        if stale {
            refreshed(&mut guard);
        }
        if let Some((_, table)) = &*guard {
            if let Some(pid) = table.get(key) {
                return Some(*pid);
            }
        }
        // A just-started flow can be younger than the snapshot: refresh
        // once if the cache is old enough that a retry is meaningful.
        let retry = match &*guard {
            Some((at, _)) => at.elapsed() > TABLE_RETRY_AFTER,
            None => false,
        };
        if retry {
            refreshed(&mut guard);
            if let Some((_, table)) = &*guard {
                return table.get(key).copied();
            }
        }
        None
    }

    /// Exe path owning the socket for `(local, remote)`, if it can be
    /// attributed right now. Anything IPv6 (or unparseable) yields `None`:
    /// the TUN adapter is IPv4-only, and proxy listeners are loopback v4.
    pub fn exe_for_tuple(&self, local: SocketAddr, remote: SocketAddr) -> Option<String> {
        let key = (
            ipv4_of(local)?,
            local.port(),
            ipv4_of(remote)?,
            remote.port(),
        );
        let pid = self.pid_for(&key)?;
        self.exe_for_pid(pid)
    }

    fn exe_for_pid(&self, pid: u32) -> Option<String> {
        // RES-W-07: serve hot PID lookups directly within PID_STAMP_TTL so
        // every flow does not pay OpenProcess + GetProcessTimes before checking
        // the cache. On TTL expiry, re-verify the creation stamp to catch PID
        // reuse before querying the full image name.
        let now = Instant::now();
        let prev = {
            let cache = self.exe_cache.lock();
            if let Some((created, path, fetched_at)) = cache.get(&pid) {
                if now.duration_since(*fetched_at) < PID_STAMP_TTL {
                    return Some(path.clone());
                }
                Some((*created, path.clone()))
            } else {
                None
            }
        };
        let created = process_created_stamp(pid)?;
        if let Some((prev_created, path)) = prev {
            if prev_created == created {
                let mut cache = self.exe_cache.lock();
                cache.insert(pid, (created, path.clone(), now));
                return Some(path);
            }
        }
        let path = process_image_path(pid)?;
        let mut cache = self.exe_cache.lock();
        // Bound growth: a long session must not accumulate every dead PID.
        if cache.len() > 4096 {
            cache.clear();
        }
        cache.insert(pid, (created, path.clone(), now));
        Some(path)
    }
}

fn ipv4_of(addr: SocketAddr) -> Option<Ipv4Addr> {
    match addr.ip() {
        std::net::IpAddr::V4(v4) => Some(v4),
        std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped(),
    }
}

/// Process creation stamp distinguishing PID reuse (cache key).
#[cfg(target_os = "windows")]
fn process_created_stamp(pid: u32) -> Option<u64> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut creation = windows::Win32::Foundation::FILETIME::default();
        let mut exit = windows::Win32::Foundation::FILETIME::default();
        let mut kernel = windows::Win32::Foundation::FILETIME::default();
        let mut user = windows::Win32::Foundation::FILETIME::default();
        let r = GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user);
        let _ = CloseHandle(handle);
        r.ok()?;
        Some(((creation.dwHighDateTime as u64) << 32) | creation.dwLowDateTime as u64)
    }
}

#[cfg(not(target_os = "windows"))]
fn process_created_stamp(_pid: u32) -> Option<u64> {
    None
}

/// Full exe image path for a PID.
#[cfg(target_os = "windows")]
fn process_image_path(pid: u32) -> Option<String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);
        r.ok()?;
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

#[cfg(not(target_os = "windows"))]
fn process_image_path(_pid: u32) -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_owner_pid_rows() {
        // One row: state=5, 198.18.0.1:50000 -> 142.250.1.2:5228, pid 4242.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1u32.to_le_bytes());
        let row = |state: u32, la: [u8; 4], lp: u16, ra: [u8; 4], rp: u16, pid: u32| {
            let mut r = Vec::new();
            r.extend_from_slice(&state.to_le_bytes());
            r.extend_from_slice(&la);
            // Port in network order in the low 16 bits, zero above.
            r.extend_from_slice(&u32::from(lp.swap_bytes()).to_le_bytes());
            r.extend_from_slice(&ra);
            r.extend_from_slice(&u32::from(rp.swap_bytes()).to_le_bytes());
            r.extend_from_slice(&pid.to_le_bytes());
            r
        };
        bytes.extend_from_slice(&row(
            5,
            [198, 18, 0, 1],
            50000,
            [142, 250, 1, 2],
            5228,
            4242,
        ));
        let parsed = parse_owner_pids(&bytes);
        assert_eq!(
            parsed.get(&(
                Ipv4Addr::new(198, 18, 0, 1),
                50000,
                Ipv4Addr::new(142, 250, 1, 2),
                5228
            )),
            Some(&4242)
        );
        assert!(parse_owner_pids(&[]).is_empty());
        assert!(parse_owner_pids(&bytes[..10]).is_empty());
    }

    #[test]
    fn normalize_and_match_paths() {
        let list = SharedProcessBypass::new(&["C:\\Apps\\RustDesk\\rustdesk.exe".into()]);
        assert!(list.matches_exe("c:/apps/rustdesk/rustdesk.exe"));
        assert!(list.matches_exe("  \"C:\\APPS\\RUSTDESK\\RUSTDESK.EXE\"  "));
        assert!(!list.matches_exe("C:\\Apps\\rustdesk.exe"));
        assert!(!list.matches_exe(""));
        assert!(!SharedProcessBypass::new(&[]).matches_exe("C:\\Apps\\RustDesk\\rustdesk.exe"));
    }

    /// Live spike, kept as a regression test: a real loopback socket must
    /// attribute to this test binary through the owner-PID table.
    #[cfg(target_os = "windows")]
    #[test]
    fn live_loopback_socket_attributes_to_this_process() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut client = std::net::TcpStream::connect(addr).unwrap();
        let (mut server, _) = listener.accept().unwrap();
        let _ = server.write_all(b"ping");
        let mut buf = [0u8; 4];
        let _ = client.read_exact(&mut buf);

        let resolver = ProcessResolver::new();
        let exe = resolver
            .exe_for_tuple(client.local_addr().unwrap(), client.peer_addr().unwrap())
            .expect("loopback socket should attribute to this process");
        assert_eq!(
            normalize_exe_path(&exe),
            normalize_exe_path(self_exe_path())
        );
    }

    #[test]
    fn self_exe_never_matches() {
        let own = self_exe_path().to_string();
        if own.is_empty() {
            return;
        }
        let list = SharedProcessBypass::new(std::slice::from_ref(&own));
        assert!(!list.matches_exe(&own));
    }
}
