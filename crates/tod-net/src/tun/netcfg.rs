//! Windows network configuration for the TUN adapter.
//!
//! Mirrors Go `internal/tun/netcfg.go`: the adapter gets a static address, a
//! low interface metric, a resolver of its own and a default route; the VPN
//! edge keeps a host route on the physical link so the tunnel's own traffic
//! cannot loop back into the adapter.
//!
//! Everything here runs `netsh` / `route` with `CREATE_NO_WINDOW`, so no
//! console flashes behind the GUI.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::PathBuf;
use std::time::Duration;

/// Adapter alias shown in Windows' network list.
pub const ADAPTER_NAME: &str = "Todnet";
/// The address the adapter owns.
pub const IPV4_ADDRESS: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 1);
/// /15, matching the Go build.
pub const IPV4_MASK: Ipv4Addr = Ipv4Addr::new(255, 254, 0, 0);
/// The resolver inside the tunnel. Deliberately *not* the adapter's own
/// address: Windows would answer the query itself and never send it to us.
pub const DNS_ADDRESS: Ipv4Addr = Ipv4Addr::new(198, 18, 0, 2);
/// Adapter MTU.
pub const MTU: u16 = 1500;
/// ULA address the adapter owns for the IPv6 sinkhole: a `/64` on the
/// adapter plus a metric-1 `::/0` route makes every IPv6 packet enter the
/// adapter, where the forwarder refuses it (ICMPv6 unreachable / drop) so
/// clients fall back to IPv4 instead of leaking out a physical interface.
/// All of this state is scoped to the Wintun interface itself: when the
/// process dies the session ends, Windows removes the adapter, and its
/// address and routes go with it — crash- and reboot-safe by construction.
pub const IPV6_SINKHOLE_ADDR: Ipv6Addr = Ipv6Addr::new(0xfd00, 0x0198, 0x0018, 0, 0, 0, 0, 1);

/// One IPv4 interface, as Windows reports it.
#[derive(Debug, Clone)]
pub struct AdapterInfo {
    pub name: String,
    pub if_index: u32,
    pub metric: u32,
    pub up: bool,
    /// IANA IF_TYPE of the adapter (6 = Ethernet, 71 = IEEE 802.11,
    /// 131 = tunnel, 24 = loopback, ...).
    pub if_type: u32,
    pub gateway: Option<Ipv4Addr>,
    pub ipv4_addrs: Vec<Ipv4Addr>,
    pub dns: Vec<IpAddr>,
}

/// A route this process added, so it can be removed on teardown.
#[derive(Debug, Clone)]
pub struct Route {
    pub dest: String,
    pub mask: String,
    pub gateway: String,
    pub if_index: u32,
}

/// Native IpHelper route primitives — replacing `route.exe` subprocesses
/// (spawn-per-route, AV-scanned, locale-sensitive) with direct APIs:
/// <1ms per call, no child processes to hang on teardown.
fn sock4(ip: Ipv4Addr) -> windows::Win32::Networking::WinSock::SOCKADDR_INET {
    use windows::Win32::Networking::WinSock::{
        ADDRESS_FAMILY, IN_ADDR, IN_ADDR_0, SOCKADDR_IN, SOCKADDR_INET,
    };
    SOCKADDR_INET {
        Ipv4: SOCKADDR_IN {
            sin_family: ADDRESS_FAMILY(2),
            sin_port: 0,
            sin_addr: IN_ADDR {
                S_un: IN_ADDR_0 {
                    S_addr: u32::from_ne_bytes(ip.octets()),
                },
            },
            sin_zero: [0; 8],
        },
    }
}

fn sock6(ip: Ipv6Addr) -> windows::Win32::Networking::WinSock::SOCKADDR_INET {
    use windows::Win32::Networking::WinSock::{
        ADDRESS_FAMILY, IN6_ADDR, IN6_ADDR_0, SOCKADDR_IN6, SOCKADDR_IN6_0, SOCKADDR_INET,
    };
    SOCKADDR_INET {
        Ipv6: SOCKADDR_IN6 {
            sin6_family: ADDRESS_FAMILY(23),
            sin6_port: 0,
            sin6_flowinfo: 0,
            sin6_addr: IN6_ADDR {
                u: IN6_ADDR_0 { Byte: ip.octets() },
            },
            Anonymous: SOCKADDR_IN6_0 { sin6_scope_id: 0 },
        },
    }
}

fn sock4_of(s: &windows::Win32::Networking::WinSock::SOCKADDR_INET) -> Option<Ipv4Addr> {
    unsafe {
        if s.si_family.0 != 2 {
            return None;
        }
        Some(Ipv4Addr::from(s.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes()))
    }
}

fn ipforward_row(
    dest: Ipv4Addr,
    prefix_len: u8,
    gateway: Ipv4Addr,
    if_index: u32,
    metric: u32,
) -> windows::Win32::NetworkManagement::IpHelper::MIB_IPFORWARD_ROW2 {
    use windows::Win32::NetworkManagement::IpHelper::{
        ConvertInterfaceIndexToLuid, MIB_IPFORWARD_ROW2,
    };
    use windows::Win32::Networking::WinSock::MIB_IPPROTO_NETMGMT;
    let mut luid = windows::Win32::NetworkManagement::Ndis::NET_LUID_LH::default();
    let _ = unsafe { ConvertInterfaceIndexToLuid(if_index, &mut luid) };
    MIB_IPFORWARD_ROW2 {
        InterfaceLuid: luid,
        InterfaceIndex: if_index,
        DestinationPrefix: windows::Win32::NetworkManagement::IpHelper::IP_ADDRESS_PREFIX {
            Prefix: sock4(dest),
            PrefixLength: prefix_len,
        },
        NextHop: sock4(gateway),
        ValidLifetime: u32::MAX,
        PreferredLifetime: u32::MAX,
        Metric: metric,
        Protocol: MIB_IPPROTO_NETMGMT,
        Immortal: true,
        ..Default::default()
    }
}

pub(crate) fn add_ip_forward(
    dest: Ipv4Addr,
    prefix_len: u8,
    gateway: Ipv4Addr,
    if_index: u32,
    metric: u32,
) -> Result<(), String> {
    use windows::Win32::NetworkManagement::IpHelper::CreateIpForwardEntry2;
    let row = ipforward_row(dest, prefix_len, gateway, if_index, metric);
    let rc = unsafe { CreateIpForwardEntry2(&row) };
    if rc.0 == 0 || rc.0 == 5010 {
        // 5010 = ERROR_OBJECT_ALREADY_EXISTS: pinning is idempotent.
        Ok(())
    } else {
        Err(format!(
            "CreateIpForwardEntry2({dest}/{prefix_len} via {gateway} if {if_index}) failed: {}",
            rc.0
        ))
    }
}

fn delete_ip_forward(
    dest: Ipv4Addr,
    prefix_len: u8,
    gateway: Ipv4Addr,
    if_index: u32,
) -> Result<(), String> {
    use windows::Win32::NetworkManagement::IpHelper::{
        DeleteIpForwardEntry2, FreeMibTable, GetIpForwardTable2, MIB_IPFORWARD_TABLE2,
    };
    use windows::Win32::Networking::WinSock::ADDRESS_FAMILY;
    let mut table: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    let rc = unsafe { GetIpForwardTable2(ADDRESS_FAMILY(2), &mut table) };
    if rc.0 != 0 || table.is_null() {
        return Err(format!("GetIpForwardTable2 failed: {}", rc.0));
    }
    let do_delete = |table: *mut MIB_IPFORWARD_TABLE2| -> Result<(), String> {
        unsafe {
            let count = (*table).NumEntries as usize;
            // SAFETY (CQ-W-15): GetIpForwardTable2 succeeded and table is
            // non-null (checked by caller); NumEntries is the OS-reported
            // row count of its own Table array. Rows are copied out by
            // value before FreeMibTable.
            let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
            for row in rows {
                if row.InterfaceIndex == if_index
                    && row.DestinationPrefix.PrefixLength == prefix_len
                    && sock4_of(&row.DestinationPrefix.Prefix) == Some(dest)
                    && sock4_of(&row.NextHop) == Some(gateway)
                {
                    let rc = DeleteIpForwardEntry2(row);
                    if rc.0 == 0 || rc.0 == 1168 {
                        return Ok(());
                    }
                    return Err(format!("DeleteIpForwardEntry2 failed: {}", rc.0));
                }
            }
            Ok(()) // already gone: removal is idempotent
        }
    };
    let result = do_delete(table);
    unsafe {
        FreeMibTable(table.cast());
    }
    result
}

pub(crate) fn prefix_len_of(mask: &str) -> Option<u8> {
    mask.parse::<Ipv4Addr>()
        .ok()
        .map(|m| u32::from(m).count_ones() as u8)
}

impl Route {
    /// Best-effort removal; a route that is already gone is not an error.
    /// Native IpHelper delete first, `route.exe` only as a fallback.
    pub fn remove(&self) {
        let parsed = (
            self.dest.parse::<Ipv4Addr>(),
            prefix_len_of(&self.mask),
            self.gateway.parse::<Ipv4Addr>(),
        );
        if let (Ok(dest), Some(len), Ok(gw)) = parsed {
            if delete_ip_forward(dest, len, gw, self.if_index).is_ok() {
                return;
            }
        }
        let idx = self.if_index.to_string();
        let _ = run_hidden(
            "route",
            &[
                "delete",
                &self.dest,
                "mask",
                &self.mask,
                &self.gateway,
                "if",
                &idx,
            ],
        );
    }
}

/// Local address ranges that belong to the machine's own network, not to the
/// internet: RFC 1918, link-local, CGNAT and multicast. A VPN must never send
/// these to the exit node — the edge refuses them ("Destination IP
/// Prohibited") and the user loses their NAS, printer or router admin page
/// while connected. Limited broadcast (255.255.255.255/32) is deliberately
/// excluded: Windows rejects gateway-routing it, and it is on-link by nature.
const LOCAL_PREFIXES: [(&str, &str); 7] = [
    ("10.0.0.0", "255.0.0.0"),
    ("172.16.0.0", "255.240.0.0"),
    ("192.168.0.0", "255.255.0.0"),
    ("169.254.0.0", "255.255.0.0"),
    ("100.64.0.0", "255.192.0.0"),
    ("192.0.0.0", "255.255.255.0"),
    ("224.0.0.0", "240.0.0.0"),
];

/// A default route on another adapter that could carry traffic around the
/// tunnel when the kill switch is active.
#[derive(Debug, Clone)]
pub struct DefaultRoute {
    pub if_index: u32,
    pub gateway: Ipv4Addr,
    pub metric: u32,
}

/// All IPv4 default routes except the tunnel's own adapter.
///
/// Windows can have several 0.0.0.0/0 routes if another VPN client or a DHCP
/// server installed one. A kill switch that only keeps our own route up is not
/// enough in that case: the competing route may win and traffic escapes.
pub fn competing_default_routes(keep_if_index: u32) -> Vec<DefaultRoute> {
    let Ok(adapters) = list_adapters() else {
        return Vec::new();
    };
    adapters
        .into_iter()
        .filter(|a| a.if_index != keep_if_index && a.up)
        .filter_map(|a| {
            a.gateway.map(|gateway| DefaultRoute {
                if_index: a.if_index,
                gateway,
                metric: a.metric,
            })
        })
        .collect()
}

impl DefaultRoute {
    /// Remove this default route while the kill switch is active.
    pub fn suppress(&self) {
        if delete_ip_forward(Ipv4Addr::UNSPECIFIED, 0, self.gateway, self.if_index).is_ok() {
            return;
        }
        let idx = self.if_index.to_string();
        let _ = run_hidden(
            "netsh",
            &[
                "interface",
                "ipv4",
                "delete",
                "route",
                "prefix=0.0.0.0/0",
                &format!("interface={idx}"),
            ],
        );
    }

    /// Put the route back when the block is lifted. Returns false when both
    /// the native add and the `route.exe` fallback failed, so callers can
    /// keep the crash-recovery snapshot instead of deleting the only record
    /// of a route still missing from the OS table (REL-W-18). Already-exists
    /// counts as success (`add_ip_forward` maps ERROR_OBJECT_ALREADY_EXISTS).
    pub fn restore(&self) -> bool {
        if add_ip_forward(
            Ipv4Addr::UNSPECIFIED,
            0,
            self.gateway,
            self.if_index,
            self.metric,
        )
        .is_ok()
        {
            return true;
        }
        let idx = self.if_index.to_string();
        let gw = self.gateway.to_string();
        let metric = self.metric.to_string();
        run_hidden(
            "route",
            &[
                "add", "0.0.0.0", "mask", "0.0.0.0", &gw, "metric", &metric, "if", &idx,
            ],
        )
        .is_ok()
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PersistedRoute {
    if_index: u32,
    gateway: String,
    metric: u32,
}

const KILLSWITCH_RESTORE_FILE: &str = "killswitch-restore.json";

/// Persist suppressed competing default routes atomically before removing them,
/// so a crash or kill while blocked can restore connectivity on next launch.
pub fn save_suppressed_routes(routes: &[DefaultRoute]) {
    let path = tod_core::appdir::path(KILLSWITCH_RESTORE_FILE);
    if routes.is_empty() {
        let _ = std::fs::remove_file(path);
        return;
    }
    let data: Vec<PersistedRoute> = routes
        .iter()
        .map(|r| PersistedRoute {
            if_index: r.if_index,
            gateway: r.gateway.to_string(),
            metric: r.metric,
        })
        .collect();
    if let Ok(json) = serde_json::to_vec(&data) {
        let _ = tod_core::atomic::write(&path, &json);
    }
}

/// Remove the persisted kill-switch route snapshot once routes are restored.
pub fn clear_suppressed_routes_file() {
    let _ = std::fs::remove_file(tod_core::appdir::path(KILLSWITCH_RESTORE_FILE));
}

/// Firewall rule used to fail closed on IPv6 while TUN owns the default route.
pub const IPV6_BLOCK_RULE: &str = "Todnet Block IPv6 (TUN)";

/// Resolve a system utility from Windows' own system directory, never from
/// PATH. TUN mode runs elevated: a hijacked PATH would execute arbitrary code
/// as administrator.
fn system_program(name: &str) -> PathBuf {
    use std::sync::OnceLock;
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    let dir = DIR.get_or_init(|| {
        let mut buf = [0u16; 260];
        let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
        let dir = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
        PathBuf::from(dir)
    });
    if name.eq_ignore_ascii_case("powershell") || name.eq_ignore_ascii_case("powershell.exe") {
        dir.join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe")
    } else {
        dir.join(name)
    }
}

/// Runs a command with no console window, the way the Go build does.
fn run_hidden(program: &str, args: &[&str]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let exe = system_program(program);
    // netsh/route can take tens of milliseconds. On a multi-thread Tokio
    // runtime, block_in_place moves the worker off the executor while this
    // synchronous subprocess runs, so proxy traffic is not stalled by route
    // setup. Outside a runtime (tests, Drop during shutdown) run it directly.
    // Bounded wait: netsh/route normally finish in tens of ms, while
    // PowerShell cmdlets (NRPT) can take a few seconds on cold start.
    // Kill the child on expiry and report it as a failure.
    let command_timeout = if program.eq_ignore_ascii_case("powershell")
        || program.eq_ignore_ascii_case("powershell.exe")
    {
        std::time::Duration::from_secs(10)
    } else {
        std::time::Duration::from_secs(3)
    };
    let spawn = || -> std::io::Result<std::process::Output> {
        let mut child = std::process::Command::new(&exe)
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        let started = std::time::Instant::now();
        let status = loop {
            match child.try_wait()? {
                Some(status) => break status,
                None => {
                    if started.elapsed() >= command_timeout {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            format!("{program} timed out after {command_timeout:?}"),
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        if let Some(mut pipe) = child.stdout.take() {
            use std::io::Read;
            let _ = pipe.read_to_end(&mut stdout);
        }
        if let Some(mut pipe) = child.stderr.take() {
            use std::io::Read;
            let _ = pipe.read_to_end(&mut stderr);
        }
        Ok(std::process::Output {
            status,
            stdout,
            stderr,
        })
    };
    let output = match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(spawn)
        }
        _ => spawn(),
    }
    .map_err(|e| format!("running {program}: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let mut detail = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !err.is_empty() {
        if !detail.is_empty() {
            detail.push_str("; ");
        }
        detail.push_str(&err);
    }
    if detail.is_empty() {
        detail = format!("{program} exited with {}", output.status);
    }
    Err(detail)
}

/// Lists the IPv4 interfaces with their gateways, metrics and resolvers.
pub fn list_adapters() -> Result<Vec<AdapterInfo>, String> {
    use windows::Win32::Foundation::ERROR_BUFFER_OVERFLOW;
    use windows::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, IP_ADAPTER_ADDRESSES_LH,
    };

    const AF_INET: u32 = 2;
    let flags = GAA_FLAG_INCLUDE_GATEWAYS;

    let mut size: u32 = 16 * 1024;
    for _ in 0..4 {
        // The structure contains u64s, so the buffer is kept 8-byte aligned.
        let words = (size as usize).div_ceil(8).max(16);
        let mut buf = vec![0u64; words];
        let ret = unsafe {
            GetAdaptersAddresses(
                AF_INET,
                flags,
                None,
                Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
                &mut size,
            )
        };
        if ret == 0 {
            return Ok(parse_adapters(&buf));
        }
        if ret != ERROR_BUFFER_OVERFLOW.0 {
            return Err(format!("enumerating network adapters: Windows error {ret}"));
        }
    }
    Err("enumerating network adapters: the buffer kept growing".to_string())
}

fn parse_adapters(buf: &[u64]) -> Vec<AdapterInfo> {
    use windows::Win32::NetworkManagement::IpHelper::IP_ADAPTER_ADDRESSES_LH;
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;

    let mut out = Vec::new();
    unsafe {
        let mut cur = buf.as_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        while !cur.is_null() {
            let a = &*cur;
            let mut info = AdapterInfo {
                name: a.FriendlyName.to_string().unwrap_or_default(),
                if_index: a.Anonymous1.Anonymous.IfIndex,
                metric: a.Ipv4Metric,
                up: a.OperStatus == IfOperStatusUp,
                if_type: a.IfType,
                gateway: None,
                ipv4_addrs: Vec::new(),
                dns: Vec::new(),
            };

            let mut g = a.FirstGatewayAddress;
            while !g.is_null() {
                if let Some(ip) = sockaddr_ipv4(&(*g).Address) {
                    if !ip.is_unspecified() {
                        info.gateway = Some(ip);
                        break;
                    }
                }
                g = (*g).Next;
            }

            let mut u = a.FirstUnicastAddress;
            while !u.is_null() {
                if let Some(ip) = sockaddr_ipv4(&(*u).Address) {
                    info.ipv4_addrs.push(ip);
                }
                u = (*u).Next;
            }

            let mut d = a.FirstDnsServerAddress;
            while !d.is_null() {
                if let Some(ip) = sockaddr_any(&(*d).Address) {
                    info.dns.push(ip);
                }
                d = (*d).Next;
            }

            out.push(info);
            cur = a.Next;
        }
    }
    out
}

fn sockaddr_ipv4(sa: &windows::Win32::Networking::WinSock::SOCKET_ADDRESS) -> Option<Ipv4Addr> {
    use windows::Win32::Networking::WinSock::SOCKADDR_IN;
    if sa.lpSockaddr.is_null() {
        return None;
    }
    unsafe {
        let sin = &*(sa.lpSockaddr as *const SOCKADDR_IN);
        if sin.sin_family.0 != 2 {
            return None;
        }
        let raw = sin.sin_addr.S_un.S_addr;
        Some(Ipv4Addr::from(raw.to_ne_bytes()))
    }
}

fn sockaddr_any(sa: &windows::Win32::Networking::WinSock::SOCKET_ADDRESS) -> Option<IpAddr> {
    use windows::Win32::Networking::WinSock::SOCKADDR_IN6;
    if sa.lpSockaddr.is_null() {
        return None;
    }
    unsafe {
        match (*sa.lpSockaddr).sa_family.0 {
            2 => sockaddr_ipv4(sa).map(IpAddr::V4),
            23 => {
                let sin6 = &*(sa.lpSockaddr as *const SOCKADDR_IN6);
                let octets = sin6.sin6_addr.u.Byte;
                Some(IpAddr::V6(std::net::Ipv6Addr::from(octets)))
            }
            _ => None,
        }
    }
}

/// Last gateway/interface that was successfully identified while the tunnel
/// was healthy. Kill-switch reconnects happen while competing default routes
/// are suppressed, when `FirstGatewayAddress` may stop being reported;
/// falling back to this keeps recovery possible instead of failing forever.
static LAST_PHYSICAL_GATEWAY: std::sync::OnceLock<std::sync::Mutex<Option<(Ipv4Addr, u32)>>> =
    std::sync::OnceLock::new();

fn is_virtual_adapter_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "vethernet",
        "hyper-v",
        "vmware",
        "virtualbox",
        "docker",
        "wsl",
        "tap",
        "tun",
        "vpn",
        "loopback",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Finds the interface that currently carries the default route, leaving out
/// the tunnel's own adapter. Non-tunnel interface types are preferred and
/// known virtual adapters (WSL/Hyper-V/Docker/VMware) sort last, so a
/// developer machine's `vEthernet` does not win over real Wi-Fi/Ethernet
/// merely by having a lower metric.
pub fn physical_gateway(exclude: &str) -> Result<(Ipv4Addr, u32), String> {
    const IF_TYPE_TUNNEL: u32 = 131;
    const IF_TYPE_LOOPBACK: u32 = 24;
    const IF_TYPE_PPP: u32 = 23;
    let cache = || {
        LAST_PHYSICAL_GATEWAY
            .get_or_init(|| std::sync::Mutex::new(None))
            .lock()
            .ok()
            .and_then(|guard| *guard)
    };
    let adapters = match list_adapters() {
        Ok(adapters) => adapters,
        Err(e) => {
            return match cache() {
                Some(cached) => Ok(cached),
                None => Err(e),
            };
        }
    };
    let mut best: Option<&AdapterInfo> = None;
    let mut best_key: Option<(bool, bool, u32)> = None;
    for a in &adapters {
        if a.name == exclude || !a.up || a.gateway.is_none() {
            continue;
        }
        if a.if_type == IF_TYPE_LOOPBACK {
            continue;
        }
        let tunnelish = a.if_type == IF_TYPE_TUNNEL || a.if_type == IF_TYPE_PPP;
        let key = (tunnelish, is_virtual_adapter_name(&a.name), a.metric);
        if best_key.is_none_or(|current| key < current) {
            best = Some(a);
            best_key = Some(key);
        }
    }
    match best {
        Some(best) => {
            let found = (best.gateway.unwrap(), best.if_index);
            if let Ok(mut guard) = LAST_PHYSICAL_GATEWAY
                .get_or_init(|| std::sync::Mutex::new(None))
                .lock()
            {
                *guard = Some(found);
            }
            Ok(found)
        }
        None => match cache() {
            Some(cached) => Ok(cached),
            None => Err("no interface with a default gateway was found".to_string()),
        },
    }
}

/// Whether one adapter counts as a live physical default-network carrier
/// for availability derivation (REL-W-02): up, has an IPv4 gateway, not
/// loopback, and not the excluded (tunnel) adapter.
fn adapter_counts_as_physical(a: &AdapterInfo, exclude: &str) -> bool {
    const IF_TYPE_LOOPBACK: u32 = 24;
    a.name != exclude && a.up && a.gateway.is_some() && a.if_type != IF_TYPE_LOOPBACK
}

/// Raw (uncached) check for a physical default route. Deliberately does
/// not use the `physical_gateway` cache fallback: availability must go
/// *false* when the last physical interface drops, which a cached
/// gateway would mask forever.
pub fn has_physical_default_route(exclude: &str) -> bool {
    match list_adapters() {
        Ok(adapters) => adapters
            .iter()
            .any(|a| adapter_counts_as_physical(a, exclude)),
        Err(_) => false,
    }
}

/// Finds one adapter by its friendly name.
pub fn find_interface(name: &str) -> Option<AdapterInfo> {
    list_adapters()
        .ok()?
        .into_iter()
        .find(|a| a.name.eq_ignore_ascii_case(name))
}

/// Finds one adapter by its interface index. The index comes from the
/// adapter handle itself, so it names the exact adapter this process
/// created — a name can be ambiguous when more than one virtual adapter
/// carries it.
pub fn adapter_by_index(if_index: u32) -> Option<AdapterInfo> {
    list_adapters()
        .ok()?
        .into_iter()
        .find(|a| a.if_index == if_index)
}

/// Polls until Windows has registered the adapter.
pub async fn wait_for_interface(name: &str, timeout: Duration) -> Result<AdapterInfo, String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(info) = find_interface(name) {
            return Ok(info);
        }
        if std::time::Instant::now() >= deadline {
            return Err(format!("the virtual adapter {name:?} did not appear"));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The resolvers Windows reports for one adapter.
pub fn dns_servers_of(name: &str) -> Vec<IpAddr> {
    find_interface(name).map(|a| a.dns).unwrap_or_default()
}

/// The resolvers Windows reports for one interface index.
pub fn dns_servers_of_index(if_index: u32) -> Vec<IpAddr> {
    adapter_by_index(if_index)
        .map(|a| a.dns)
        .unwrap_or_default()
}

/// Assigns the tunnel address and takes over DNS for the adapter.
///
/// The commands are retried: the adapter is created moments earlier, and
/// Windows can take a while to list it, which makes `netsh` answer "no
/// interface with that name" for the first attempt or two.
pub async fn set_address(
    if_index: u32,
    address: Ipv4Addr,
    mask: Ipv4Addr,
    mtu: u16,
    dns: Ipv4Addr,
) -> Result<(), String> {
    // Native IpHelper first (no netsh subprocesses); fall back to netsh by
    // interface index only (PLT-W-06: a by-name fallback can configure a
    // different adapter that happens to share our name).
    match set_address_native(if_index, address, mask, mtu, dns) {
        Ok(()) => Ok(()),
        Err(native_err) => {
            tod_core::log::warn_at(
                tod_core::log::Layer::Network,
                format!(
                    "native adapter configuration failed ({native_err}); falling back to netsh"
                ),
            );
            set_address_netsh(&if_index.to_string(), address, mask, mtu, dns).await
        }
    }
}

/// Native adapter configuration: unicast address entry, interface
/// metric/MTU entry, and DNS settings — no subprocesses.
fn existing_ipv4_matches(
    existing_addr: Ipv4Addr,
    existing_prefix: u8,
    want_addr: Ipv4Addr,
    want_prefix: u8,
) -> bool {
    existing_addr == want_addr && existing_prefix == want_prefix
}

fn set_address_native(
    if_index: u32,
    address: Ipv4Addr,
    mask: Ipv4Addr,
    mtu: u16,
    dns: Ipv4Addr,
) -> Result<(), String> {
    use windows::Win32::NetworkManagement::IpHelper::{
        ConvertInterfaceIndexToLuid, CreateUnicastIpAddressEntry, GetIpInterfaceEntry,
        GetUnicastIpAddressEntry, SetInterfaceDnsSettings, SetIpInterfaceEntry,
        DNS_INTERFACE_SETTINGS, DNS_INTERFACE_SETTINGS_VERSION1, MIB_IPINTERFACE_ROW,
        MIB_UNICASTIPADDRESS_ROW,
    };
    use windows::Win32::Networking::WinSock::IpPrefixOriginManual;

    let mut luid = windows::Win32::NetworkManagement::Ndis::NET_LUID_LH::default();
    let rc = unsafe { ConvertInterfaceIndexToLuid(if_index, &mut luid) };
    if rc.0 != 0 {
        return Err(format!("ConvertInterfaceIndexToLuid: {}", rc.0));
    }
    let prefix_len = prefix_len_of(&mask.to_string()).unwrap_or(32);
    let row = MIB_UNICASTIPADDRESS_ROW {
        Address: sock4(address),
        InterfaceLuid: luid,
        InterfaceIndex: if_index,
        PrefixOrigin: IpPrefixOriginManual,
        ValidLifetime: u32::MAX,
        PreferredLifetime: u32::MAX,
        OnLinkPrefixLength: prefix_len,
        ..Default::default()
    };
    let rc = unsafe { CreateUnicastIpAddressEntry(&row) };
    if rc.0 == 183 || rc.0 == 5010 {
        // 183 = ERROR_ALREADY_EXISTS, 5010 = ERROR_OBJECT_ALREADY_EXISTS.
        // Only accept as success if the existing entry actually matches both
        // the requested address and prefix length.
        let mut existing = MIB_UNICASTIPADDRESS_ROW {
            Address: sock4(address),
            InterfaceLuid: luid,
            InterfaceIndex: if_index,
            ..Default::default()
        };
        let get_rc = unsafe { GetUnicastIpAddressEntry(&mut existing) };
        let existing_addr =
            unsafe { Ipv4Addr::from(u32::from_be(existing.Address.Ipv4.sin_addr.S_un.S_addr)) };
        if get_rc.0 != 0
            || !existing_ipv4_matches(
                existing_addr,
                existing.OnLinkPrefixLength,
                address,
                prefix_len,
            )
        {
            return Err(format!(
                "CreateUnicastIpAddressEntry: {} (existing entry did not match {}/{prefix_len})",
                rc.0, address
            ));
        }
    } else if rc.0 != 0 {
        return Err(format!("CreateUnicastIpAddressEntry: {}", rc.0));
    }

    let mut iface = MIB_IPINTERFACE_ROW {
        Family: windows::Win32::Networking::WinSock::ADDRESS_FAMILY(2),
        InterfaceLuid: luid,
        InterfaceIndex: if_index,
        ..Default::default()
    };
    let rc = unsafe { GetIpInterfaceEntry(&mut iface) };
    if rc.0 != 0 {
        return Err(format!("GetIpInterfaceEntry: {}", rc.0));
    }
    iface.NlMtu = mtu as u32;
    iface.Metric = 1;
    iface.UseAutomaticMetric = false;
    let rc = unsafe { SetIpInterfaceEntry(&mut iface) };
    if rc.0 != 0 {
        return Err(format!("SetIpInterfaceEntry: {}", rc.0));
    }

    // DNS settings need the interface GUID. (ConvertInterfaceIndexToGuid is
    // not actually exported by iphlpapi — importing it kills the process at
    // load with STATUS_ENTRYPOINT_NOT_FOUND — so go via the LUID we already
    // resolved, whose conversion IS exported.)
    windows::core::link!(
        "iphlpapi.dll" "system"
        fn ConvertInterfaceLuidToGuid(interfaceluid: *const windows::Win32::NetworkManagement::Ndis::NET_LUID_LH, interfaceguid: *mut windows::core::GUID) -> u32
    );
    let mut guid = windows::core::GUID::default();
    let rc = unsafe { ConvertInterfaceLuidToGuid(&luid, &mut guid) };
    if rc != 0 {
        return Err(format!("ConvertInterfaceLuidToGuid: {rc}"));
    }
    // Per Windows SDK netioapi.h:
    //   DNS_SETTING_IPV6       = 0x0001
    //   DNS_SETTING_NAMESERVER = 0x0002
    // Without DNS_SETTING_NAMESERVER, SetInterfaceDnsSettings returns 0 while
    // silently ignoring NameServer.
    const DNS_SETTING_NAMESERVER: u64 = 0x2;
    let dns_text = dns.to_string();
    let dns_wide: Vec<u16> = dns_text.encode_utf16().chain(std::iter::once(0)).collect();
    let settings = DNS_INTERFACE_SETTINGS {
        Version: DNS_INTERFACE_SETTINGS_VERSION1,
        Flags: DNS_SETTING_NAMESERVER,
        Domain: windows::core::PWSTR::null(),
        NameServer: windows::core::PWSTR(dns_wide.as_ptr().cast_mut()),
        SearchList: windows::core::PWSTR::null(),
        RegistrationEnabled: 0,
        RegisterAdapterName: 0,
        EnableLLMNR: 0,
        QueryAdapterName: 0,
        ProfileNameServer: windows::core::PWSTR::null(),
    };
    let rc = unsafe { SetInterfaceDnsSettings(guid, &settings) };
    if rc.0 != 0 {
        return Err(format!("SetInterfaceDnsSettings: {}", rc.0));
    }
    Ok(())
}

async fn set_address_netsh(
    name: &str,
    address: Ipv4Addr,
    mask: Ipv4Addr,
    mtu: u16,
    dns: Ipv4Addr,
) -> Result<(), String> {
    let addr = address.to_string();
    let msk = mask.to_string();
    run_hidden_retry(
        &[
            "interface",
            "ipv4",
            "set",
            "address",
            &format!("name={name}"),
            "static",
            &addr,
            &msk,
        ],
        4,
    )
    .await
    .map_err(|e| format!("assigning {addr} to {name}: {e}"))?;

    run_hidden_retry(
        &[
            "interface",
            "ipv4",
            "set",
            "subinterface",
            name,
            &format!("mtu={mtu}"),
            "store=active",
        ],
        2,
    )
    .await
    .map_err(|e| format!("setting MTU {mtu}: {e}"))?;

    // A low interface metric is what makes Windows prefer the tunnel over
    // the physical link.
    run_hidden_retry(
        &[
            "interface",
            "ipv4",
            "set",
            "interface",
            &format!("interface={name}"),
            "metric=1",
        ],
        2,
    )
    .await
    .map_err(|e| format!("setting interface metric: {e}"))?;

    let dns = dns.to_string();
    run_hidden_retry(
        &[
            "interface",
            "ipv4",
            "set",
            "dnsservers",
            &format!("name={name}"),
            "static",
            &dns,
            "primary",
            "validate=no",
        ],
        4,
    )
    .await
    .map_err(|e| format!("setting DNS server {dns}: {e}"))?;

    Ok(())
}

/// Runs a command, retrying while it fails.
async fn run_hidden_retry(args: &[&str], attempts: u32) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 0..attempts.max(1) {
        match run_hidden("netsh", args) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = e;
                if attempt + 1 < attempts.max(1) {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
            }
        }
    }
    Err(last)
}

/// Sends everything that is not more specific through the tunnel. 0.0.0.0 as
/// the next hop means "on link", which is what a point-to-point adapter
/// needs.
pub fn add_default_route(if_index: u32) -> Result<Route, String> {
    let idx = if_index.to_string();
    let r = Route {
        dest: "0.0.0.0".to_string(),
        mask: "0.0.0.0".to_string(),
        gateway: "0.0.0.0".to_string(),
        if_index,
    };
    if add_ip_forward(Ipv4Addr::UNSPECIFIED, 0, Ipv4Addr::UNSPECIFIED, if_index, 1).is_ok() {
        return Ok(r);
    }
    if run_hidden(
        "route",
        &[
            "add", "0.0.0.0", "mask", "0.0.0.0", "0.0.0.0", "metric", "1", "if", &idx,
        ],
    )
    .is_ok()
    {
        return Ok(r);
    }
    // Older builds reject a 0.0.0.0 next hop from route.exe; netsh takes
    // the same route as on-link.
    run_hidden(
        "netsh",
        &[
            "interface",
            "ipv4",
            "add",
            "route",
            "prefix=0.0.0.0/0",
            &format!("interface={idx}"),
            "nexthop=0.0.0.0",
            "metric=1",
            "store=active",
        ],
    )
    .map_err(|e| format!("adding the default route: {e}"))?;
    Ok(r)
}

/// Keeps one address (the VPN edge) outside the tunnel.
pub fn add_host_route(ip: Ipv4Addr, gateway: Ipv4Addr, if_index: u32) -> Result<Route, String> {
    let idx = if_index.to_string();
    let dest = ip.to_string();
    let gw = gateway.to_string();
    let r = Route {
        dest: dest.clone(),
        mask: "255.255.255.255".to_string(),
        gateway: gw.clone(),
        if_index,
    };
    match add_ip_forward(ip, 32, gateway, if_index, 1) {
        Ok(()) => Ok(r),
        Err(native_err) => {
            // Fall back to route.exe if the native call is rejected.
            run_hidden(
                "route",
                &[
                    "add",
                    &dest,
                    "mask",
                    "255.255.255.255",
                    &gw,
                    "metric",
                    "1",
                    "if",
                    &idx,
                ],
            )
            .map_err(|e| {
                format!("pinning {dest} to the physical gateway: {native_err} (fallback: {e})")
            })?;
            Ok(r)
        }
    }
}

/// Pins every local range to the physical gateway. Failures are collected
/// rather than fatal: a missing bypass degrades local access, but the tunnel
/// itself still works.
pub fn add_bypass_routes(gateway: Ipv4Addr, if_index: u32) -> (Vec<Route>, Vec<String>) {
    let mut added = Vec::new();
    let mut errs: Vec<String> = Vec::new();
    for (dest, mask) in LOCAL_PREFIXES {
        let gw = gateway.to_string();
        let native = dest
            .parse::<Ipv4Addr>()
            .ok()
            .zip(prefix_len_of(mask))
            .map(|(d, len)| add_ip_forward(d, len, gateway, if_index, 1));
        let ok = match native {
            Some(Ok(())) => true,
            _ => {
                let idx = if_index.to_string();
                run_hidden(
                    "route",
                    &["add", dest, "mask", mask, &gw, "metric", "1", "if", &idx],
                )
                .is_ok()
            }
        };
        if ok {
            added.push(Route {
                dest: dest.to_string(),
                mask: mask.to_string(),
                gateway: gw,
                if_index,
            });
        } else {
            errs.push(format!("{dest}/{mask}: could not add bypass route"));
        }
    }
    // Return the routes that did get installed even when some failed: on
    // teardown every route we added must be removed, or local traffic stays
    // pinned to the physical adapter after the tunnel is gone.
    (added, errs)
}

/// Block outbound IPv6 while TUN owns the default route. The adapter carries
/// IPv4 only; without this an IPv6-capable application would silently leave
/// the tunnel. The rule is removed on a clean teardown and at startup, so a
/// crash cannot leave the machine permanently without IPv6.
pub fn block_ipv6() -> Result<(), String> {
    // Deprecated: creating this firewall rule is unreliable on Windows
    // (the firewall engine rejects the IPv6 prefixes on some machines).
    // Kept only so older callers still clean up a rule left by an earlier
    // build; new code calls unblock_ipv6() directly.
    unblock_ipv6();
    Ok(())
}

/// Remove the IPv6 block rule. Safe to call when it does not exist.
pub fn unblock_ipv6() {
    let _ = run_hidden(
        "netsh",
        &[
            "advfirewall",
            "firewall",
            "delete",
            "rule",
            &format!("name=\"{IPV6_BLOCK_RULE}\""),
        ],
    );
}

/// REL-W-14: lower the IPv6 interface metric on our adapter, mirroring what
/// `set_address_native` does for IPv4. Without this Windows can keep the
/// automatically assigned IPv6 interface metric high enough that the
/// metric-1 `::/0` sinkhole route loses best-route selection to a physical
/// interface, silently leaking IPv6.
fn set_ipv6_interface_metric(if_index: u32, metric: u32) -> Result<(), String> {
    use windows::Win32::NetworkManagement::IpHelper::{
        ConvertInterfaceIndexToLuid, GetIpInterfaceEntry, SetIpInterfaceEntry, MIB_IPINTERFACE_ROW,
    };
    let mut luid = windows::Win32::NetworkManagement::Ndis::NET_LUID_LH::default();
    let rc = unsafe { ConvertInterfaceIndexToLuid(if_index, &mut luid) };
    if rc.0 != 0 {
        return Err(format!("ConvertInterfaceIndexToLuid: {}", rc.0));
    }
    let mut iface = MIB_IPINTERFACE_ROW {
        Family: windows::Win32::Networking::WinSock::ADDRESS_FAMILY(23),
        InterfaceLuid: luid,
        InterfaceIndex: if_index,
        ..Default::default()
    };
    let rc = unsafe { GetIpInterfaceEntry(&mut iface) };
    if rc.0 != 0 {
        return Err(format!("GetIpInterfaceEntry(v6): {}", rc.0));
    }
    iface.Metric = metric;
    iface.UseAutomaticMetric = false;
    let rc = unsafe { SetIpInterfaceEntry(&mut iface) };
    if rc.0 != 0 {
        return Err(format!("SetIpInterfaceEntry(v6 metric): {}", rc.0));
    }
    Ok(())
}

/// REL-W-14 / SEC-W-11: prove the IPv6 sinkhole actually wins best-route
/// selection rather than trusting that the route add took. Ask the OS which
/// interface it would use for a global-unicast IPv6 destination; if that is
/// not our adapter, IPv6 is still heading for the physical link.
fn ipv6_sinkhole_wins(if_index: u32) -> Result<bool, String> {
    use windows::Win32::NetworkManagement::IpHelper::{GetBestRoute2, MIB_IPFORWARD_ROW2};
    let destination = sock6(Ipv6Addr::new(0x2001, 0x4860, 0x4860, 0, 0, 0, 0, 0x8888));
    let mut best = MIB_IPFORWARD_ROW2::default();
    let mut source =
        unsafe { std::mem::zeroed::<windows::Win32::Networking::WinSock::SOCKADDR_INET>() };
    let rc = unsafe { GetBestRoute2(None, 0, None, &destination, 0, &mut best, &mut source) };
    if rc.0 != 0 {
        return Err(format!("GetBestRoute2(v6): {}", rc.0));
    }
    Ok(best.InterfaceIndex == if_index)
}

/// Installs the IPv6 sinkhole on the TUN adapter: ULA address + metric-1
/// default IPv6 route through the adapter. Removal (or process death, which
/// deletes the adapter and everything scoped to it) undoes it; an explicit
/// remove at teardown keeps clean disconnects tidy too.
/// Native sinkhole: ULA unicast address + ::/0 forward entry via IpHelper.
/// Returns Err for the caller to fall back to the netsh path.
fn add_ipv6_sinkhole_native(if_index: u32) -> Result<(), String> {
    use windows::Win32::NetworkManagement::IpHelper::{
        ConvertInterfaceIndexToLuid, CreateIpForwardEntry2, CreateUnicastIpAddressEntry,
        MIB_IPFORWARD_ROW2, MIB_UNICASTIPADDRESS_ROW,
    };
    use windows::Win32::Networking::WinSock::{IpPrefixOriginManual, MIB_IPPROTO_NETMGMT};
    let mut luid = windows::Win32::NetworkManagement::Ndis::NET_LUID_LH::default();
    let rc = unsafe { ConvertInterfaceIndexToLuid(if_index, &mut luid) };
    if rc.0 != 0 {
        return Err(format!("ConvertInterfaceIndexToLuid: {}", rc.0));
    }
    set_ipv6_interface_metric(if_index, 1)?;
    let addr_row = MIB_UNICASTIPADDRESS_ROW {
        Address: sock6(IPV6_SINKHOLE_ADDR),
        InterfaceLuid: luid,
        InterfaceIndex: if_index,
        PrefixOrigin: IpPrefixOriginManual,
        ValidLifetime: u32::MAX,
        PreferredLifetime: u32::MAX,
        OnLinkPrefixLength: 64,
        ..Default::default()
    };
    let rc = unsafe { CreateUnicastIpAddressEntry(&addr_row) };
    if rc.0 != 0 && rc.0 != 183 {
        return Err(format!("CreateUnicastIpAddressEntry(v6): {}", rc.0));
    }
    let fwd = MIB_IPFORWARD_ROW2 {
        InterfaceLuid: luid,
        InterfaceIndex: if_index,
        DestinationPrefix: windows::Win32::NetworkManagement::IpHelper::IP_ADDRESS_PREFIX {
            Prefix: sock6(Ipv6Addr::UNSPECIFIED),
            PrefixLength: 0,
        },
        NextHop: sock6(Ipv6Addr::UNSPECIFIED),
        ValidLifetime: u32::MAX,
        PreferredLifetime: u32::MAX,
        Metric: 1,
        Protocol: MIB_IPPROTO_NETMGMT,
        Immortal: true,
        ..Default::default()
    };
    let rc = unsafe { CreateIpForwardEntry2(&fwd) };
    if rc.0 != 0 && rc.0 != 5010 {
        return Err(format!("CreateIpForwardEntry2(v6 ::/0): {}", rc.0));
    }
    Ok(())
}

pub fn add_ipv6_sinkhole(if_index: u32) -> Result<(), String> {
    if let Err(native_err) = add_ipv6_sinkhole_native(if_index) {
        // PLT-W-06: interface index only — never the friendly name, which a
        // different adapter could share.
        let by_index = format!("interface={if_index}");
        let mut installed = false;
        for iface in [&by_index] {
            let addr = run_hidden(
                "netsh",
                &[
                    "interface",
                    "ipv6",
                    "add",
                    "address",
                    iface,
                    &format!("address={IPV6_SINKHOLE_ADDR}/64"),
                    "type=unicast",
                ],
            );
            if addr.is_err() {
                continue;
            }
            let route = run_hidden(
                "netsh",
                &[
                    "interface",
                    "ipv6",
                    "add",
                    "route",
                    "prefix=::/0",
                    iface,
                    "metric=1",
                ],
            );
            match route {
                Ok(()) => {
                    // Keep the IPv6 interface metric consistent with the
                    // native path (REL-W-14); best-effort, verification
                    // below decides whether the sinkhole actually wins.
                    let _ = run_hidden(
                        "netsh",
                        &["interface", "ipv6", "set", "interface", iface, "metric=1"],
                    );
                    installed = true;
                    break;
                }
                Err(e) => {
                    return Err(format!(
                        "native IPv6 sinkhole failed ({native_err}); adding the IPv6 sinkhole route: {e}"
                    ));
                }
            }
        }
        if !installed {
            return Err(format!(
                "adding the IPv6 sinkhole address: interface index was rejected (native: {native_err})"
            ));
        }
    }
    match ipv6_sinkhole_wins(if_index) {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!(
            "IPv6 sinkhole did not win best-route selection for interface {if_index} (IPv6 would leak to the physical link)"
        )),
        Err(e) => Err(format!("could not verify the IPv6 sinkhole route: {e}")),
    }
}

fn sock6_of(s: &windows::Win32::Networking::WinSock::SOCKADDR_INET) -> Option<Ipv6Addr> {
    unsafe {
        if s.si_family.0 != 23 {
            return None;
        }
        Some(Ipv6Addr::from(s.Ipv6.sin6_addr.u.Byte))
    }
}

/// Native sinkhole removal; Err → caller falls back to netsh-by-name.
fn remove_ipv6_sinkhole_native(if_index: u32) -> Result<(), String> {
    use windows::Win32::NetworkManagement::IpHelper::{
        ConvertInterfaceIndexToLuid, DeleteIpForwardEntry2, DeleteUnicastIpAddressEntry,
        FreeMibTable, GetIpForwardTable2, MIB_IPFORWARD_TABLE2, MIB_UNICASTIPADDRESS_ROW,
    };
    use windows::Win32::Networking::WinSock::{IpPrefixOriginManual, ADDRESS_FAMILY};
    let mut luid = windows::Win32::NetworkManagement::Ndis::NET_LUID_LH::default();
    let rc = unsafe { ConvertInterfaceIndexToLuid(if_index, &mut luid) };
    if rc.0 != 0 {
        return Err(format!("ConvertInterfaceIndexToLuid: {}", rc.0));
    }
    let addr_row = MIB_UNICASTIPADDRESS_ROW {
        Address: sock6(IPV6_SINKHOLE_ADDR),
        InterfaceLuid: luid,
        InterfaceIndex: if_index,
        PrefixOrigin: IpPrefixOriginManual,
        ValidLifetime: u32::MAX,
        PreferredLifetime: u32::MAX,
        OnLinkPrefixLength: 64,
        ..Default::default()
    };
    let rc = unsafe { DeleteUnicastIpAddressEntry(&addr_row) };
    if rc.0 != 0 && rc.0 != 1168 {
        return Err(format!("DeleteUnicastIpAddressEntry(v6): {}", rc.0));
    }
    // Forward entry: find the exact row in the v6 table and delete it.
    let mut table: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
    let rc = unsafe { GetIpForwardTable2(ADDRESS_FAMILY(23), &mut table) };
    if rc.0 != 0 || table.is_null() {
        return Err(format!("GetIpForwardTable2(v6): {}", rc.0));
    }
    let mut result = Ok(());
    unsafe {
        let count = (*table).NumEntries as usize;
        // SAFETY (CQ-W-15): same invariant as the IPv4 table walk above —
        // success + non-null checked, OS-reported count, copied before free.
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), count);
        for row in rows {
            if row.InterfaceIndex == if_index
                && row.DestinationPrefix.PrefixLength == 0
                && sock6_of(&row.DestinationPrefix.Prefix) == Some(Ipv6Addr::UNSPECIFIED)
                && sock6_of(&row.NextHop) == Some(Ipv6Addr::UNSPECIFIED)
            {
                let rc = DeleteIpForwardEntry2(row);
                if rc.0 != 0 && rc.0 != 1168 {
                    result = Err(format!("DeleteIpForwardEntry2(v6): {}", rc.0));
                }
                break;
            }
        }
        FreeMibTable(table.cast());
    }
    result
}

/// Removes the sinkhole address and route. Best-effort: after a crash the
/// adapter (and therefore both) is already gone.
/// PLT-W-06: remove the sinkhole on the adapter we own, addressed by
/// interface index only — a name lookup can hit a *different* adapter
/// that happens to share our name and strip its configuration instead.
pub fn remove_ipv6_sinkhole_for(if_index: u32) {
    if remove_ipv6_sinkhole_native(if_index).is_ok() {
        return;
    }
    let iface = format!("interface={if_index}");
    let _ = run_hidden(
        "netsh",
        &[
            "interface",
            "ipv6",
            "delete",
            "route",
            "prefix=::/0",
            &iface,
        ],
    );
    let _ = run_hidden(
        "netsh",
        &[
            "interface",
            "ipv6",
            "delete",
            "address",
            &iface,
            &format!("address={IPV6_SINKHOLE_ADDR}"),
        ],
    );
}

/// Recovery-path removal (post-crash startup): our adapter died with the
/// old process, so name resolution is the only option — and if no adapter
/// carries our name there is nothing of ours left to remove.
pub fn remove_ipv6_sinkhole() {
    if let Some(adapter) = find_interface(ADAPTER_NAME) {
        remove_ipv6_sinkhole_for(adapter.if_index);
    }
}

/// Whether any non-TUN adapter currently holds a global IPv6 address
/// (2000::/3). Used only to decide whether a failed sinkhole install is
/// worth warning about: with no global IPv6 there is nothing to leak.
pub fn has_global_ipv6() -> bool {
    use windows::Win32::Foundation::ERROR_BUFFER_OVERFLOW;
    use windows::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, IP_ADAPTER_ADDRESSES_LH,
    };

    const AF_INET6: u32 = 23;
    let mut size: u32 = 16 * 1024;
    for _ in 0..4 {
        let words = (size as usize).div_ceil(8).max(16);
        let mut buf = vec![0u64; words];
        let ret = unsafe {
            GetAdaptersAddresses(
                AF_INET6,
                windows::Win32::NetworkManagement::IpHelper::GET_ADAPTERS_ADDRESSES_FLAGS(0),
                None,
                Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
                &mut size,
            )
        };
        if ret == 0 {
            return adapters_have_global_ipv6(&buf);
        }
        if ret != ERROR_BUFFER_OVERFLOW.0 {
            return false;
        }
    }
    false
}

fn adapters_have_global_ipv6(buf: &[u64]) -> bool {
    use windows::Win32::NetworkManagement::IpHelper::IP_ADAPTER_ADDRESSES_LH;

    unsafe {
        let mut cur = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !cur.is_null() {
            let a = &*cur;
            if a.FriendlyName.to_string().unwrap_or_default() != ADAPTER_NAME {
                let mut u = a.FirstUnicastAddress;
                while !u.is_null() {
                    if let Some(IpAddr::V6(v6)) = sockaddr_any(&(*u).Address) {
                        // 2000::/3 global unicast (excludes loopback,
                        // link-local fe80::/10, ULA fd00::/8).
                        if v6.segments()[0] & 0xe000 == 0x2000 {
                            return true;
                        }
                    }
                    u = (*u).Next;
                }
            }
            cur = a.Next;
        }
    }
    false
}

/// NRPT rule forcing every DNS query through the tunnel resolver. Without
/// it, Windows Smart Multi-Homed Name Resolution races queries across all
/// interfaces (including physical DHCP DNS) and leaks names off-tunnel.
/// Installed via PowerShell `Add-DnsClientNrptRule` (the old `netsh namespace
/// add rule` does not exist on Windows), tagged by both `DisplayName` and
/// `Comment` so `remove_nrpt_rule` only ever touches our own rule.
pub const NRPT_RULE_NAME: &str = "TodnetDnsAll";
pub const NRPT_RULE_COMMENT: &str = "TodnetDnsAll-v1 (removed on disconnect)";

fn nrpt_diag() -> &'static parking_lot::Mutex<(Option<bool>, Option<String>)> {
    static DIAG: std::sync::OnceLock<parking_lot::Mutex<(Option<bool>, Option<String>)>> =
        std::sync::OnceLock::new();
    DIAG.get_or_init(|| parking_lot::Mutex::new((None, None)))
}

/// Latest NRPT status for `/api/diagnostics`: `(Some(true), None)` when
/// installed, `(Some(false), Some(reason))` when installation failed, or
/// `(None, None)` when not attempted yet.
pub fn nrpt_diagnostics() -> (Option<bool>, Option<String>) {
    nrpt_diag().lock().clone()
}

fn set_nrpt_diagnostics(installed: Option<bool>, detail: Option<String>) {
    *nrpt_diag().lock() = (installed, detail);
}

fn nrpt_add_script(dns_server: Ipv4Addr) -> String {
    format!(
        "Add-DnsClientNrptRule -Namespace '.' -NameServers '{dns_server}' -DisplayName '{NRPT_RULE_NAME}' -Comment '{NRPT_RULE_COMMENT}' -ErrorAction Stop"
    )
}

fn nrpt_remove_script() -> String {
    format!(
        "Get-DnsClientNrptRule -ErrorAction SilentlyContinue | Where-Object {{ $_.DisplayName -eq '{NRPT_RULE_NAME}' -and $_.Comment -eq '{NRPT_RULE_COMMENT}' }} | Remove-DnsClientNrptRule -Force -ErrorAction SilentlyContinue"
    )
}

pub fn add_nrpt_rule() -> Result<(), String> {
    // Delete any leftover rule owned by us first so a crashed run cannot
    // leave duplicate rules behind.
    remove_nrpt_rule();
    let script = nrpt_add_script(DNS_ADDRESS);
    match run_hidden(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-Command", &script],
    ) {
        Ok(()) => {
            set_nrpt_diagnostics(Some(true), None);
            Ok(())
        }
        Err(e) => {
            set_nrpt_diagnostics(Some(false), Some(e.clone()));
            Err(e)
        }
    }
}

pub fn remove_nrpt_rule() {
    let script = nrpt_remove_script();
    let _ = run_hidden(
        "powershell",
        &["-NoProfile", "-NonInteractive", "-Command", &script],
    );
    set_nrpt_diagnostics(None, None);
}

/// Parse a persisted suppressed-route snapshot. Err on any corruption
/// (bad JSON, unparsable gateway) so the caller keeps the file for the next
/// launch instead of silently discarding the only record (REL-W-18).
fn parse_persisted_routes(bytes: &[u8]) -> Result<Vec<DefaultRoute>, String> {
    let saved: Vec<PersistedRoute> =
        serde_json::from_slice(bytes).map_err(|e| format!("invalid snapshot: {e}"))?;
    let mut routes = Vec::with_capacity(saved.len());
    for r in saved {
        let gw = r
            .gateway
            .parse::<Ipv4Addr>()
            .map_err(|e| format!("invalid gateway {:?} in snapshot: {e}", r.gateway))?;
        routes.push(DefaultRoute {
            if_index: r.if_index,
            gateway: gw,
            metric: r.metric,
        });
    }
    Ok(routes)
}

/// REL-W-18: the snapshot may be deleted only when every route was restored.
fn snapshot_fully_restored(results: &[bool]) -> bool {
    results.iter().all(|r| *r)
}

/// Remove block rules left behind by a previous crashed process, and restore
/// any physical default routes suppressed by a kill-switch block.
/// REL-W-18: the snapshot file is deleted only when it parsed and every
/// restore succeeded; a corrupt file or a failed restore keeps it (and logs
/// an error) so the next launch retries — restore is idempotent.
pub fn recover_block_rules() {
    unblock_ipv6();
    remove_ipv6_sinkhole();
    remove_nrpt_rule();
    let path = tod_core::appdir::path(KILLSWITCH_RESTORE_FILE);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            tod_core::log::error_at(
                tod_core::log::Layer::Network,
                format!("could not read the kill-switch route snapshot ({e}); keeping it for the next launch"),
            );
            return;
        }
    };
    let saved = match parse_persisted_routes(&bytes) {
        Ok(saved) => saved,
        Err(e) => {
            tod_core::log::error_at(
                tod_core::log::Layer::Network,
                format!("kill-switch route snapshot is unusable ({e}); keeping {KILLSWITCH_RESTORE_FILE} so the suppressed routes are not forgotten"),
            );
            return;
        }
    };
    let mut results = Vec::with_capacity(saved.len());
    for dr in &saved {
        let ok = dr.restore();
        if ok {
            tod_core::log::info_at(
                tod_core::log::Layer::Network,
                format!(
                    "recovered suppressed default route on if={} via {}",
                    dr.if_index, dr.gateway
                ),
            );
        } else {
            tod_core::log::error_at(
                tod_core::log::Layer::Network,
                format!(
                    "could not restore suppressed default route on if={} via {}; snapshot kept for the next launch",
                    dr.if_index, dr.gateway
                ),
            );
        }
        results.push(ok);
    }
    if snapshot_fully_restored(&results) {
        let _ = std::fs::remove_file(&path);
    }
}

/// SPD-W-05: bounded concurrency for resolving bypass domains at connect.
const BYPASS_RESOLVE_FANOUT: usize = 8;
const BYPASS_RESOLVE_TIMEOUT: Duration = Duration::from_secs(2);

/// Maps `items` through `f` with at most `fanout` futures in flight at once.
/// Results keep the item that produced them but arrive in completion order.
async fn map_concurrent<T, R, F, Fut>(items: Vec<T>, fanout: usize, f: F) -> Vec<(T, R)>
where
    T: Clone + Send,
    F: Fn(T) -> Fut,
    Fut: std::future::Future<Output = R>,
{
    use futures::StreamExt;
    futures::stream::iter(items)
        .map(move |item| {
            let fut = f(item.clone());
            async move { (item, fut.await) }
        })
        .buffer_unordered(fanout.max(1))
        .collect()
        .await
}

/// Extracts the unique resolvable domain names from a bypass list. Wildcards,
/// trailing dots, IP literals and duplicates are skipped up front so the same
/// name is never resolved or pinned twice.
fn bypass_hostnames(hosts: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut names = Vec::new();
    for raw in hosts {
        let host = raw.trim().trim_start_matches("*.").trim_end_matches('.');
        if host.is_empty() || !host.contains('.') || host.parse::<IpAddr>().is_ok() {
            continue;
        }
        if seen.insert(host.to_ascii_lowercase()) {
            names.push(host.to_string());
        }
    }
    names
}

async fn resolve_bypass_host(host: String) -> Result<Vec<IpAddr>, String> {
    let resolve = tokio::net::lookup_host(format!("{host}:0"));
    match tokio::time::timeout(BYPASS_RESOLVE_TIMEOUT, resolve).await {
        Ok(Ok(addrs)) => Ok(addrs.map(|addr| addr.ip()).collect()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("lookup timed out".to_string()),
    }
}

/// Resolve configured bypass domains before DNS moves into the tunnel and pin
/// their IPv4 addresses to the physical gateway. TUN packets arrive as bare
/// IPs, so host-name bypass rules cannot be matched at packet time; this
/// pins the addresses those names had when the tunnel came up.
pub async fn pin_bypass_hosts(hosts: &[String], gateway: Ipv4Addr, if_index: u32) -> Vec<Route> {
    let hostnames = bypass_hostnames(hosts);
    if hostnames.is_empty() {
        return Vec::new();
    }
    let resolved = map_concurrent(hostnames, BYPASS_RESOLVE_FANOUT, resolve_bypass_host).await;
    let mut addresses: Vec<(String, Ipv4Addr)> = Vec::new();
    let mut seen_addrs = std::collections::HashSet::new();
    for (host, result) in resolved {
        let addrs = match result {
            Ok(addrs) => addrs,
            Err(e) => {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Network,
                    format!("tun: could not resolve bypass domain {host} while connecting: {e}"),
                );
                continue;
            }
        };
        for addr in addrs {
            let v4 = match addr {
                IpAddr::V4(v) => v,
                IpAddr::V6(v) => match v.to_ipv4_mapped() {
                    Some(v) => v,
                    None => continue,
                },
            };
            // Local ranges are already pinned by add_bypass_routes.
            if crate::bypass::is_private_ip(v4.into()) {
                continue;
            }
            if seen_addrs.insert(v4) {
                addresses.push((host.clone(), v4));
            }
        }
    }
    if addresses.is_empty() {
        return Vec::new();
    }
    // Use the native IpHelper route primitive (subprocess fallback only when
    // the API rejects the route) and keep the blocking calls off the async
    // worker. All pins are still installed before the default route moves.
    tokio::task::spawn_blocking(move || {
        let mut added = Vec::new();
        for (host, v4) in addresses {
            match add_host_route(v4, gateway, if_index) {
                Ok(route) => added.push(route),
                Err(e) => tod_core::log::warn_at(
                    tod_core::log::Layer::Network,
                    format!("tun: could not pin bypass host {host} ({v4}): {e}"),
                ),
            }
        }
        if !added.is_empty() {
            // SEC-W-09: bypass host pins stay direct for the whole session and
            // may cover shared CDN IPs; reconnect to refresh after DNS moves.
            tod_core::log::warn_at(
                tod_core::log::Layer::Security,
                format!(
                    "tun: pinned {} bypass IPv4 route(s) for this session (shared CDN IPs bypass the tunnel until disconnect)",
                    added.len()
                ),
            );
        }
        added
    })
    .await
    .unwrap_or_default()
}

/// Clears the resolver cache so stale answers stop pointing at addresses that
/// only existed while the tunnel was up.
pub fn flush_dns() {
    // Native dnsapi flush (linked directly: the windows crate does not
    // surface DnsFlushResolverCache); ipconfig.exe only as fallback.
    windows::core::link!(
        "dnsapi.dll" "system"
        fn DnsFlushResolverCache() -> u32
    );
    let rc = unsafe { DnsFlushResolverCache() };
    if rc != 0 {
        let _ = run_hidden("ipconfig", &["/flushdns"]);
    }
}

/// The short form logged at connect time.
pub fn local_ranges_summary(routes: &[Route]) -> String {
    let mut parts = Vec::with_capacity(routes.len());
    for r in routes {
        if r.dest == "255.255.255.255" {
            parts.push("broadcast".to_string());
            continue;
        }
        parts.push(format!("{}/{}", r.dest, mask_to_bits(&r.mask)));
    }
    parts.join(" ")
}

/// Renders a dotted mask as a prefix length.
fn mask_to_bits(mask: &str) -> String {
    match mask.parse::<Ipv4Addr>() {
        Ok(ip) => {
            let bits = u32::from(ip);
            let ones = bits.count_ones();
            format!("{ones}")
        }
        Err(_) => mask.to_string(),
    }
}

/// A one-line description of the resolver table, for the connect log.
pub fn resolver_table() -> String {
    let adapters = match list_adapters() {
        Ok(a) => a,
        Err(e) => return format!("unavailable: {e}"),
    };
    let mut parts = Vec::new();
    for a in adapters {
        if a.dns.is_empty() {
            continue;
        }
        let state = if a.up { " up" } else { "" };
        let ips: Vec<String> = a.dns.iter().map(|i| i.to_string()).collect();
        parts.push(format!(
            "{}(metric={}{})=[{}]",
            a.name,
            a.metric,
            state,
            ips.join(",")
        ));
    }
    if parts.is_empty() {
        return "no adapter has a resolver configured".to_string();
    }
    parts.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "CQ-W-06: queries the live Windows adapter table"]
    fn enumerates_the_adapters() {
        let adapters = list_adapters().expect("adapters");
        assert!(!adapters.is_empty(), "Windows reported no adapters");
        for a in &adapters {
            assert!(!a.name.is_empty());
        }
    }

    #[test]
    fn physical_availability_predicate_excludes_tunnel_loopback_down_and_gatewayless() {
        // REL-W-02: availability must go false when only the tunnel adapter
        // or a gateway-less interface remains — never derive it from the
        // cached last gateway.
        let mk = |name: &str, up: bool, if_type: u32, gateway: Option<Ipv4Addr>| AdapterInfo {
            name: name.to_string(),
            if_index: 1,
            metric: 1,
            up,
            if_type,
            gateway,
            ipv4_addrs: Vec::new(),
            dns: Vec::new(),
        };
        let gw = Some(Ipv4Addr::new(192, 168, 1, 1));
        assert!(!adapter_counts_as_physical(
            &mk(ADAPTER_NAME, true, 131, gw),
            ADAPTER_NAME
        ));
        assert!(!adapter_counts_as_physical(
            &mk("Loopback", true, 24, gw),
            ADAPTER_NAME
        ));
        assert!(!adapter_counts_as_physical(
            &mk("Wi-Fi", false, 71, gw),
            ADAPTER_NAME
        ));
        assert!(!adapter_counts_as_physical(
            &mk("Wi-Fi", true, 71, None),
            ADAPTER_NAME
        ));
        assert!(adapter_counts_as_physical(
            &mk("Wi-Fi", true, 71, gw),
            ADAPTER_NAME
        ));
    }

    #[test]
    fn persisted_route_snapshot_parses_and_rejects_corruption() {
        // REL-W-18: a valid snapshot round-trips; corrupt JSON / a bad
        // gateway must error so recover_block_rules keeps the file.
        let good = br#"[{"if_index":7,"gateway":"192.168.1.1","metric":25}]"#;
        let routes = parse_persisted_routes(good).expect("valid snapshot");
        assert_eq!(routes.len(), 1);
        assert_eq!(routes[0].if_index, 7);
        assert_eq!(routes[0].gateway, Ipv4Addr::new(192, 168, 1, 1));
        assert_eq!(routes[0].metric, 25);
        assert!(parse_persisted_routes(b"not json").is_err());
        assert!(
            parse_persisted_routes(br#"[{"if_index":7,"gateway":"999.1.1.1","metric":25}]"#)
                .is_err()
        );
        assert!(parse_persisted_routes(b"[]").expect("empty").is_empty());
    }

    #[test]
    fn snapshot_is_deleted_only_when_every_restore_succeeded() {
        // REL-W-18: any failed restore keeps the snapshot for next launch.
        assert!(snapshot_fully_restored(&[]));
        assert!(snapshot_fully_restored(&[true, true]));
        assert!(!snapshot_fully_restored(&[true, false]));
        assert!(!snapshot_fully_restored(&[false]));
    }

    #[test]
    #[ignore = "CQ-W-06: queries the live Windows routing table"]
    fn finds_the_physical_gateway() {
        // A machine with a default route is the normal case; the assertion
        // is only that the lookup does not panic and does not pick the
        // tunnel's own adapter.
        if let Ok((gw, idx)) = physical_gateway(ADAPTER_NAME) {
            assert!(!gw.is_unspecified());
            assert!(idx > 0);
        }
    }

    #[test]
    fn bypass_hostnames_normalize_dedupe_and_skip_ip_literals() {
        let raw = vec![
            "*.Example.COM.".to_string(),
            "example.com".to_string(),
            "  ".to_string(),
            "192.0.2.10".to_string(),
            "cdn.example.org".to_string(),
            "*.cdn.example.org".to_string(),
        ];
        assert_eq!(
            bypass_hostnames(&raw),
            vec!["Example.COM".to_string(), "cdn.example.org".to_string()]
        );
    }

    #[tokio::test]
    async fn map_concurrent_respects_fanout_and_runs_in_parallel() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let counter = in_flight.clone();
        let peak = max_in_flight.clone();
        let started = tokio::time::Instant::now();
        let results = map_concurrent(vec![1u32, 2, 3, 4, 5, 6], 3, move |item| {
            let counter = counter.clone();
            let peak = peak.clone();
            async move {
                let now = counter.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(80)).await;
                counter.fetch_sub(1, Ordering::SeqCst);
                item * 10
            }
        })
        .await;
        let elapsed = started.elapsed();
        assert_eq!(results.len(), 6);
        let mut values: Vec<u32> = results.iter().map(|(_, value)| *value).collect();
        values.sort_unstable();
        assert_eq!(values, vec![10, 20, 30, 40, 50, 60]);
        assert!(
            max_in_flight.load(Ordering::SeqCst) <= 3,
            "fan-out cap exceeded"
        );
        assert!(
            max_in_flight.load(Ordering::SeqCst) >= 2,
            "lookups were serialised"
        );
        // 6 items at 80 ms each with fan-out 3: two waves, well below the
        // ~480 ms a sequential loop would take.
        assert!(
            elapsed < Duration::from_millis(350),
            "map_concurrent ran sequentially: {elapsed:?}"
        );
    }

    #[test]
    fn nrpt_scripts_tag_and_scope_only_our_rule() {
        let add = nrpt_add_script(Ipv4Addr::new(198, 18, 0, 2));
        assert!(add.contains("Add-DnsClientNrptRule"));
        assert!(add.contains("-Namespace '.'"));
        assert!(add.contains("-NameServers '198.18.0.2'"));
        assert!(add.contains(&format!("-DisplayName '{NRPT_RULE_NAME}'")));
        assert!(add.contains(&format!("-Comment '{NRPT_RULE_COMMENT}'")));
        assert!(add.contains("-ErrorAction Stop"));

        let remove = nrpt_remove_script();
        assert!(remove.contains("Get-DnsClientNrptRule"));
        assert!(remove.contains(&format!("$_.DisplayName -eq '{NRPT_RULE_NAME}'")));
        assert!(remove.contains(&format!("$_.Comment -eq '{NRPT_RULE_COMMENT}'")));
        assert!(remove.contains("Remove-DnsClientNrptRule -Force"));

        set_nrpt_diagnostics(Some(false), Some("access denied".to_string()));
        assert_eq!(
            nrpt_diagnostics(),
            (Some(false), Some("access denied".to_string()))
        );
        set_nrpt_diagnostics(None, None);
    }

    #[test]
    fn existing_ipv4_match_requires_same_address_and_prefix() {
        let ip = Ipv4Addr::new(198, 18, 0, 1);
        assert!(existing_ipv4_matches(ip, 15, ip, 15));
        assert!(!existing_ipv4_matches(ip, 24, ip, 15));
        assert!(!existing_ipv4_matches(
            Ipv4Addr::new(198, 18, 0, 2),
            15,
            ip,
            15
        ));
    }

    #[test]
    fn system_program_resolves_powershell_full_path() {
        let ps = system_program("powershell");
        let text = ps.to_string_lossy().to_ascii_lowercase();
        assert!(
            text.ends_with(r"windowspowershell\v1.0\powershell.exe"),
            "unexpected powershell path: {text}"
        );
        assert!(
            ps.exists(),
            "resolved powershell path does not exist: {text}"
        );
    }
}
