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

impl Route {
    /// Best-effort removal; a route that is already gone is not an error.
    pub fn remove(&self) {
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
/// internet: RFC 1918, link-local, CGNAT, multicast and broadcast. A VPN
/// must never send these to the exit node — the edge refuses them ("Destination
/// IP Prohibited") and the user loses their NAS, printer or router admin page
/// while connected.
const LOCAL_PREFIXES: [(&str, &str); 8] = [
    ("10.0.0.0", "255.0.0.0"),
    ("172.16.0.0", "255.240.0.0"),
    ("192.168.0.0", "255.255.0.0"),
    ("169.254.0.0", "255.255.0.0"),
    ("100.64.0.0", "255.192.0.0"),
    ("192.0.0.0", "255.255.255.0"),
    ("224.0.0.0", "240.0.0.0"),
    ("255.255.255.255", "255.255.255.255"),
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

    /// Put the route back when the block is lifted.
    pub fn restore(&self) {
        let idx = self.if_index.to_string();
        let gw = self.gateway.to_string();
        let metric = self.metric.to_string();
        let _ = run_hidden(
            "route",
            &[
                "add", "0.0.0.0", "mask", "0.0.0.0", &gw, "metric", &metric, "if", &idx,
            ],
        );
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
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0u16; 260];
    let len = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    let dir = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
    PathBuf::from(dir).join(name)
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
    let spawn = || {
        std::process::Command::new(&exe)
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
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

/// Finds the interface that currently carries the default route, leaving out
/// the tunnel's own adapter.
pub fn physical_gateway(exclude: &str) -> Result<(Ipv4Addr, u32), String> {
    let adapters = list_adapters()?;
    let mut best: Option<&AdapterInfo> = None;
    for a in &adapters {
        if a.name == exclude || !a.up || a.gateway.is_none() {
            continue;
        }
        if best.is_none() || a.metric < best.unwrap().metric {
            best = Some(a);
        }
    }
    let best = best.ok_or_else(|| "no interface with a default gateway was found".to_string())?;
    Ok((best.gateway.unwrap(), best.if_index))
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
    .map_err(|e| format!("pinning {dest} to the physical gateway: {e}"))?;
    Ok(r)
}

/// Pins every local range to the physical gateway. Failures are collected
/// rather than fatal: a missing bypass degrades local access, but the tunnel
/// itself still works.
pub fn add_bypass_routes(gateway: Ipv4Addr, if_index: u32) -> (Vec<Route>, Vec<String>) {
    let mut added = Vec::new();
    let mut errs: Vec<String> = Vec::new();
    for (dest, mask) in LOCAL_PREFIXES {
        let idx = if_index.to_string();
        let gw = gateway.to_string();
        match run_hidden(
            "route",
            &["add", dest, "mask", mask, &gw, "metric", "1", "if", &idx],
        ) {
            Ok(()) => added.push(Route {
                dest: dest.to_string(),
                mask: mask.to_string(),
                gateway: gw,
                if_index,
            }),
            Err(e) => errs.push(format!("{dest}/{mask}: {e}")),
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

/// Installs the IPv6 sinkhole on the TUN adapter: ULA address + metric-1
/// default IPv6 route through the adapter. Removal (or process death, which
/// deletes the adapter and everything scoped to it) undoes it; an explicit
/// remove at teardown keeps clean disconnects tidy too.
pub fn add_ipv6_sinkhole() -> Result<(), String> {
    let iface = format!("interface={ADAPTER_NAME}");
    run_hidden(
        "netsh",
        &[
            "interface",
            "ipv6",
            "add",
            "address",
            &iface,
            &format!("address={IPV6_SINKHOLE_ADDR}/64"),
            "type=unicast",
        ],
    )
    .map_err(|e| format!("adding the IPv6 sinkhole address: {e}"))?;
    run_hidden(
        "netsh",
        &[
            "interface",
            "ipv6",
            "add",
            "route",
            "prefix=::/0",
            &iface,
            "metric=1",
        ],
    )
    .map_err(|e| format!("adding the IPv6 sinkhole route: {e}"))
}

/// Removes the sinkhole address and route. Best-effort: after a crash the
/// adapter (and therefore both) is already gone.
pub fn remove_ipv6_sinkhole() {
    let iface = format!("interface={ADAPTER_NAME}");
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

/// Remove block rules left behind by a previous crashed process, and restore
/// any physical default routes suppressed by a kill-switch block.
pub fn recover_block_rules() {
    unblock_ipv6();
    remove_ipv6_sinkhole();
    let path = tod_core::appdir::path(KILLSWITCH_RESTORE_FILE);
    if let Ok(bytes) = std::fs::read(&path) {
        if let Ok(saved) = serde_json::from_slice::<Vec<PersistedRoute>>(&bytes) {
            for r in saved {
                if let Ok(gw) = r.gateway.parse::<Ipv4Addr>() {
                    let dr = DefaultRoute {
                        if_index: r.if_index,
                        gateway: gw,
                        metric: r.metric,
                    };
                    dr.restore();
                    tod_core::log::info_at(
                        tod_core::log::Layer::Network,
                        format!(
                            "recovered suppressed default route on if={} via {}",
                            dr.if_index, dr.gateway
                        ),
                    );
                }
            }
        }
        let _ = std::fs::remove_file(path);
    }
}

/// Resolve configured bypass domains before DNS moves into the tunnel and pin
/// their IPv4 addresses to the physical gateway. TUN packets arrive as bare
/// IPs, so host-name bypass rules cannot be matched at packet time; this
/// pins the addresses those names had when the tunnel came up.
pub async fn pin_bypass_hosts(hosts: &[String], gateway: Ipv4Addr, if_index: u32) -> Vec<Route> {
    let mut added = Vec::new();
    for raw in hosts {
        let host = raw.trim().trim_start_matches("*.").trim_end_matches('.');
        if host.is_empty() || host.parse::<IpAddr>().is_ok() {
            continue;
        }
        let resolve = tokio::net::lookup_host(format!("{host}:0"));
        let Ok(Ok(addrs)) = tokio::time::timeout(Duration::from_secs(2), resolve).await else {
            tod_core::log::warn_at(
                tod_core::log::Layer::Network,
                format!("tun: could not resolve bypass domain {host} while connecting"),
            );
            continue;
        };
        for addr in addrs {
            let v4 = match addr.ip() {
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
            let idx = if_index.to_string();
            let gw = gateway.to_string();
            let dest = v4.to_string();
            match run_hidden(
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
            ) {
                Ok(()) => added.push(Route {
                    dest,
                    mask: "255.255.255.255".to_string(),
                    gateway: gw,
                    if_index,
                }),
                Err(e) => tod_core::log::warn_at(
                    tod_core::log::Layer::Network,
                    format!("tun: could not pin bypass host {host} ({v4}): {e}"),
                ),
            }
        }
    }
    added
}

/// Clears the resolver cache so stale answers stop pointing at addresses that
/// only existed while the tunnel was up.
pub fn flush_dns() {
    let _ = run_hidden("ipconfig", &["/flushdns"]);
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
    fn enumerates_the_adapters() {
        let adapters = list_adapters().expect("adapters");
        assert!(!adapters.is_empty(), "Windows reported no adapters");
        for a in &adapters {
            assert!(!a.name.is_empty());
        }
    }

    #[test]
    fn finds_the_physical_gateway() {
        // A machine with a default route is the normal case; the assertion
        // is only that the lookup does not panic and does not pick the
        // tunnel's own adapter.
        if let Ok((gw, idx)) = physical_gateway(ADAPTER_NAME) {
            assert!(!gw.is_unspecified());
            assert!(idx > 0);
        }
    }
}
