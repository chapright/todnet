//! TUN mode (Windows, administrator only).
//!
//! Mirrors Go `internal/tun`: a virtual adapter carries every IPv4 packet the
//! machine sends, a userspace TCP/IP stack (`ipstack`) terminates TCP, and
//! every connection is dialled through the live MASQUE session. DNS is the
//! one UDP protocol the tunnel cannot carry, so it is answered by a
//! DNS-over-HTTPS relay that runs *inside* the tunnel; every other UDP
//! datagram is refused with an ICMP port-unreachable so clients fall back to
//! TCP at once.
//!
//! The adapter driver is WireGuard's signed `wintun.dll`, embedded and
//! unpacked by absolute path (like the Go build). Asking the loader for a
//! bare "wintun.dll" is not safe: the system search order ends in PATH, where
//! something like Cloudflare WARP ships its own `wintun.dll`, and
//! wintun-bindings refuses to load anyone else's signature.
//!
//! On Android, `android.rs` provides the system-wide TUN forwarder backed by
//! `TodnetVpnService`. On other non-Windows targets this is a stub that
//! returns an explicit unsupported error.

use std::sync::Arc;

use crate::engine::Dialer;
use crate::stats::Stats;

#[cfg(target_os = "windows")]
use tokio::io::AsyncWrite;

#[cfg(target_os = "android")]
pub mod android;
#[cfg(any(target_os = "windows", target_os = "android"))]
pub mod dns;
#[cfg(any(target_os = "windows", target_os = "android"))]
pub mod icmp;
#[cfg(target_os = "windows")]
pub mod netcfg;

/// WireGuard's own signed driver, bundled with this client.
#[cfg(target_os = "windows")]
static ACTIVE_TUN_IF_INDEX: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Returns the interface index of the currently active Windows TUN adapter,
/// or `0` when none is up. Used by the OS network-change watcher to ignore
/// events caused by our own adapter.
#[cfg(target_os = "windows")]
pub(crate) fn active_tun_if_index() -> u32 {
    ACTIVE_TUN_IF_INDEX.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(target_os = "windows")]
fn clear_active_tun_if_index(if_index: u32) {
    let _ = ACTIVE_TUN_IF_INDEX.compare_exchange(
        if_index,
        0,
        std::sync::atomic::Ordering::Relaxed,
        std::sync::atomic::Ordering::Relaxed,
    );
}

#[cfg(target_os = "windows")]
const WINTUN_DLL: &[u8] = include_bytes!("../../assets/wintun_amd64.dll");

#[cfg(target_os = "windows")]
fn wintun_sha256_matches(path: &std::path::Path) -> bool {
    use sha2::{Digest, Sha256};
    // Hash the embedded DLL once per process instead of on every connect.
    static EMBEDDED_DIGEST: std::sync::OnceLock<[u8; 32]> = std::sync::OnceLock::new();
    let expected = EMBEDDED_DIGEST.get_or_init(|| Sha256::digest(WINTUN_DLL).into());
    let Ok(existing) = std::fs::read(path) else {
        return false;
    };
    Sha256::digest(&existing).as_slice() == expected.as_slice()
}

#[cfg(target_os = "windows")]
fn program_data_wintun_path() -> Option<std::path::PathBuf> {
    let base = std::env::var_os("PROGRAMDATA")?;
    Some(
        std::path::PathBuf::from(base)
            .join("Todnet")
            .join("wintun.dll"),
    )
}

#[cfg(target_os = "windows")]
fn ensure_wintun_dll() -> Result<std::path::PathBuf, String> {
    // Stage the DLL under %ProgramData%\Todnet (admin-owned ACLs: standard
    // users can read/execute but not replace) instead of the user-writable
    // profile dir, closing the verify->load TOCTOU window for unprivileged
    // tampering. Fall back to the profile dir when ProgramData is not
    // writable (non-elevated runs); the SHA-256 check below still applies.
    let path = program_data_wintun_path()
        .filter(|candidate| {
            candidate
                .parent()
                .is_some_and(|dir| std::fs::create_dir_all(dir).is_ok())
        })
        .unwrap_or_else(|| tod_core::appdir::path("wintun.dll"));
    if wintun_sha256_matches(&path) {
        return Ok(path);
    }

    let tmp = path.with_extension("dll.new");
    std::fs::write(&tmp, WINTUN_DLL).map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::DataLink,
            format!("could not unpack wintun.dll: {e}"),
        );
        format!("unpacking wintun.dll: {e}")
    })?;
    if std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        if wintun_sha256_matches(&path) {
            return Ok(path);
        }
        tod_core::log::error_at(
            tod_core::log::Layer::DataLink,
            "could not install verified wintun.dll (existing file hash mismatch or locked)",
        );
        return Err("installing verified wintun.dll failed".to_string());
    }
    Ok(path)
}

/// A competing default route suppressed by the kill switch. On Windows this
/// is the real route record; elsewhere TUN does not exist and the type is a
/// placeholder so engine code stays platform-neutral.
#[cfg(target_os = "windows")]
pub type SuppressedRoute = netcfg::DefaultRoute;
#[cfg(not(target_os = "windows"))]
pub type SuppressedRoute = ();

/// Put a suppressed competing default route back (see
/// `TunHandle::take_suppressed_routes`).
pub fn restore_suppressed_route(route: &SuppressedRoute) -> bool {
    #[cfg(target_os = "windows")]
    {
        route.restore()
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = route;
        true
    }
}

pub struct TunHandle {
    adapter_name: String,
    adapter_ip: String,
    task: Option<tokio::task::JoinHandle<()>>,
    shutdown: tokio::sync::watch::Sender<bool>,
    #[cfg(target_os = "windows")]
    routes: Arc<parking_lot::Mutex<Vec<netcfg::Route>>>,
    /// Per-flow bypass pins; the network-change watcher refreshes their
    /// cached gateway/routes when the physical network changes.
    #[cfg(target_os = "windows")]
    dest_pins: Arc<DestPins>,
    #[cfg(target_os = "windows")]
    if_index: u32,
    /// Default routes on other adapters, removed while the kill switch is
    /// active and restored when the block is lifted.
    #[cfg(target_os = "windows")]
    suppressed_routes: parking_lot::Mutex<Vec<netcfg::DefaultRoute>>,
    /// Keeps the Wintun adapter session alive while forwarding is stopped.
    ///
    /// The forwarder owns the device reader and writer; when it returns, both
    /// are dropped, `Session::drop` calls `WintunEndSession`, the last
    /// `Arc<Adapter>` goes away and Windows removes the interface *and its
    /// routes*. Holding one writer handle here is what makes the kill switch
    /// fail closed: the adapter stays registered and the default route keeps
    /// pointing at it, while `forward_loop` drains and drops every packet.
    #[cfg(target_os = "windows")]
    #[allow(dead_code)] // held for its Drop side effect, by design
    adapter_keepalive: Arc<parking_lot::Mutex<tun::DeviceWriter>>,
    /// Set by `stop_forwarding()` so the forwarder drains and drops packets
    /// without ever exiting â€” exiting would close the Wintun adapter.
    #[cfg(any(target_os = "windows", target_os = "android"))]
    drain: Arc<std::sync::atomic::AtomicBool>,
    /// Set by `close()` so the forwarder knows this is a real teardown and not
    /// the kill switch's drain-and-drop state.
    #[cfg(any(target_os = "windows", target_os = "android"))]
    #[allow(dead_code)] // read by the Windows forwarder; held for symmetry on Android
    closing: Arc<std::sync::atomic::AtomicBool>,
    /// Whether the IPv6 sinkhole (ULA + metric-1 `::/0` via this adapter)
    /// was installed at connect. Adapter-scoped state: it dies with the
    /// interface, so a crash cannot strand it.
    #[cfg(any(target_os = "windows", target_os = "android"))]
    ipv6_sinkhole: bool,
}

impl TunHandle {
    /// Whether IPv6 traffic is being captured by this adapter's sinkhole.
    #[cfg(any(target_os = "windows", target_os = "android"))]
    pub fn ipv6_sinkholed(&self) -> bool {
        self.ipv6_sinkhole
    }

    /// True only when IPv6 can still leave outside the tunnel: the
    /// sinkhole failed to install *and* some physical adapter actually
    /// holds a global IPv6 address worth leaking. With the sinkhole in
    /// place â€” or no global IPv6 at all â€” there is nothing to warn about.
    pub fn ipv6_unprotected(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            !self.ipv6_sinkhole && netcfg::has_global_ipv6()
        }
        #[cfg(target_os = "android")]
        {
            // The VpnService Builder always installs the ::/0 sinkhole
            // route when it establishes, so this is false in practice.
            !self.ipv6_sinkhole
        }
        #[cfg(not(any(target_os = "windows", target_os = "android")))]
        {
            false
        }
    }

    /// The physical network changed (new gateway/interface): re-pin every
    /// non-default route (edge /32s, LOCAL_PREFIXES, bypass hosts, rotation
    /// pins) through the new gateway and refresh per-flow bypass pins.
    /// Called from the OS network-change watcher.
    #[cfg(target_os = "windows")]
    pub fn refresh_physical_routes(&self) {
        let Ok((gw, gw_idx)) = netcfg::physical_gateway(netcfg::ADAPTER_NAME) else {
            tod_core::log::warn_at(
                tod_core::log::Layer::Network,
                "tun: network changed but no physical gateway found to re-pin routes",
            );
            return;
        };
        self.dest_pins.refresh_gateway(gw, gw_idx);
        let mut routes = self.routes.lock();
        let old = std::mem::take(&mut *routes);
        for route in old {
            if route.dest == "0.0.0.0"
                || (route.gateway == gw.to_string() && route.if_index == gw_idx)
            {
                routes.push(route);
                continue;
            }
            let repin = route
                .dest
                .parse::<std::net::Ipv4Addr>()
                .ok()
                .zip(netcfg::prefix_len_of(&route.mask));
            route.remove();
            match repin {
                Some((dest, len)) => match netcfg::add_ip_forward(dest, len, gw, gw_idx, 1) {
                    Ok(()) => routes.push(netcfg::Route {
                        dest: route.dest.clone(),
                        mask: route.mask.clone(),
                        gateway: gw.to_string(),
                        if_index: gw_idx,
                    }),
                    Err(e) => tod_core::log::warn_at(
                        tod_core::log::Layer::Network,
                        format!(
                            "tun: could not re-pin {} after network change: {e}",
                            route.dest
                        ),
                    ),
                },
                None => tod_core::log::warn_at(
                    tod_core::log::Layer::Network,
                    format!(
                        "tun: dropping unparsable pinned route {} after network change",
                        route.dest
                    ),
                ),
            }
        }
        tod_core::log::info_at(
            tod_core::log::Layer::Network,
            format!("tun: physical network changed; routes re-pinned via {gw} (if {gw_idx})"),
        );
    }

    pub fn name(&self) -> &str {
        &self.adapter_name
    }
    pub fn ipv4(&self) -> &str {
        &self.adapter_ip
    }

    /// Pin one address to the physical gateway for the adapter's lifetime
    /// (tracked in `routes`, removed on close). Used for a rotation
    /// target edge resolved while the old session was still alive: after
    /// the session closes, that IP must not route back into this adapter.
    #[cfg(target_os = "windows")]
    pub fn pin_host(&self, ip: std::net::Ipv4Addr) {
        let Ok((gw, idx)) = netcfg::physical_gateway(netcfg::ADAPTER_NAME) else {
            tod_core::log::warn_at(
                tod_core::log::Layer::Physical,
                format!("tun: could not pin rotation edge {ip}: no physical gateway"),
            );
            return;
        };
        match netcfg::add_host_route(ip, gw, idx) {
            Ok(route) => {
                self.routes.lock().push(route);
                tod_core::log::info_at(
                    tod_core::log::Layer::Network,
                    format!("tun: keeping {ip} on the physical interface ({gw})"),
                );
            }
            Err(e) => tod_core::log::warn_at(
                tod_core::log::Layer::Physical,
                format!("tun: could not pin rotation edge {ip}: {e}"),
            ),
        }
    }

    /// Stop carrying packets while leaving the adapter, address and routes in
    /// force. Used by the kill switch: packets enter the adapter and are
    /// dropped rather than falling back to the physical link.
    pub fn stop_forwarding(&self) {
        #[cfg(any(target_os = "windows", target_os = "android"))]
        {
            // Do NOT signal the shutdown watch here. The forwarder task owns
            // the device reader/writer; ending it closes the Wintun adapter
            // and removes the routes, which is exactly what a kill switch
            // must never do. Instead flip the drain flag: the task stays
            // alive and discards every packet it accepts. On Android the
            // VpnService fd likewise stays established and draining.
            self.drain.store(true, std::sync::atomic::Ordering::SeqCst);
            tod_core::log::warn_at(
                tod_core::log::Layer::DataLink,
                "tun: kill switch requested â€” keeping adapter up and draining packets",
            );
            #[cfg(target_os = "windows")]
            {
                // Remove other adapters' default routes. Without this, a machine
                // with a second VPN or a low-metric DHCP route can send traffic
                // around the draining adapter even though our route is still up.
                let competing = netcfg::competing_default_routes(self.if_index);
                if !competing.is_empty() {
                    let mut saved = self.suppressed_routes.lock();
                    let mut pending = saved.clone();
                    pending.extend(competing.iter().cloned());
                    netcfg::save_suppressed_routes(&pending);
                    for route in &competing {
                        tod_core::log::warn_at(
                            tod_core::log::Layer::Network,
                            format!(
                                "tun: kill switch suppressing default route on interface {} via {}",
                                route.if_index, route.gateway
                            ),
                        );
                        route.suppress();
                        saved.push(route.clone());
                    }
                }
            }
        }
    }

    /// Detach the suppressed competing default routes WITHOUT restoring
    /// them. Used when swapping a blocked adapter for a fresh one: closing
    /// the old adapter must not reopen a physical default route in the
    /// window before the replacement adapter's own default route exists.
    /// The caller owns the returned records and restores them only once a
    /// replacement is proven up (or on an explicit disconnect).
    pub fn take_suppressed_routes(&self) -> Vec<crate::tun::SuppressedRoute> {
        #[cfg(target_os = "windows")]
        {
            std::mem::take(&mut *self.suppressed_routes.lock())
        }
        #[cfg(not(target_os = "windows"))]
        {
            Vec::new()
        }
    }

    pub async fn close(mut self) {
        // In blocked mode the forwarder deliberately never returns (it keeps
        // draining the adapter's read ring), so abort it immediately rather
        // than waiting for the usual graceful two-second shutdown.
        #[cfg(target_os = "windows")]
        let already_stopped = self.drain.load(std::sync::atomic::Ordering::SeqCst);
        #[cfg(not(target_os = "windows"))]
        let already_stopped = *self.shutdown.borrow();
        #[cfg(target_os = "windows")]
        self.closing
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = self.shutdown.send(true);
        if let Some(mut task) = self.task.take() {
            if already_stopped {
                task.abort();
                let _ = task.await;
            } else {
                let _ = tokio::time::timeout(std::time::Duration::from_secs(2), &mut task).await;
                if !task.is_finished() {
                    // A timed-out forwarder must not keep the adapter, DNS
                    // relay or tunnel flows alive after disconnect.
                    task.abort();
                    let _ = task.await;
                }
            }
        }
        #[cfg(target_os = "windows")]
        {
            // Restore any default routes suppressed by the kill switch before
            // removing our own, so the machine is never left with no route.
            let suppressed = std::mem::take(&mut *self.suppressed_routes.lock());
            let mut all_restored = true;
            for route in suppressed.iter().rev() {
                all_restored &= route.restore();
            }
            // REL-W-18: only drop the crash snapshot when every suppressed
            // route is actually back; otherwise keep it for the next launch.
            if !suppressed.is_empty() && all_restored {
                netcfg::clear_suppressed_routes_file();
            } else if !suppressed.is_empty() {
                tod_core::log::error_at(
                    tod_core::log::Layer::Network,
                    "tun: some suppressed default routes could not be restored; keeping the snapshot for the next launch",
                );
            }
            // The routes go first: while the default route still points at
            // the adapter, the machine has no way out.
            let routes = std::mem::take(&mut *self.routes.lock());
            for r in routes.iter().rev() {
                r.remove();
            }
            netcfg::remove_ipv6_sinkhole_for(self.if_index);
            netcfg::remove_nrpt_rule();
            netcfg::flush_dns();
            clear_active_tun_if_index(self.if_index);
            tod_core::log::info_at(tod_core::log::Layer::DataLink, "tun: adapter removed");
        }
    }
}

impl Drop for TunHandle {
    /// Last-resort cleanup if a handle is dropped without `close()` (a panic
    /// during connect, or a forgotten disconnect). `close()` empties the
    /// route and task fields first, so the normal path does nothing here.
    fn drop(&mut self) {
        #[cfg(not(target_os = "windows"))]
        {
            let _ = self.shutdown.send(true);
            if let Some(task) = self.task.take() {
                task.abort();
            }
        }
        #[cfg(target_os = "windows")]
        {
            if let Some(task) = self.task.take() {
                task.abort();
            }
            let suppressed = std::mem::take(&mut *self.suppressed_routes.lock());
            let routes = std::mem::take(&mut *self.routes.lock());
            let sinkhole = self.ipv6_sinkhole;
            if suppressed.is_empty() && routes.is_empty() && !sinkhole {
                return;
            }
            // Teardown spawns route/netsh subprocesses (tens-hundreds of ms
            // each with AV scanning). Running them inline here stalls
            // whatever thread happens to drop this handle — potentially a
            // Tokio worker. Move the owned route records to a cleanup
            // thread; fall back to inline if the spawn itself fails.
            fn cleanup_tun_fallback(
                suppressed: Vec<netcfg::DefaultRoute>,
                routes: Vec<netcfg::Route>,
                if_index: u32,
            ) {
                let mut all_restored = true;
                for route in suppressed.iter().rev() {
                    all_restored &= route.restore();
                }
                if !suppressed.is_empty() && all_restored {
                    netcfg::clear_suppressed_routes_file();
                } else if !suppressed.is_empty() {
                    tod_core::log::error_at(
                        tod_core::log::Layer::Network,
                        "tun: some suppressed default routes could not be restored on drop; keeping the snapshot for the next launch",
                    );
                }
                for route in routes.iter().rev() {
                    route.remove();
                }
                netcfg::remove_ipv6_sinkhole_for(if_index);
                netcfg::remove_nrpt_rule();
                netcfg::flush_dns();
                tod_core::log::warn_at(
                    tod_core::log::Layer::DataLink,
                    "tun: adapter handle dropped without close; routes removed as a fallback",
                );
            }
            let suppressed_spawn = suppressed.clone();
            let routes_spawn = routes.clone();
            let if_index = self.if_index;
            clear_active_tun_if_index(if_index);
            if std::thread::Builder::new()
                .name("todnet-tun-cleanup".to_string())
                .spawn(move || cleanup_tun_fallback(suppressed_spawn, routes_spawn, if_index))
                .is_err()
            {
                // Thread spawn failed: run inline rather than leaking routes.
                cleanup_tun_fallback(suppressed, routes, if_index);
            }
        }
    }
}

/// Starts the virtual adapter and the userspace stack behind it.
///
/// `edge_ips` are the addresses of the VPN edge itself. They keep a host
/// route on the physical link, or the tunnel's own traffic would be routed
/// straight back into the adapter.
#[cfg(target_os = "windows")]
pub async fn start_tun(
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
    edge_ips: Vec<std::net::IpAddr>,
    kill_switch: bool,
    doh_host: &str,
) -> Result<TunHandle, String> {
    use std::time::Duration;

    if !is_elevated() {
        tod_core::log::warn_at(
            tod_core::log::Layer::Platform,
            "TUN mode requires administrator rights; use proxy mode or restart as administrator",
        );
        return Err(
            "TUN mode requires administrator rights; run Todnet as administrator or use proxy mode"
                .to_string(),
        );
    }

    let dll = ensure_wintun_dll()?;
    let mut config = tun::Configuration::default();
    // Load the driver we unpacked, not whatever "wintun.dll" the system
    // search order happens to find on PATH.
    config.platform_config(|p| {
        p.wintun_file(dll.as_os_str().to_owned());
    });
    config.tun_name(netcfg::ADAPTER_NAME);
    config.address(netcfg::IPV4_ADDRESS);
    config.netmask(netcfg::IPV4_MASK);
    config.mtu(netcfg::MTU);
    // The Go build runs a 4 MiB ring (0x400000).
    config.ring_capacity(0x400000);
    config.up();

    let dev = tun::create_as_async(&config).map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::DataLink,
            format!("could not create the TUN adapter: {e}"),
        );
        format!("creating TUN adapter: {e}")
    })?;
    // The interface index comes from the adapter handle, so it names the
    // exact adapter this process created. A friendly name can be ambiguous
    // when another virtual adapter carries the same one.
    let if_index = wait_for_tun_index(&dev, Duration::from_secs(8))
        .await
        .map_err(|e| {
            tod_core::log::error_at(
                tod_core::log::Layer::DataLink,
                format!("the virtual adapter did not become ready: {e}"),
            );
            e
        })?;
    ACTIVE_TUN_IF_INDEX.store(if_index, std::sync::atomic::Ordering::Relaxed);
    let (writer, reader) = dev.split().map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::DataLink,
            format!("could not split the TUN device: {e}"),
        );
        format!("splitting the TUN device: {e}")
    })?;

    let routes = Arc::new(parking_lot::Mutex::new(Vec::<netcfg::Route>::new()));
    let bypass_hosts = dialer.bypass_hosts();
    let ipv6_sinkhole = match configure_network(&routes, &edge_ips, &bypass_hosts, if_index).await {
        Ok(sinkhole) => sinkhole,
        Err(e) => {
            tod_core::log::error_at(
                tod_core::log::Layer::Network,
                format!("could not configure the TUN adapter: {e}"),
            );
            netcfg::unblock_ipv6();
            netcfg::remove_ipv6_sinkhole_for(if_index);
            for r in routes.lock().iter().rev() {
                r.remove();
            }
            return Err(e);
        }
    };

    // Read the resolver back instead of trusting that netsh took. Windows can
    // keep the previous list, and a stale resolver is invisible until names
    // start failing: every lookup would then be answered by the physical
    // adapter's DNS while the log claims the tunnel owns it. netsh returns
    // before the change is always visible, so a single read can be a false
    // alarm.
    let want: std::net::IpAddr = netcfg::DNS_ADDRESS.into();
    let resolver = wait_for_resolver(if_index, want, Duration::from_secs(2)).await;
    if resolver.is_empty() {
        tod_core::log::warn_at(
            tod_core::log::Layer::Network,
            format!(
                "tun: Windows reports no resolver on {:?} â€” lookups will fall back to the physical adapter's DNS",
                netcfg::ADAPTER_NAME
            ),
        );
    } else if !resolver.contains(&want) {
        tod_core::log::warn_at(
            tod_core::log::Layer::Network,
            format!(
                "tun: Windows kept {resolver:?} as the resolver on {:?} instead of {} â€” DNS is NOT going through the tunnel",
                netcfg::ADAPTER_NAME,
                netcfg::DNS_ADDRESS
            ),
        );
    } else {
        tod_core::log::info_at(
            tod_core::log::Layer::Network,
            format!(
                "tun: Windows confirms {:?} resolves through {}",
                netcfg::ADAPTER_NAME,
                netcfg::DNS_ADDRESS
            ),
        );
    }
    // With the kill switch on, a resolver that is not ours is a DNS leak:
    // lookups would leave through the physical adapter while the UI reports
    // a protected connection. Refuse the connect rather than warn.
    if kill_switch && !resolver.contains(&want) {
        netcfg::unblock_ipv6();
        netcfg::remove_ipv6_sinkhole_for(if_index);
        netcfg::remove_nrpt_rule();
        for r in routes.lock().iter().rev() {
            r.remove();
        }
        tod_core::log::error_at(
            tod_core::log::Layer::Network,
            format!(
                "tun: refusing to connect with the kill switch on: Windows did not adopt resolver {} on {:?} (got {resolver:?})",
                netcfg::DNS_ADDRESS,
                netcfg::ADAPTER_NAME
            ),
        );
        return Err(format!(
            "DNS would leak through the physical adapter; cannot enable the kill switch with resolver {resolver:?}"
        ));
    }
    if kill_switch && !ipv6_sinkhole {
        netcfg::unblock_ipv6();
        netcfg::remove_ipv6_sinkhole_for(if_index);
        netcfg::remove_nrpt_rule();
        for r in routes.lock().iter().rev() {
            r.remove();
        }
        tod_core::log::error_at(
            tod_core::log::Layer::Network,
            "tun: refusing to connect with the kill switch on: IPv6 sinkhole could not be installed",
        );
        return Err(
            "IPv6 sinkhole could not be installed; cannot enable the kill switch safely"
                .to_string(),
        );
    }
    tod_core::log::info_at(
        tod_core::log::Layer::Network,
        format!("tun: resolvers in force: {}", netcfg::resolver_table()),
    );

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let drain = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let closing = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let dns = Arc::new(dns::DnsRelay::new(dialer.clone(), doh_host));
    let warm_dns = dns.clone();
    let raw = Arc::new(RawEmitter::new(writer));
    let device = SharedDevice::new(reader, raw.writer());
    let mut stack_config = ipstack::IpStackConfig::default();
    stack_config.mtu = netcfg::MTU;
    stack_config.udp_timeout = Duration::from_secs(30);
    // ipstack defaults are conservative (16KB read buffer / unacked cap):
    // the advertised receive window is the free read buffer, so every flow
    // is window-limited to 16KB in flight toward the OS. Raise both; the
    // window advertisement saturates at 64KB (u16, no scaling in ipstack)
    // and buffers only grow as data actually arrives.
    {
        let mut tcp_config = ipstack::TcpConfig::default();
        tcp_config.read_buffer_size = 256 * 1024;
        tcp_config.max_unacked_bytes = 256 * 1024;
        stack_config.tcp_config = Arc::new(tcp_config);
    }
    let stack = ipstack::IpStack::new(stack_config, device);
    let has_bypass = dialer.has_bypass();

    // Keep a writer handle in the TunHandle so the adapter survives the
    // forwarder stopping (kill switch). Order matters: raw is moved below.
    let adapter_keepalive = raw.writer();
    let dest_pins = Arc::new(DestPins::new());
    let forwarder = forward_loop(
        stack,
        dialer,
        stats,
        dns.clone(),
        raw,
        shutdown_rx,
        drain.clone(),
        closing.clone(),
        dest_pins.clone(),
    );
    let task = tokio::spawn(forwarder);

    tod_core::log::info_at(
        tod_core::log::Layer::DataLink,
        format!(
            "TUN adapter {} up at {}/15 (TCP + DNS relay)",
            netcfg::ADAPTER_NAME,
            netcfg::IPV4_ADDRESS
        ),
    );

    // PLT-W-06: name any competing default route (another VPN client can
    // split/flap traffic against our metric-1 default). Ignore our own
    // physical default gateway — that is expected, not another VPN tunnel.
    // Informational outside the kill switch (stop_forwarding suppresses them there).
    {
        let physical = netcfg::physical_gateway(netcfg::ADAPTER_NAME).ok();
        let competing = filter_non_physical_competing_routes(
            netcfg::competing_default_routes(if_index),
            physical,
        );
        if !competing.is_empty() {
            let names: std::collections::HashMap<u32, String> = netcfg::list_adapters()
                .unwrap_or_default()
                .into_iter()
                .map(|a| (a.if_index, a.name))
                .collect();
            for route in &competing {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Network,
                    format!(
                        "tun: another default route exists on interface {} ({}) via {} metric {}; traffic may split with that client's tunnel",
                        route.if_index,
                        names.get(&route.if_index).map(|n| n.as_str()).unwrap_or("unknown"),
                        route.gateway,
                        route.metric
                    ),
                );
            }
        }
    }

    if has_bypass {
        // The stack sees only destination IPs, so bypass names are pinned to
        // the addresses they resolved to when the adapter came up. Domains
        // that move between IPs (CDNs) may need a reconnect to pick that up.
        tod_core::log::info_at(
            tod_core::log::Layer::Application,
            "tun: bypass domains are pinned by IP at connect time; reconnect to refresh their addresses",
        );
    }

    let handle = TunHandle {
        adapter_name: netcfg::ADAPTER_NAME.to_string(),
        adapter_ip: format!("{}/15", netcfg::IPV4_ADDRESS),
        task: Some(task),
        shutdown: shutdown_tx,
        routes,
        dest_pins,
        if_index,
        suppressed_routes: parking_lot::Mutex::new(Vec::new()),
        adapter_keepalive,
        drain,
        closing,
        ipv6_sinkhole,
    };
    // SPD-W-06: let the cold resolver handshake finish (or overlap with the
    // last connect steps) before Connected is published, capped at 2 s so a
    // slow edge cannot delay the UI. The handle is built first so cancelling
    // the connect during this wait drops it and cleans up routes/tasks.
    dns::register_active(&warm_dns);
    warm_dns
        .warm_before_connect(dns::DNS_CONNECT_WARM_CAP)
        .await;
    Ok(handle)
}

/// Configures the adapter's address, resolver and routes.
#[cfg(target_os = "windows")]
async fn configure_network(
    routes: &Arc<parking_lot::Mutex<Vec<netcfg::Route>>>,
    edge_ips: &[std::net::IpAddr],
    bypass_hosts: &[String],
    if_index: u32,
) -> Result<bool, String> {
    // The adapter carries IPv4 traffic; IPv6 is sinkholed before the IPv4
    // default route is added (REL-W-14): a ULA address plus a metric-1 ::/0
    // route pulls every IPv6 packet into the adapter, where the forwarder
    // refuses it so clients fall back to IPv4. No firewall rule is involved (that
    // approach was unreliable â€” see netcfg::block_ipv6), and all of the
    // state is scoped to this interface, so it cannot outlive the process.

    // Pin the edge to the physical gateway before the default route moves,
    // otherwise the tunnel's own packets would be routed into the tunnel.
    let gateway = match netcfg::physical_gateway(netcfg::ADAPTER_NAME) {
        Ok(g) => Some(g),
        Err(e) => {
            tod_core::log::warn_at(
                tod_core::log::Layer::Physical,
                format!("tun: could not find the physical default gateway: {e}"),
            );
            None
        }
    };
    // Without a physical gateway the edge addresses cannot be pinned off
    // the tunnel: the MASQUE connection's own packets would be captured by
    // the new default route and looped into the adapter (recursive dial /
    // blackhole). Refuse to start rather than install a broken tunnel;
    // the caller cleans up routes and reports the failure.
    if gateway.is_none()
        && edge_ips
            .iter()
            .any(|ip| matches!(ip, std::net::IpAddr::V4(_)))
    {
        return Err(
            "no physical default gateway found; cannot keep the VPN edge outside the tunnel"
                .to_string(),
        );
    }
    if let Some((gw, gw_idx)) = gateway {
        for ip in edge_ips {
            let Some(v4) = ip_v4(*ip) else { continue };
            match netcfg::add_host_route(v4, gw, gw_idx) {
                Ok(r) => {
                    routes.lock().push(r);
                    tod_core::log::info_at(
                        tod_core::log::Layer::Network,
                        format!("tun: keeping {v4} on the physical interface ({gw})"),
                    );
                }
                Err(e) => tod_core::log::warn_at(
                    tod_core::log::Layer::Network,
                    format!("tun: could not add the edge host route: {e}"),
                ),
            }
        }
    }

    // Resolve bypass domains while the machine still uses its own resolver,
    // then pin those addresses to the physical gateway. TUN packets are bare
    // IPs, so host names cannot be matched at packet time.
    if let Some((gw, gw_idx)) = gateway {
        let pinned = netcfg::pin_bypass_hosts(bypass_hosts, gw, gw_idx).await;
        if !pinned.is_empty() {
            let n = pinned.len();
            routes.lock().extend(pinned);
            tod_core::log::info_at(
                tod_core::log::Layer::Network,
                format!("tun: pinned {n} bypass-host addresses off the tunnel"),
            );
        }
    }

    netcfg::set_address(
        if_index,
        netcfg::IPV4_ADDRESS,
        netcfg::IPV4_MASK,
        netcfg::MTU,
        netcfg::DNS_ADDRESS,
    )
    .await
    .map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Network,
            format!("could not configure the adapter address and resolver: {e}"),
        );
        e
    })?;

    // REL-W-14: install the IPv6 sinkhole *before* the IPv4 default route.
    // Once the IPv4 route points at the adapter the tunnel is live; if the
    // sinkhole installer then has to fall back to netsh, each subprocess is
    // 3 s-capped and IPv6 would keep using the physical link for that window.
    let sinkhole = match netcfg::add_ipv6_sinkhole(if_index) {
        Ok(()) => {
            tod_core::log::info_at(
                tod_core::log::Layer::Network,
                "tun: IPv6 sinkhole installed (::/0 via this adapter; IPv6 refused so apps fall back to IPv4)",
            );
            true
        }
        Err(e) => {
            tod_core::log::warn_at(
                tod_core::log::Layer::Network,
                format!("tun: could not install the IPv6 sinkhole: {e}"),
            );
            false
        }
    };

    let def = netcfg::add_default_route(if_index).map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Network,
            format!("could not add the TUN default route: {e}"),
        );
        e
    })?;
    routes.lock().push(def);
    netcfg::flush_dns();
    tod_core::log::info_at(
        tod_core::log::Layer::Network,
        format!(
            "tun: default route now points at {:?} ({}/15, mtu {})",
            netcfg::ADAPTER_NAME,
            netcfg::IPV4_ADDRESS,
            netcfg::MTU
        ),
    );

    // Local traffic must never enter the tunnel. The physical interface only
    // carries its own subnet, so a corporate 10.x host, a NAS on 192.168.x or
    // the router's admin page would otherwise be sent to the edge â€” which
    // answers 502 "Destination IP Prohibited" and looks like a broken tunnel.
    if let Some((gw, gw_idx)) = gateway {
        let (rs, errs) = netcfg::add_bypass_routes(gw, gw_idx);
        // Keep the routes that were installed even when some failed: they all
        // need removing when the tunnel goes down.
        if !rs.is_empty() {
            let n = rs.len();
            let summary = netcfg::local_ranges_summary(&rs);
            routes.lock().extend(rs);
            tod_core::log::info_at(
                tod_core::log::Layer::Network,
                format!("tun: {n} local ranges stay off the tunnel ({summary})"),
            );
        }
        for e in errs {
            tod_core::log::warn_at(
                tod_core::log::Layer::Network,
                format!("tun: could not preserve a local route: {e}"),
            );
        }
    }

    // NRPT catch-all so Windows SMHNR cannot race DNS queries out physical
    // adapters. Best-effort: a failure warns (the adapter resolver is still
    // set), and `recover_block_rules` removes leftovers at next launch.
    match netcfg::add_nrpt_rule() {
        Ok(()) => tod_core::log::info_at(
            tod_core::log::Layer::Network,
            "tun: NRPT DNS rule installed (all queries via the tunnel resolver)",
        ),
        Err(e) => tod_core::log::warn_at(
            tod_core::log::Layer::Network,
            format!("tun: could not install the NRPT DNS rule (SMHNR may leak queries): {e}"),
        ),
    }
    Ok(sinkhole)
}

/// True for a genuine IPv6 destination (not an IPv4-mapped one): the
/// tunnel does not carry it, so the sinkhole refuses it locally.
#[cfg(target_os = "windows")]
fn is_sinkholed_ipv6(ip: std::net::IpAddr) -> bool {
    matches!(ip, std::net::IpAddr::V6(v6) if v6.to_ipv4_mapped().is_none())
}

#[cfg(target_os = "windows")]
fn ip_v4(ip: std::net::IpAddr) -> Option<std::net::Ipv4Addr> {
    match ip {
        std::net::IpAddr::V4(v4) => Some(v4),
        std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped(),
    }
}

/// Polls until Windows has registered the adapter.
#[cfg(target_os = "windows")]
async fn wait_for_tun_index(
    dev: &tun::AsyncDevice,
    timeout: std::time::Duration,
) -> Result<u32, String> {
    use tun::AbstractDevice;

    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Ok(idx) = dev.tun_index() {
            if idx > 0 {
                let idx = idx as u32;
                // The network stack needs a moment to list the adapter.
                if netcfg::adapter_by_index(idx).is_some() {
                    return Ok(idx);
                }
            }
        }
        if std::time::Instant::now() >= deadline {
            return Err("the virtual adapter did not appear in the network list".to_string());
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

/// Polls until the adapter reports `want` as a resolver, or the deadline
/// passes.
#[cfg(target_os = "windows")]
async fn wait_for_resolver(
    if_index: u32,
    want: std::net::IpAddr,
    timeout: std::time::Duration,
) -> Vec<std::net::IpAddr> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let got = netcfg::dns_servers_of_index(if_index);
        if got.contains(&want) || std::time::Instant::now() >= deadline {
            return got;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
}

#[cfg(target_os = "android")]
pub async fn start_tun(
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
    _edge_ips: Vec<std::net::IpAddr>,
    _kill_switch: bool,
    doh_host: &str,
) -> Result<TunHandle, String> {
    android::start(dialer, stats, doh_host).await
}

/// Android JNI entry: publish the VpnService TUN fd for the next connect.
#[cfg(target_os = "android")]
pub fn provide_tun_fd(fd: i32) {
    android::provide_tun_fd(fd);
}

/// Engine hook notified when the packet forwarder/pump dies on its own
/// (Android reader EOF/error, Windows IP-stack stop): without it the
/// engine keeps reporting Connected while every packet is blackholed
/// (REL-W-03 / UX-W-01).
static TUNNEL_LOST_HOOK: std::sync::OnceLock<
    std::sync::Mutex<Option<std::sync::Weak<crate::engine::Engine>>>,
> = std::sync::OnceLock::new();

pub fn set_tunnel_lost_hook(engine: std::sync::Weak<crate::engine::Engine>) {
    let slot = TUNNEL_LOST_HOOK.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(engine);
    }
}

pub(crate) fn notify_tunnel_lost(reason: &str) {
    let hook = TUNNEL_LOST_HOOK.get();
    let engine = hook
        .and_then(|slot| slot.lock().ok())
        .and_then(|guard| guard.as_ref().and_then(|weak| weak.upgrade()));
    if let Some(engine) = engine {
        let reason = reason.to_string();
        tokio::spawn(async move {
            engine.tunnel_lost(&reason).await;
        });
    } else {
        tod_core::log::warn_at(
            tod_core::log::Layer::Network,
            format!("tun: packet forwarder died ({reason}) but no engine hook is registered"),
        );
    }
}

/// REL-A-06: Rust→Java "tunnel closed" hook. The Java service's
/// `tunnelActive` flag is set at establish time; without this callback a
/// Rust-side disconnect/teardown never clears it, and stickiness/boot
/// decisions follow a stale flag forever.
#[cfg(target_os = "android")]
#[allow(clippy::type_complexity)]
static TUNNEL_CLOSED_HOOK: std::sync::OnceLock<
    std::sync::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
> = std::sync::OnceLock::new();

#[cfg(target_os = "android")]
pub fn set_tunnel_closed_hook(hook: Option<Arc<dyn Fn() + Send + Sync>>) {
    let slot = TUNNEL_CLOSED_HOOK.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = hook;
    }
}

/// PLT-A-09: Rust→Java "connecting" hook so the service promotes to
/// foreground *at connect initiation*, not seconds later at establish
/// (or up to a poll cycle later) — the pre-tunnel window is killable.
#[cfg(target_os = "android")]
#[allow(clippy::type_complexity)]
static CONNECTING_HOOK: std::sync::OnceLock<std::sync::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>> =
    std::sync::OnceLock::new();

#[cfg(target_os = "android")]
pub fn set_connecting_hook(hook: Option<Arc<dyn Fn() + Send + Sync>>) {
    let slot = CONNECTING_HOOK.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = hook;
    }
}

#[cfg(target_os = "android")]
pub(crate) fn notify_connecting() {
    let hook = CONNECTING_HOOK
        .get()
        .and_then(|slot| slot.lock().ok())
        .and_then(|guard| guard.clone());
    if let Some(hook) = hook {
        hook();
    }
}

#[cfg(target_os = "android")]
pub(crate) fn notify_tunnel_closed() {
    let hook = TUNNEL_CLOSED_HOOK
        .get()
        .and_then(|slot| slot.lock().ok())
        .and_then(|guard| guard.clone());
    if let Some(hook) = hook {
        hook();
    }
}

/// SEC-A-04: establish the replacement TUN (parking its fd for the
/// imminent `start_tun`) BEFORE the blocked handle is closed, so the
/// blocked→reconnect handover never drops routes to the physical
/// network. A second `Builder.establish()` replaces the active VPN at
/// the system level atomically. Returns false when no fd arrived.
#[cfg(target_os = "android")]
pub async fn pre_establish_tun() -> bool {
    use std::os::unix::io::IntoRawFd as _;
    match android::acquire_tun_file().await {
        Some(file) => {
            android::provide_tun_fd(file.into_raw_fd());
            true
        }
        None => false,
    }
}

/// Android JNI entry: register the re-establish callback used when a
/// connect happens after a previous tunnel fd was consumed/closed.
#[cfg(target_os = "android")]
pub fn set_tun_establish_hook(
    hook: Option<Arc<dyn Fn() -> Option<std::os::unix::io::RawFd> + Send + Sync>>,
) {
    android::set_establish_hook(hook);
}

/// Android: drop any parked TUN fd (revoked tunnel / runtime stop).
#[cfg(target_os = "android")]
pub fn clear_tun_fd() {
    android::clear_tun_fd();
}

#[cfg(not(any(target_os = "windows", target_os = "android")))]
pub async fn start_tun(
    _dialer: Arc<Dialer>,
    _stats: Arc<Stats>,
    _edge_ips: Vec<std::net::IpAddr>,
    _kill_switch: bool,
    _doh_host: &str,
) -> Result<TunHandle, String> {
    Err("TUN mode is not available in this build; use proxy mode".to_string())
}

/* ---------------- the userspace stack ---------------- */

/// The adapter, with its writer shared between the stack and the raw
/// (ICMP) path. Wintun's send ring has a single writer, so every write goes
/// through one mutex.
#[cfg(target_os = "windows")]
struct SharedDevice {
    reader: tun::DeviceReader,
    writer: Arc<parking_lot::Mutex<tun::DeviceWriter>>,
}

#[cfg(target_os = "windows")]
impl SharedDevice {
    fn new(reader: tun::DeviceReader, writer: Arc<parking_lot::Mutex<tun::DeviceWriter>>) -> Self {
        Self { reader, writer }
    }
}

#[cfg(target_os = "windows")]
impl tokio::io::AsyncRead for SharedDevice {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.reader).poll_read(cx, buf)
    }
}

#[cfg(target_os = "windows")]
impl tokio::io::AsyncWrite for SharedDevice {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        let mut guard = self.writer.lock();
        std::pin::Pin::new(&mut *guard).poll_write(cx, buf)
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let mut guard = self.writer.lock();
        std::pin::Pin::new(&mut *guard).poll_flush(cx)
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let mut guard = self.writer.lock();
        std::pin::Pin::new(&mut *guard).poll_shutdown(cx)
    }
}

/// Writes raw IPv4 packets straight to the adapter, bypassing the stack.
/// Used for the ICMP refusals.
#[cfg(target_os = "windows")]
struct RawEmitter {
    writer: Arc<parking_lot::Mutex<tun::DeviceWriter>>,
}

#[cfg(target_os = "windows")]
impl RawEmitter {
    fn new(writer: tun::DeviceWriter) -> Self {
        Self {
            writer: Arc::new(parking_lot::Mutex::new(writer)),
        }
    }

    fn writer(&self) -> Arc<parking_lot::Mutex<tun::DeviceWriter>> {
        self.writer.clone()
    }

    fn emit(&self, packet: &[u8]) {
        let mut guard = self.writer.lock();
        if let Err(e) = write_all_now(&mut guard, packet) {
            tod_core::log::debug_at(
                tod_core::log::Layer::DataLink,
                format!("tun: could not write a raw packet: {e}"),
            );
        }
    }
}

/// `DeviceWriter` completes every write synchronously â€” the wintun send ring
/// never blocks â€” so one packet can be written with a no-op waker.
#[cfg(target_os = "windows")]
fn write_all_now(writer: &mut tun::DeviceWriter, packet: &[u8]) -> std::io::Result<()> {
    use std::pin::Pin;
    use std::task::{Context, Poll};

    let waker = noop_waker();
    let mut cx = Context::from_waker(&waker);
    let mut written = 0usize;
    while written < packet.len() {
        match Pin::new(&mut *writer).poll_write(&mut cx, &packet[written..]) {
            Poll::Ready(Ok(0)) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "the adapter accepted no bytes",
                ))
            }
            Poll::Ready(Ok(n)) => written += n,
            Poll::Ready(Err(e)) => return Err(e),
            Poll::Pending => return Err(std::io::Error::other("the adapter write would block")),
        }
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn noop_waker() -> std::task::Waker {
    use std::task::{RawWaker, RawWakerVTable, Waker};

    fn raw() -> RawWaker {
        RawWaker::new(std::ptr::null(), &VTABLE)
    }
    fn clone(_: *const ()) -> RawWaker {
        raw()
    }
    fn noop(_: *const ()) {}
    static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, noop, noop, noop);

    // SAFETY: the vtable never dereferences the data pointer.
    unsafe { Waker::from_raw(raw()) }
}

/// Reference-counted `/32` pins that keep one bypassed flow's destination
/// on the physical gateway for the flow's lifetime. Windows has no
/// per-process routing, so a direct dial from the forwarder needs the
/// destination itself pinned off the tunnel (the same mechanism domain
/// bypass uses at connect time); the pin is removed when the last flow to
/// that address ends. Side effect, documented: other apps' traffic to the
/// same IP also leaves physically while the pin is up.
#[cfg(target_os = "windows")]
struct DestPins {
    routes:
        parking_lot::Mutex<std::collections::HashMap<std::net::Ipv4Addr, (usize, netcfg::Route)>>,
    gateway: parking_lot::Mutex<Option<(std::net::Ipv4Addr, u32)>>,
}

#[cfg(target_os = "windows")]
impl DestPins {
    fn new() -> Self {
        Self {
            routes: parking_lot::Mutex::new(std::collections::HashMap::new()),
            gateway: parking_lot::Mutex::new(None),
        }
    }

    /// Adopt a new physical gateway (network changed): update the cache and
    /// re-pin every active bypass route through it.
    fn refresh_gateway(&self, gw: std::net::Ipv4Addr, gw_idx: u32) {
        *self.gateway.lock() = Some((gw, gw_idx));
        let old: std::collections::HashMap<std::net::Ipv4Addr, (usize, netcfg::Route)> =
            std::mem::take(&mut *self.routes.lock());
        if old.is_empty() {
            return;
        }
        let mut routes = self.routes.lock();
        for (ip, (count, route)) in old {
            route.remove();
            match netcfg::add_host_route(ip, gw, gw_idx) {
                Ok(new_route) => {
                    routes.insert(ip, (count, new_route));
                }
                Err(e) => tod_core::log::warn_at(
                    tod_core::log::Layer::Network,
                    format!("tun: could not re-pin bypass {ip} after network change: {e}"),
                ),
            }
        }
    }

    fn gateway(&self) -> Option<(std::net::Ipv4Addr, u32)> {
        let mut cached = self.gateway.lock();
        if cached.is_none() {
            if let Ok(gw) = netcfg::physical_gateway(netcfg::ADAPTER_NAME) {
                *cached = Some(gw);
            }
        }
        *cached
    }

    fn acquire(self: &Arc<Self>, ip: std::net::Ipv4Addr) -> Option<PinGuard> {
        {
            let mut routes = self.routes.lock();
            if let Some((count, _)) = routes.get_mut(&ip) {
                *count += 1;
                return Some(PinGuard {
                    pins: self.clone(),
                    ip,
                });
            }
        }
        // Add the route WITHOUT holding the pins mutex: route.exe takes
        // 50-150ms under AV scanning, and holding the lock stalled every
        // concurrent bypassed flow behind it. A racing flow may insert the
        // same pin first; then our duplicate route is removed again (outside
        // the lock) and the existing pin's refcount is bumped instead.
        let (gw, gw_idx) = self.gateway()?;
        let mut route = Some(netcfg::add_host_route(ip, gw, gw_idx).ok()?);
        let duplicate = {
            let mut routes = self.routes.lock();
            match routes.get_mut(&ip) {
                Some((count, _)) => {
                    *count += 1;
                    true
                }
                None => {
                    routes.insert(ip, (1, route.take().unwrap()));
                    false
                }
            }
        };
        if duplicate {
            if let Some(route) = route {
                route.remove();
            }
        }
        Some(PinGuard {
            pins: self.clone(),
            ip,
        })
    }

    fn release(&self, ip: std::net::Ipv4Addr) {
        let route = {
            let mut routes = self.routes.lock();
            match routes.get_mut(&ip) {
                Some((count, _)) if *count > 1 => {
                    *count -= 1;
                    return;
                }
                Some(_) => routes.remove(&ip).map(|(_, route)| route),
                None => None,
            }
        };
        if let Some(route) = route {
            route.remove();
        }
    }
}

#[cfg(target_os = "windows")]
struct PinGuard {
    pins: Arc<DestPins>,
    ip: std::net::Ipv4Addr,
}

#[cfg(target_os = "windows")]
impl Drop for PinGuard {
    fn drop(&mut self) {
        self.pins.release(self.ip);
    }
}

/// RES-A-06 / RES-W-09: hard cap on concurrent TUN flow tasks so a runaway
/// local app cannot exhaust memory with unbounded spawned streams.
#[cfg(target_os = "windows")]
const MAX_CONCURRENT_FLOWS: usize = 512;

/// Accepts the flows the stack terminates and hands each one to its own task.
#[cfg(target_os = "windows")]
#[allow(clippy::too_many_arguments)] // explicit shutdown / drain / closing flags
async fn forward_loop(
    mut stack: ipstack::IpStack,
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
    dns: Arc<dns::DnsRelay>,
    raw: Arc<RawEmitter>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
    drain: Arc<std::sync::atomic::AtomicBool>,
    closing: Arc<std::sync::atomic::AtomicBool>,
    pins: Arc<DestPins>,
) {
    // Every flow belongs to this task's lifetime. A JoinSet makes disconnect
    // cancellation explicit: dropping the set aborts the children instead of
    // leaving resolver tunnels behind. (The resolver warm-up is started by
    // `start_tun` and gated before Connected, see SPD-W-06.)
    let mut children = tokio::task::JoinSet::new();

    // A heartbeat rather than one line per connection: the log ring is
    // short, and the useful fact is "is traffic flowing?", not every flow.
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(30));
    ticker.tick().await; // the first tick fires immediately
    let mut last = (-1i64, 0i64, 0i64, 0i64, 0i64);
    let mut blocked = false;
    loop {
        if closing.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        if drain.load(std::sync::atomic::Ordering::SeqCst) {
            // Kill switch: never return from this task. Returning would drop
            // the device reader/writer and close the Wintun adapter, removing
            // the default route and letting traffic fall back to the physical
            // link. The adapter stays up but nothing is forwarded.
            if !blocked {
                children.abort_all();
                blocked = true;
                tod_core::log::warn_at(
                    tod_core::log::Layer::DataLink,
                    "tun: kill switch active â€” adapter and routes stay up, packets are dropped",
                );
            }
            while children.try_join_next().is_some() {}
            match stack.accept().await {
                Ok(_) => {} // dropped: no dial, no write back to the adapter
                Err(e) => {
                    tod_core::log::debug_at(
                        tod_core::log::Layer::DataLink,
                        format!("tun: blocked stack read failed: {e}"),
                    );
                    // Avoid a busy loop if the stack has stopped delivering.
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            }
            continue;
        }
        tokio::select! {
            _ = ticker.tick() => {
                while children.try_join_next().is_some() {}
                let (active, total, up, down) = stats.snapshot();
                let (queries, answered, failed, hits) = dns.snapshot();
                let now = (total, up, down, queries, failed);
                if now != last {
                    tod_core::log::info_at(
                        tod_core::log::Layer::Transport,
                        format!(
                            "tun: {total} connection(s), {active} active, up {up} B, down {down} B"
                        ),
                    );
                    tod_core::log::info_at(
                        tod_core::log::Layer::Network,
                        format!(
                            "tun dns: {queries} query, {answered} answered, {failed} failed, {hits} cached"
                        ),
                    );
                    last = now;
                }
            }
            // `shutdown` is now only signalled by a real disconnect. The kill
            // switch uses the drain flag above and never ends this task.
            _ = shutdown.changed() => break,
            res = stack.accept() => {
                // Reap finished children on every accept, not only on the
                // 30 s heartbeat: high churn could otherwise leave thousands
                // of completed JoinHandles alive between ticks.
                while children.try_join_next().is_some() {}
                match res {
                    Ok(ipstack::IpStackStream::Tcp(tcp)) => {
                        if children.len() >= MAX_CONCURRENT_FLOWS {
                            tod_core::log::throttled_at(
                                tod_core::log::Layer::Transport,
                                "tun:max-flows",
                                format!("tun: flow cap reached ({MAX_CONCURRENT_FLOWS}), dropping TCP flow"),
                            );
                            drop(tcp);
                            continue;
                        }
                        let dialer = dialer.clone();
                        let stats = stats.clone();
                        let dns = dns.clone();
                        let pins = pins.clone();
                        children.spawn(async move {
                            handle_tcp(tcp, dialer, stats, dns, pins).await;
                        });
                    }
                    Ok(ipstack::IpStackStream::Udp(udp)) => {
                        if children.len() >= MAX_CONCURRENT_FLOWS {
                            tod_core::log::throttled_at(
                                tod_core::log::Layer::Transport,
                                "tun:max-flows",
                                format!("tun: flow cap reached ({MAX_CONCURRENT_FLOWS}), dropping UDP flow"),
                            );
                            drop(udp);
                            continue;
                        }
                        let dns = dns.clone();
                        let raw = raw.clone();
                        children.spawn(async move { handle_udp(udp, dns, raw).await; });
                    }
                    // ICMP and the other protocols the tunnel does not carry.
                    Ok(ipstack::IpStackStream::UnknownTransport(_)) => {}
                    Ok(ipstack::IpStackStream::UnknownNetwork(data)) => {
                        // IPv6 sinkhole: answer captured IPv6 packets with
                        // ICMPv6 unreachable so senders fail fast to IPv4
                        // instead of waiting out a timeout.
                        if let Some(packet) = icmp::destination_unreachable_v6(&data) {
                            raw.emit(&packet);
                        }
                    }
                    Err(e) => {
                        tod_core::log::error_at(
                            tod_core::log::Layer::Network,
                            format!("tun: the IP stack stopped: {e}"),
                        );
                        // REL-W-03: an unexpected forwarder death must reach
                        // the engine — otherwise the adapter stays up,
                        // packets blackhole, and the UI keeps claiming
                        // Connected (H2 keepalive does not depend on the
                        // stack). Deliberate close/drain never reach here
                        // as an error break, but guard anyway.
                        if !closing.load(std::sync::atomic::Ordering::SeqCst)
                            && !drain.load(std::sync::atomic::Ordering::SeqCst)
                        {
                            notify_tunnel_lost(
                                "the TUN packet forwarder stopped (IP stack error)",
                            );
                        }
                        break;
                    }
                }
            }
        }
    }

    children.abort_all();
    while children.join_next().await.is_some() {}
}

/// Carries one TCP connection from the adapter into the tunnel.
#[cfg(target_os = "windows")]
async fn handle_tcp(
    mut tcp: ipstack::IpStackTcpStream,
    dialer: Arc<Dialer>,
    stats: Arc<Stats>,
    dns: Arc<dns::DnsRelay>,
    pins: Arc<DestPins>,
) {
    use std::time::Duration;

    let flow_id = tod_core::log::next_flow_id();
    let client = tcp.local_addr();
    let dest = tcp.peer_addr();

    // IPv6 sinkhole: the tunnel carries IPv4 only, so an IPv6 flow is
    // refused here (dropping the stream resets it) and the client falls
    // back to IPv4. IPv4-mapped IPv6 keeps the normal path.
    if is_sinkholed_ipv6(dest.ip()) {
        icmp::note_sinkhole_refusal();
        tod_core::log::debug_at(
            tod_core::log::Layer::Transport,
            format!("flow={flow_id} refusing IPv6 flow {client} -> {dest} (sinkhole)"),
        );
        return;
    }

    // Flows addressed to the relay IP itself on non-DNS ports (e.g.
    // Private DNS trying DoT :853 on the system resolver) can never be
    // carried â€” refuse locally instead of a doomed edge round-trip.
    let dest_v4 = ip_v4(dest.ip());
    if dest.port() != 53
        && (dest_v4 == Some(netcfg::DNS_ADDRESS)
            || dest_v4.is_some_and(|v4| v4.octets()[0] == 198 && (v4.octets()[1] & 0xfe) == 18))
    {
        tod_core::log::debug_at(
            tod_core::log::Layer::Transport,
            format!("flow={flow_id} refusing flow to the tunnel resolver address {dest}"),
        );
        return;
    }

    // DNS over TCP is the length-prefixed form of the same relay.
    if dest.port() == 53 {
        tod_core::log::debug_at(
            tod_core::log::Layer::Transport,
            format!("flow={flow_id} accepted DNS-over-TCP from {client}"),
        );
        dns::serve_tcp(tcp, dns).await;
        return;
    }

    tod_core::log::debug_at(
        tod_core::log::Layer::Transport,
        format!("flow={flow_id} accepted TCP from {client} to {dest}"),
    );
    let authority = authority_of(dest);
    let started = std::time::Instant::now();
    // Per-app bypass: attribute this flow to its owning process and, when
    // the exe is listed, splice to a direct connection instead. The
    // destination is pinned off the tunnel for the flow's lifetime (a
    // direct dial would otherwise be captured by the TUN default route
    // and loop back here). DNS above stays tunnel-relayed by design, and
    // while the kill switch drains, this code is never reached at all.
    let bypass_exe = if dialer.has_process_bypass() && !dialer.is_blocked() {
        dialer
            .exe_for_tuple(client, dest)
            .filter(|exe| dialer.is_process_bypassed(exe))
    } else {
        None
    };
    let mut pin_guard = None;
    // The sniff-retry dialer sniffs SNI/Host concurrently with the IP
    // CONNECT and accumulates the first chunk for replay (see
    // dial_tunnel_sniff_retry). It is also replayed on bypass dials.
    let mut first_chunk: Vec<u8> = Vec::new();
    let dial_result = match bypass_exe.as_deref() {
        Some(exe) => match ip_v4(dest.ip()).and_then(|ip| pins.acquire(ip).map(|g| (g, ip))) {
            Some((guard, _)) => {
                pin_guard = Some(guard);
                tokio::time::timeout(
                    Duration::from_secs(40),
                    dialer.dial_direct_bypass(authority.clone(), flow_id, exe),
                )
                .await
            }
            None => {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Network,
                    format!(
                        "flow={flow_id} tun: process bypass for {exe} could not pin {authority} \
                         off the tunnel; using the tunnel"
                    ),
                );
                if let Some(host) = dns.hostname_for(dest.ip()) {
                    let host_auth = format!("{host}:{}", dest.port());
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
                        dial_tunnel_sniff_retry(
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
        },
        None => {
            if let Some(host) = dns.hostname_for(dest.ip()) {
                let host_auth = format!("{host}:{}", dest.port());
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
                    dial_tunnel_sniff_retry(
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
    // Held until the splice below finishes, then dropped (unpins).
    let _pin_guard = pin_guard;
    let mut upstream = match dial_result {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            if e.contains("Prohibited") {
                tod_core::log::throttled_info_at(
                    tod_core::log::Layer::Session,
                    &format!("dial-policy:{authority}"),
                    format!(
                        "flow={flow_id} tun: cannot reach {authority} (from {client}): {} (edge egress policy refusal — expected)",
                        explain_dial_error(&e)
                    ),
                );
            } else {
                tod_core::log::throttled_at(
                    tod_core::log::Layer::Session,
                    &format!("dial:{authority}:{e}"),
                    format!(
                        "flow={flow_id} tun: cannot reach {authority} (from {client}): {}",
                        explain_dial_error(&e)
                    ),
                );
            }
            return;
        }
        Err(_) => {
            tod_core::log::throttled_at(
                tod_core::log::Layer::Session,
                &format!("dial:{authority}:timeout"),
                format!(
                    "flow={flow_id} tun: cannot reach {authority} (from {client}): timed out opening the tunnel through the VPN server"
                ),
            );
            return;
        }
    };

    // Replay the sniffed first chunk (ClientHello / request head) that the
    // tunnel CONNECT consumed as authority, then splice the rest.
    if !first_chunk.is_empty() {
        use tokio::io::AsyncWriteExt as _;
        let mut w = crate::stats::CountingWriter::new(
            &mut upstream,
            &stats,
            crate::stats::ByteDirection::Up,
        );
        if w.write_all(&first_chunk).await.is_err() {
            return;
        }
    }

    // RAII guard: cancelling the flow task mid-splice must not leave the
    // active-connection counter permanently elevated.
    let _connection = stats.connection();
    let (up, down) = splice(tcp, upstream, stats.clone()).await;
    tod_core::log::debug_at(
        tod_core::log::Layer::Transport,
        format!(
            "flow={flow_id} tun: {authority} closed after {:?} (up {up} B, down {down} B)",
            started.elapsed()
        ),
    );
}

/// Copies in both directions, counting the bytes the way the Go build does:
/// `up` is what the machine sent, `down` is what it received.
#[cfg(target_os = "windows")]
async fn splice(
    client: ipstack::IpStackTcpStream,
    upstream: crate::engine::AnyStream,
    stats: Arc<Stats>,
) -> (u64, u64) {
    let (mut client_read, mut client_write) = tokio::io::split(client);
    let (mut up_read, mut up_write) = tokio::io::split(upstream);

    // Keep both copies in this task. Spawning them would leave detached
    // tasks behind when the TUN forwarder is aborted during disconnect.
    // The counting writer updates the shared totals after each successful
    // write, so an open TUN connection shows live traffic in the Home view.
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

    let (up_n, down_n) = tokio::join!(up, down);
    (up_n, down_n)
}

/// Handles one UDP flow: DNS is relayed, everything else is refused.
#[cfg(target_os = "windows")]
async fn handle_udp(
    mut udp: ipstack::IpStackUdpStream,
    dns: Arc<dns::DnsRelay>,
    raw: Arc<RawEmitter>,
) {
    use tokio::io::AsyncReadExt;

    let flow_id = tod_core::log::next_flow_id();
    let dest = udp.peer_addr();
    if is_sinkholed_ipv6(dest.ip()) {
        // Answer once with ICMPv6 unreachable (synthesizing the invoking
        // datagram from the addresses we have) so the sender fails fast
        // to IPv4 instead of waiting out a timer.
        let client = udp.local_addr();
        if let (std::net::IpAddr::V6(client_ip), std::net::IpAddr::V6(server_ip)) =
            (client.ip(), dest.ip())
        {
            let mut original = Vec::with_capacity(48);
            original.push(0x60);
            original.extend_from_slice(&[0, 0, 0]);
            original.extend_from_slice(&8u16.to_be_bytes());
            original.push(17); // UDP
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
        tod_core::log::debug_at(
            tod_core::log::Layer::Network,
            format!("flow={flow_id} accepted DNS-over-UDP to {dest}"),
        );
        // Split the UDP stream before handing it to the resolver. A pending
        // read must never hold the lock needed to write the corresponding
        // answer; otherwise one query waits until another query arrives.
        let (reader, writer) = tokio::io::split(udp);
        let writer = Arc::new(tokio::sync::Mutex::new(writer));
        dns::serve_udp(reader, writer, dns).await;
        return;
    }

    // The tunnel carries TCP only. Refuse the datagram with an ICMP
    // port-unreachable: the client fails the socket at once and retries over
    // TCP, instead of waiting out a QUIC handshake timeout and reporting a
    // network error.
    let client = udp.local_addr();
    tod_core::log::debug_at(
        tod_core::log::Layer::Network,
        format!("flow={flow_id} refusing unsupported UDP flow {client} -> {dest}"),
    );
    let mut buf = [0u8; 2048];
    // Rate-limit refusals: heavy QUIC/WebRTC/P2P traffic would otherwise emit
    // an ICMP packet (and contend on the raw writer lock) per datagram for
    // the flow's whole lifetime. One refusal per 200ms per flow is plenty —
    // the first one already fails the client's socket.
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
        if let (Some(server), Some(client_ip)) = (ip_v4(dest.ip()), ip_v4(client.ip())) {
            let packet = icmp::port_unreachable(server, client_ip, client.port(), dest.port());
            raw.emit(&packet);
        }
    }
}

#[cfg(target_os = "windows")]
fn authority_of(addr: std::net::SocketAddr) -> String {
    match addr.ip() {
        std::net::IpAddr::V4(ip) => format!("{ip}:{}", addr.port()),
        std::net::IpAddr::V6(ip) => format!("[{ip}]:{}", addr.port()),
    }
}

/// Read (consume) one chunk from the client stream within `budget`. The
/// caller MUST replay returned bytes into the upstream before splicing.
#[cfg(any(target_os = "windows", target_os = "android"))]
async fn read_chunk_within(
    stream: &mut ipstack::IpStackTcpStream,
    budget: std::time::Duration,
) -> Vec<u8> {
    use tokio::io::AsyncReadExt as _;
    let mut buf = vec![0u8; 4096];
    match tokio::time::timeout(budget, stream.read(&mut buf)).await {
        Ok(Ok(n)) => {
            buf.truncate(n);
            buf
        }
        _ => Vec::new(),
    }
}

fn authority_is_ip(authority: &str) -> bool {
    let host = authority
        .trim_start_matches('[')
        .split(']')
        .next()
        .unwrap_or(authority);
    let host = host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host);
    host.parse::<std::net::IpAddr>().is_ok()
}

/// Sniff the client's first bytes (TLS SNI / HTTP Host) by slice-polling
/// the stream, then dial the tunnel by hostname when one was found,
/// falling back to the IP authority; on an edge `connection_timeout`
/// failure, accumulate more bytes and retry the CONNECT by hostname once.
///
/// Why this exists (device-verified 2026-12-23, moto g84): Fastly's
/// MASQUE egress accepts hostname CONNECTs in ~100 ms but IP-literal
/// CONNECTs to many destinations stall until the edge's 10 s
/// `connection_timeout` (same destination/session: name 200/115 ms vs
/// IP 502/10170 ms; Cloudflare/GitHub IPs answer by IP too). ipstack
/// delivers the first client segment 1–3 s after accept on Android, so
/// the peek polls in 100 ms slices (stopping as soon as SNI/Host parses,
/// or when the first flight is complete, or at the 4 s budget for
/// server-first protocols). `first_chunk` accumulates every consumed
/// byte for replay after a successful dial.
#[cfg(any(target_os = "windows", target_os = "android"))]
async fn dial_tunnel_sniff_retry(
    dialer: &crate::engine::Dialer,
    flow_id: u64,
    ip_authority: &str,
    port: u16,
    tcp: &mut ipstack::IpStackTcpStream,
    first_chunk: &mut Vec<u8>,
) -> Result<crate::engine::AnyStream, String> {
    let is_ip = authority_is_ip(ip_authority);
    if is_ip {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
        let mut saw_data = false;
        while sniff_hostname(first_chunk).is_none() && std::time::Instant::now() < deadline {
            let chunk = read_chunk_within(tcp, std::time::Duration::from_millis(100)).await;
            if chunk.is_empty() {
                if saw_data {
                    break; // first flight complete, no SNI/Host in it
                }
                continue;
            }
            saw_data = true;
            first_chunk.extend_from_slice(&chunk);
        }
    }
    let authority = match sniff_hostname(first_chunk) {
        Some(host) => {
            tod_core::log::debug_at(
                tod_core::log::Layer::Transport,
                format!("flow={flow_id} tun: CONNECT by hostname {host} (dest {ip_authority})"),
            );
            format!("{host}:{port}")
        }
        None => ip_authority.to_string(),
    };
    let dialed_ip = authority == ip_authority;
    match dialer.dial_tunnel_flow(authority, flow_id).await {
        Ok(s) => Ok(s),
        Err(e) => {
            if !dialed_ip || !e.contains("connection_timeout") {
                return Err(e);
            }
            // IP dial timed out at the edge; the client's first bytes have
            // had the whole dial to arrive — accumulate until SNI/Host
            // parses (bounded), then retry by hostname once.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while sniff_hostname(first_chunk).is_none() && std::time::Instant::now() < deadline {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                let chunk =
                    read_chunk_within(tcp, remaining.min(std::time::Duration::from_millis(100)))
                        .await;
                if chunk.is_empty() {
                    continue;
                }
                first_chunk.extend_from_slice(&chunk);
            }
            match sniff_hostname(first_chunk) {
                Some(host) => {
                    tod_core::log::debug_at(
                        tod_core::log::Layer::Transport,
                        format!(
                            "flow={flow_id} tun: CONNECT by hostname {host} after IP-authority timeout (dest {ip_authority})"
                        ),
                    );
                    dialer
                        .dial_tunnel_flow(format!("{host}:{port}"), flow_id)
                        .await
                }
                None => Err(e),
            }
        }
    }
}

/// Recover a hostname for the CONNECT authority from the first client
/// bytes: TLS ClientHello SNI, else the HTTP Host header.
#[cfg(any(target_os = "windows", target_os = "android"))]
fn sniff_hostname(bytes: &[u8]) -> Option<String> {
    tls_sni(bytes)
        .or_else(|| http_host(bytes))
        .filter(|h| valid_hostname(h))
}

#[cfg(any(target_os = "windows", target_os = "android"))]
fn valid_hostname(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 253
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
        && s.parse::<std::net::IpAddr>().is_err()
}

/// Minimal bounds-checked TLS ClientHello SNI extraction. Any structural
/// anomaly yields None (caller falls back to the IP authority).
#[cfg(any(target_os = "windows", target_os = "android"))]
fn tls_sni(bytes: &[u8]) -> Option<String> {
    fn u16be(b: &[u8], at: usize) -> Option<usize> {
        Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]) as usize)
    }
    // Record header: type(1)=22 handshake, version(2), length(2).
    if bytes.first() != Some(&22) {
        return None;
    }
    let mut p = 5usize;
    if bytes.get(p) != Some(&1) {
        return None; // not a ClientHello
    }
    p += 1; // handshake type
    p += 3; // handshake length
    p += 2 + 32; // client version + random
    let sid_len = *bytes.get(p)? as usize;
    p += 1 + sid_len;
    let suites_len = u16be(bytes, p)?;
    p += 2 + suites_len;
    let comp_len = *bytes.get(p)? as usize;
    p += 1 + comp_len;
    let ext_total = u16be(bytes, p)?;
    p += 2;
    let ext_end = p.checked_add(ext_total)?.min(bytes.len());
    while p + 4 <= ext_end {
        let etype = u16be(bytes, p)?;
        let elen = u16be(bytes, p + 2)?;
        p += 4;
        let body_end = p.checked_add(elen)?.min(ext_end);
        if etype == 0 {
            // server_name list: u16 len, then entries type(1)+len(2)+name.
            let mut q = p;
            let _list_len = u16be(bytes, q)?;
            q += 2;
            let name_type = *bytes.get(q)?;
            let name_len = u16be(bytes, q + 1)?;
            q += 3;
            if name_type != 0 {
                return None;
            }
            let name = bytes.get(q..q.checked_add(name_len)?)?;
            return String::from_utf8(name.to_vec()).ok();
        }
        p = body_end;
    }
    None
}

/// HTTP Host header extraction from a request head buffered in one chunk.
#[cfg(any(target_os = "windows", target_os = "android"))]
fn http_host(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    let mut lines = text.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_ascii_whitespace();
    let method = parts.next()?;
    let version = parts.nth(1)?;
    if !method.bytes().all(|b| b.is_ascii_uppercase()) || !version.starts_with("HTTP/1.") {
        return None;
    }
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("host") {
                let v = value.trim();
                // Strip a trailing :port (bracketed IPv6 hosts are left to
                // the IP-authority fallback — valid_hostname rejects them).
                let host = match v.rsplit_once(':') {
                    Some((h, port))
                        if port.bytes().all(|b| b.is_ascii_digit()) && !port.is_empty() =>
                    {
                        h
                    }
                    _ => v,
                };
                return Some(host.to_string());
            }
        }
    }
    None
}

#[cfg(all(test, any(target_os = "windows", target_os = "android")))]
mod sniff_tests {
    use super::{http_host, tls_sni, valid_hostname};

    fn client_hello(sni: &str) -> Vec<u8> {
        // Minimal ClientHello: record + handshake + versions/random,
        // empty session id, one cipher suite, null compression, one SNI ext.
        let mut ext = Vec::new();
        let mut list = Vec::new();
        list.push(0); // name type host_name
        list.extend_from_slice(&(sni.len() as u16).to_be_bytes());
        list.extend_from_slice(sni.as_bytes());
        let mut entry = Vec::new();
        entry.extend_from_slice(&(list.len() as u16).to_be_bytes());
        entry.extend_from_slice(&list);
        ext.extend_from_slice(&0u16.to_be_bytes());
        ext.extend_from_slice(&(entry.len() as u16).to_be_bytes());
        ext.extend_from_slice(&entry);

        let mut body = Vec::new();
        body.extend_from_slice(&[0x03, 0x03]); // client version
        body.extend_from_slice(&[0u8; 32]); // random
        body.push(0); // session id len
        body.extend_from_slice(&2u16.to_be_bytes()); // suites len
        body.extend_from_slice(&[0x13, 0x01]); // one suite
        body.push(1); // compression len
        body.push(0); // null compression
        body.extend_from_slice(&(ext.len() as u16).to_be_bytes());
        body.extend_from_slice(&ext);

        let mut hs = vec![1u8];
        hs.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
        hs.extend_from_slice(&body);
        let mut rec = vec![22u8, 0x03, 0x01];
        rec.extend_from_slice(&(hs.len() as u16).to_be_bytes());
        rec.extend_from_slice(&hs);
        rec
    }

    #[test]
    fn sni_and_host_extraction() {
        assert_eq!(
            tls_sni(&client_hello("www.example.com")).as_deref(),
            Some("www.example.com")
        );
        assert_eq!(
            tls_sni(b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n"),
            None
        );
        assert_eq!(tls_sni(&client_hello("x")[..12]), None);
        assert_eq!(
            http_host(b"GET /a HTTP/1.1\r\nHost: example.com:8080\r\n\r\n").as_deref(),
            Some("example.com")
        );
        assert_eq!(http_host(b"GET /a HTTP/1.1\r\nX-A: 1\r\n\r\n"), None);
        assert!(valid_hostname("a-b.example.com"));
        assert!(!valid_hostname("93.184.215.14"));
        assert!(!valid_hostname("bad host"));
        assert!(!valid_hostname(""));
    }
}

/// Turns the edge's HTTP status into something a user can act on.
/// "502 Bad Gateway: Destination IP Prohibited" is Fastly's egress policy
/// refusing a destination â€” nothing about the local machine is wrong.
#[cfg(target_os = "windows")]
fn explain_dial_error(err: &str) -> String {
    if err.contains("Destination IP Prohibited") {
        "the VPN server refuses to route to it (its egress blocks that address)".to_string()
    } else if err.contains("Destination Port Prohibited") {
        "the VPN server does not carry that port".to_string()
    } else if err.to_ascii_lowercase().contains("connection_timeout") {
        "the VPN server timed out reaching that server (Todnet rotates to another edge if it keeps failing)".to_string()
    } else if err.contains("502") || err.contains("503") {
        format!("the VPN server could not reach it: {err}")
    } else if err.contains("timeout") || err.contains("deadline") {
        "timed out opening the tunnel through the VPN server".to_string()
    } else {
        err.to_string()
    }
}

#[cfg(target_os = "windows")]
fn filter_non_physical_competing_routes(
    routes: Vec<netcfg::DefaultRoute>,
    physical: Option<(std::net::Ipv4Addr, u32)>,
) -> Vec<netcfg::DefaultRoute> {
    let Some((phys_gw, phys_if)) = physical else {
        return routes;
    };
    routes
        .into_iter()
        .filter(|r| !(r.if_index == phys_if && r.gateway == phys_gw))
        .collect()
}

#[cfg(target_os = "windows")]
fn is_elevated() -> bool {
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = windows::Win32::Foundation::HANDLE::default();
        let cur = GetCurrentProcess();
        let ok = OpenProcessToken(cur, TOKEN_QUERY, &mut token);
        if ok.is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret = 0u32;
        let r = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut std::ffi::c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret,
        );
        let _ = windows::Win32::Foundation::CloseHandle(token);
        r.is_ok() && elevation.TokenIsElevated != 0
    }
}

#[cfg(all(test, target_os = "windows"))]
mod competing_route_tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn filters_out_own_physical_gateway_but_keeps_other_routes() {
        let physical_gw = Ipv4Addr::new(192, 168, 1, 1);
        let routes = vec![
            netcfg::DefaultRoute {
                if_index: 9,
                gateway: physical_gw,
                metric: 50,
            },
            netcfg::DefaultRoute {
                if_index: 14,
                gateway: Ipv4Addr::new(10, 0, 0, 1),
                metric: 25,
            },
        ];
        let filtered = filter_non_physical_competing_routes(routes.clone(), Some((physical_gw, 9)));
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].if_index, 14);

        let unfiltered = filter_non_physical_competing_routes(routes, None);
        assert_eq!(unfiltered.len(), 2);
    }
}
