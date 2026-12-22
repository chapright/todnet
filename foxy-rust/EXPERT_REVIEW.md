# Comprehensive Expert Codebase Review (`foxy-rust`)

**Date:** 2026-12-21  
**Scope:** Complete read-only audit of `foxy-rust` conducted sequentially by **8 specialized expert reviewers** — 2 OS-specific experts (Windows and Android) for each of 4 areas:

1. Connection Consistency, Reliability & Tunnel Protocol (Windows & Android)
2. Performance, Throughput, Battery, Memory & Speed (Windows & Android)
3. Auth, Security, Privacy, DNS & Leak Protection (Windows & Android)
4. Platform Integration, Architecture, UX/UI & Build/Release (Windows & Android)

Every finding below is grounded directly in the source files reviewed, including exact file paths, line numbers, root causes, impacts, and concrete fixes.

---

## Table of Contents

- [1. Windows — Connection Consistency, Reliability & Tunnel Protocol](#1-windows--connection-consistency-reliability--tunnel-protocol)
- [2. Android — Connection Consistency, Reliability & Tunnel Protocol](#2-android--connection-consistency-reliability--tunnel-protocol)
- [3. Windows — Performance, Throughput, Latency & Memory](#3-windows--performance-throughput-latency--memory)
- [4. Android — Performance, Throughput, Battery, Memory & Speed](#4-android--performance-throughput-battery-memory--speed)
- [5. Windows — Auth, Security, Privacy, DNS & Leak Protection](#5-windows--auth-security-privacy-dns--leak-protection)
- [6. Android — Auth, Security, Privacy, DNS & Leak Protection](#6-android--auth-security-privacy-dns--leak-protection)
- [7. Windows — Platform Integration, Architecture, UX/UI & Build/Release](#7-windows--platform-integration-architecture-uxui--buildrelease)
- [8. Android — Platform Integration, Architecture, UX/UI & Build/Release](#8-android--platform-integration-architecture-uxui--buildrelease)

---

## 1. Windows — Connection Consistency, Reliability & Tunnel Protocol

Reviewed core networking, TUN, proxy, DNS, ICMP, bypass, latency, and Windows lifecycle files.

### 1.1 Critical / High-Impact Reliability & Connection Consistency Issues

#### 1. No OS network-change listener; stale gateway & pinned routes survive Wi-Fi/Ethernet switches
- **Where:** `crates/tod-net/src/tun/mod.rs:624-656`, `crates/tod-net/src/tun/mod.rs:977-1000` (`DestPins::gateway`), `apps/windows/src/win32.rs:29-58` (`lifecycle_subclass_proc`)
- **Root cause:** `configure_network()` pins edge `/32` host routes, bypass domain `/32` routes, and `LOCAL_PREFIXES` routes once at connect time using the initial `(gw, gw_idx)`. `DestPins` caches `gateway` permanently for the adapter lifetime with zero invalidation. `win32.rs` handles `WM_ENDSESSION` and `WM_POWERBROADCAST`, but has no `NotifyIpInterfaceChange` / `NotifyRouteChange2` listener.
- **Symptom:** Switching Wi-Fi ↔ Ethernet, docking/undocking, or DHCP gateway changes leaves edge `/32` routes, local bypass routes, and process-bypass pins pointing at the old gateway/interface index. Traffic stalls until keepalive times out, and subsequent rebuilds can keep dialing through a dead route.
- **Fix:** Register `NotifyIpInterfaceChange` (or `NotifyRouteChange2`) via `IpHelper`. When the best physical `(gw, if_index)` changes: invalidate `DestPins::gateway`, re-pin active edge IP(s) and `LOCAL_PREFIXES` to the new `(gw, gw_idx)`, delete old pins, and call `engine.request_probe()`.

#### 2. Kill-switch reconnect deadlocks on DNS for `pin_control_plane_hosts()` & can fail `physical_gateway()`
- **Where:** `crates/tod-net/src/engine.rs:1258-1264`, `crates/tod-net/src/engine.rs:2482-2550` (`pin_control_plane_hosts`), `crates/tod-net/src/tun/mod.rs:599-623`
- **Root cause:**
  1. When reconnecting while `blocked_tun` holds `0.0.0.0/0` and DNS `198.18.0.2`, `pin_control_plane_hosts()` calls `tokio::net::lookup_host()` *before* control-plane hosts are pinned. Those DNS queries are routed into the draining `blocked_tun` adapter and time out.
  2. When the kill switch suppresses competing default routes via `netsh interface ipv4 delete route prefix=0.0.0.0/0` (`crates/tod-net/src/tun/netcfg.rs:124-137`), `physical_gateway()` relies on `GetAdaptersAddresses` still reporting `FirstGatewayAddress`. If a static/VPN adapter stops reporting it after route deletion, `configure_network()` refuses to start (`tun/mod.rs:614-623`) and reconnect fails permanently.
- **Fix:** Cache resolved IPv4s for Guardian/FxA/serverlist while the tunnel is healthy (matching `last_edge_ips`), so `pin_control_plane_hosts()` works offline during kill-switch recovery. Persist the last known physical `(gateway, if_index)` before suppressing routes so reconnect does not depend solely on `FirstGatewayAddress`.

#### 3. Egress-timeout rotation mutates `last_config.location` before proving the alternate works, and can deadlock DNS if rotation resolve failed
- **Where:** `crates/tod-net/src/engine.rs:765-789`, `crates/tod-net/src/engine.rs:1916-1931`, `crates/tod-net/src/engine.rs:2116-2147`
- **Root cause:**
  1. In `request_edge_rotation()`, even if `normalize_proxy_url(&alternate.host)` fails (or returns empty IPs), lines 784-787 still set `next_rebuild_ips = Some((host, []))`, overwrite `next_rebuild_location`, and call `session.close()`.
  2. `dial_edge()` then sees empty cached IPs and falls back to `tokio::net::lookup_host()` through the dead TUN DNS relay.
  3. `rebuild_session()` permanently overwrites `last_config.location` (`engine.rs:1922`) before the alternate connects, and retries only that single host for the entire 60s `REBUILD_BUDGET`.
- **Fix:** Abort rotation if `normalize_proxy_url` fails to return any global IPv4 IP (or if `pin_host` fails in TUN mode). In `rebuild_session()`, keep the previous location as fallback and cycle through alternates after 1-2 failed attempts instead of spending the full 60s budget on one unreachable host.

#### 4. Subprocess-based `netsh`/`route` teardown can exceed the 8s quit timeout and hang on wedged Windows services
- **Where:** `crates/tod-net/src/tun/netcfg.rs:203-224` (`run_hidden`), `apps/windows/src/win32.rs:115` (`request_quit`), `apps/windows/src/win32.rs:38-45` (`WM_ENDSESSION`)
- **Root cause:**
  1. `run_hidden()` spawns synchronous `route.exe`/`netsh.exe` processes with **no timeout**. Teardown runs 15–30 sequential subprocesses (default route + 8 `LOCAL_PREFIXES` + edge/bypass `/32` pins + 2 IPv6 sinkhole deletes + `ipconfig /flushdns` + competing route restores).
  2. `request_quit()` caps `eng.disconnect()` at **8s**, then sets `QUIT_READY = true` → `ControlFlow::Exit` (`process::exit`), skipping `TunHandle::drop`.
  3. `WM_ENDSESSION` runs `SystemProxy::recover()` and `netcfg::recover_block_rules()`, which restores `killswitch-restore.json` and removes the IPv6 sinkhole, **but does not remove active `LOCAL_PREFIXES` or edge `/32` routes** pinned on the physical interface.
- **Fix:** Replace `route.exe`/`netsh.exe` calls with direct Win32 `IpHelper` APIs (`CreateIpForwardEntry2`, `DeleteIpForwardEntry2`, `SetIpInterfaceEntry`, `CreateUnicastIpAddressEntry`) — <1ms per call, locale-independent, no hanging child processes. If keeping `Command::output()` temporarily, add a strict per-command timeout.

#### 5. `GetExtendedTcpTable` lacks retry on `ERROR_INSUFFICIENT_BUFFER` (122)
- **Where:** `crates/tod-net/src/process_bypass.rs:163-193`
- **Root cause:** Between the first sizing call and the second data call, the OS TCP table can grow. The function returns an empty `HashMap` on `rc != 0` instead of retrying.
- **Symptom:** Under high connection churn, per-process bypass intermittently fails to attribute sockets and silently routes bypassed apps through the tunnel.
- **Fix:** Loop up to 3–4 times when `rc == 122` (`ERROR_INSUFFICIENT_BUFFER`), refreshing `size` each attempt.

#### 6. Wake-from-sleep probe can be skipped by `PROBE_DEBOUNCE` and uses an aggressive 8s timeout on waking Wi-Fi
- **Where:** `crates/tod-net/src/masque.rs:540-560`, `apps/windows/src/win32.rs:46-54`
- **Root cause:**
  1. `if is_probe && last_ping_ok.is_some_and(|at| at.elapsed() < PROBE_DEBOUNCE)` can skip a legitimate wake probe if QPC/`Instant` did not advance across S3 sleep on a given Windows platform/VM.
  2. Immediately sending an 8s H2 PING at `PBT_APMRESUMEAUTOMATIC` races Windows WLAN re-association/DHCP (often 2–10s), tearing down healthy sessions prematurely and consuming `rapid_deaths` / `REBUILD_BUDGET`.
- **Fix:** Distinguish forced wake/network-change probes (bypass `PROBE_DEBOUNCE`) from DNS/CONNECT-triggered probes, and allow one brief retry (or slightly wider grace window) before aborting the H2 driver after wake.

### 1.2 Medium-Impact Improvements

- **Missing `remove_ipv6_sinkhole()` on kill-switch DNS refusal path:** `crates/tod-net/src/tun/mod.rs:473-489` omits `netcfg::remove_ipv6_sinkhole()`, unlike lines 426-427 and 491-492.
- **Friendly adapter name instead of `if_index` in `netsh` calls:** `netcfg.rs:429-504` (`set_address`) and `netcfg.rs:652-680` (`add_ipv6_sinkhole`) pass `name=Todnet`/`interface=Todnet`, which can collide if a ghost adapter exists (e.g. `"Todnet 2"`), even though `tun/mod.rs:397-408` already obtains the exact `if_index`. Use `if_index` everywhere.
- **`physical_gateway()` does not exclude other virtual/tunnel adapters:** `netcfg.rs:364-377` picks the lowest-metric up adapter with a gateway other than `ADAPTER_NAME`. On developer machines with WSL/Hyper-V/Docker/VMware `vEthernet` adapters, this can pick the wrong interface. Prefer `GetBestRoute2` or filter by interface type (`IfType`).
- **No rate-limiting on ICMP port-unreachable replies:** `tun/mod.rs:1440-1452` emits an ICMPv4 packet for *every* non-DNS UDP datagram received until the 30s `udp_timeout` expires. Heavy QUIC/WebRTC/P2P traffic can contend on `RawEmitter`'s writer mutex. Rate-limit replies per flow (e.g. 1 per 200ms).
- **No Happy Eyeballs in `dial_h2`:** `masque.rs:359-463` dials resolved addresses sequentially with a 5s per-address cap. A single blackholed edge IP stalls every connect/reconnect by 5s. A 250–300ms staggered attempt across the top 2–3 global IPv4s cuts failover dramatically.
- **Exit verification never tests the TUN data/DNS path:** `engine.rs:1640-1685` always probes through `http://{proxy_addr}`. In TUN mode, this verifies the MASQUE H2 session but does not detect Windows routing metric conflicts, third-party VPN hijacks, or DNS leaks outside `198.18.0.2`. Also creates a fresh `reqwest::Client` every probe instead of caching one (`engine.rs:2739-2750`).
- **No transient retry/backoff in `fetch_pass_with_retry()`:** `engine.rs:2582-2597` only retries on `TokenInvalid`, not transient network/5xx errors on initial `connect()`.
- **`DestPins::acquire()` spawns blocking `route.exe` per new bypassed IP inside `handle_tcp`:** `tun/mod.rs:1253`, and `ProcessResolver::pid_for()` holds a `parking_lot::Mutex` across the `GetExtendedTcpTable` syscall (`process_bypass.rs:212-243`).

### 1.3 Subtle Windows-Specific Edge Cases

- **`LOCAL_PREFIXES` routes `224.0.0.0/4` and `255.255.255.255/32` via the gateway:** `netcfg.rs:80-89` passes multicast/broadcast through `route add <dest> mask <mask> <gw>`. On many Windows builds `255.255.255.255` fails with warnings and multicast should be on-link, not gateway-routed.
- **`ipstack` has no TCP window scaling (64 KiB cap):** `tun/mod.rs:519-529` sets 256 KiB buffers, but `ipstack` saturates advertised window at `u16::MAX` (64 KiB). Local loopback RTT is tiny so usually fine, but heavy bursts under scheduler load can stall briefly.
- **Inactivity vs sliding window in `note_egress_timeout`:** `engine.rs:146-148` overwrites `entry.0 = now` on every timeout, so 4 timeouts separated by 9 minutes each (27+ min span) still trigger rotation despite the 600s constant.
- **`httpproxy.rs:180-183` writes 400 on empty EOF:** Browser speculative preconnects/WinINET probes that close immediately cause a wasted `400 Bad Request` write attempt.
- *(Positive notes)* `wintun.dll` SHA-256 verification (`tun/mod.rs:42-82`), single-instance / DPI / WebView2 / `SystemProxy` crash recovery (`win32.rs`, `sysproxy.rs`) are solid (atomic `proxy-restore.json`, `no_proxy()` loopback check, `remove_legacy_autostart()`).

### 1.4 Quick Wins vs Larger Architectural Improvements

**Quick wins (< 1 day each):**
1. Add retry loop on `ERROR_INSUFFICIENT_BUFFER` (122) in `process_bypass.rs:163-193`.
2. Add `netcfg::remove_ipv6_sinkhole()` in `tun/mod.rs:473-489`.
3. Guard `request_edge_rotation()` (`engine.rs:770-788`) so failed DNS/pin does not close the live session or overwrite `last_config.location` before success.
4. Rate-limit ICMP port-unreachable in `tun/mod.rs:1440-1452`.
5. Bypass `PROBE_DEBOUNCE` for OS wake/network-change probes (`masque.rs:555`).
6. Drop `255.255.255.255` from gateway-routed `LOCAL_PREFIXES` (`netcfg.rs:88`) and pass `if_index` instead of `ADAPTER_NAME` to `netsh`.
7. Add a timeout to `run_hidden()` subprocesses (`netcfg.rs:203-224`) and cache control-plane IPs for `pin_control_plane_hosts()`.

**Larger architectural improvements:**
1. Replace `netsh`/`route` subprocesses with native Win32 `IpHelper` APIs (`CreateIpForwardEntry2`, `DeleteIpForwardEntry2`, `GetBestRoute2`, `SetIpInterfaceEntry`, `CreateUnicastIpAddressEntry`).
2. Add `NotifyIpInterfaceChange` / `NotifyRouteChange2` network-change watcher wired into `Engine` to re-pin routes, invalidate `DestPins`, and trigger liveness probes on Wi-Fi/Ethernet switches and DHCP renewals.
3. Staggered Happy Eyeballs dialing in `masque.rs` + alternate-edge fallback inside `rebuild_session()`.
4. TUN-mode exit/DNS verification probe that bypasses `127.0.0.1:<http_port>` to verify actual OS routing and `198.18.0.2` DNS resolution.

---

## 2. Android — Connection Consistency, Reliability & Tunnel Protocol

Reviewed `TodnetVpnService.java`, `MainActivity.java`, `apps/android/src/lib.rs`, `main.rs`, `Cargo.toml`, `network_security_config.xml`, `tun/android.rs`, `tun/mod.rs`, `tun/dns.rs`, `tun/icmp.rs`, `engine.rs`, `masque.rs`, `process_bypass.rs`, `bypass.rs`, `httpproxy.rs`, and `socks5.rs`.

### 2.1 Critical / High-Impact Reliability & Consistency Bugs

#### 1. TUN reader EOF/error silently kills the packet pump without calling `engine.tunnel_lost()`
- **Location:** `crates/tod-net/src/tun/android.rs:145, 306-313, 328-331, 424-430, 461-467` (vs doc comment at `engine.rs:2373-2375`)
- **Root cause:** When `poll()` hits `POLLERR | POLLHUP | POLLNVAL` or `read()` errors, the reader thread drops `tx` and exits. `AndroidDevice::poll_read` converts channel close into `Ok(())` (EOF), and `forward_loop_android` logs `"packet pump ended"` and `break`s. `Engine::tunnel_lost()` is never invoked (only `VpnService.onRevoke()` calls it).
- **Symptom:** UI, `Engine::status()`, and notification keep reporting `Connected` / "Protected" while all device traffic is blackholed.
- **Fix:** Pass a `Weak<Engine>` or `tunnel_lost` callback into `tun::android::start()` and trigger it whenever `forward_loop_android` exits due to reader/stack error (not `shutdown.changed()`).

#### 2. Foreground service is demoted during transient reconnects and kill-switch blocked state
- **Location:** `apps/android/java/org/todnet/rust/MainActivity.java:386-395`, `TodnetVpnService.java:178-183`
- **Root cause:** `MainActivity.startStatusNotifications()` polls `/api/status` every 5s and checks only `"connected".equals(status.optString("state"))`. On *any* non-`connected` state — including `connecting` (session rebuild) or `error` with `blocked: true` (kill switch) — it sends `ACTION_STOP_FOREGROUND` to `TodnetVpnService`.
- **Symptom:** Android 8+ kills the demoted process within seconds during a rebuild or while holding a kill-switch TUN fd, dropping the VPN and exposing traffic. Also, `onStartCommand` returns `START_NOT_STICKY` and ignores Always-On VPN restarts.
- **Fix:** Never send `ACTION_STOP_FOREGROUND` while `state == "connecting"` or `blocked == true` (better: move notification lifecycle entirely into `TodnetVpnService` driven by JNI state callbacks, and check `nativeShouldKeepAlive()` before demoting).

#### 3. Network handoff (Wi-Fi ↔ cellular) is blind, debounced, and never updates `setUnderlyingNetworks`
- **Location:** `TodnetVpnService.java:159-171`, `apps/android/src/lib.rs:169-176`, `crates/tod-net/src/engine.rs:2367-2371`, `crates/tod-net/src/masque.rs:540-542, 555-557`
- **Root cause:**
  - `NetworkCallback` only overrides `onAvailable`/`onLost` (missing `onCapabilitiesChanged`/`onLinkPropertiesChanged`), ignores the `Network` handle, and never calls `VpnService.setUnderlyingNetworks()`.
  - `nativeNetworkChanged()` only calls `engine.request_probe()`, which is subject to `PROBE_DEBOUNCE = 5s` (`masque.rs:542`). If a ping succeeded 2s earlier on the old Wi-Fi, the handover probe is **silently dropped**.
  - Even when the probe runs, it waits `PROBE_PING_TIMEOUT = 8s` on a socket bound to the dead source IP before replacing the session.
- **Symptom:** 5–30s stalls/blackholes on every Wi-Fi ↔ cellular switch; inaccurate meteredness/validation in Android ConnectivityManager.
- **Fix:** Track the active `Network` and call `setUnderlyingNetworks(new Network[]{network})` (or `null` when lost). Pass a `force_rebuild` / network-generation bump from Java on real default-network changes (bypassing `PROBE_DEBOUNCE`), and distinguish `onLost` (pause/wait for connectivity instead of burning `REBUILD_BUDGET`) from `onAvailable` (trigger immediate rebuild/probe).

#### 4. `dial_edge()` pins stale edge IPs across network changes — breaks IPv6-only/NAT64 carriers and Fastly IP churn
- **Location:** `crates/tod-net/src/engine.rs:2116-2147`
- **Root cause:** `dial_edge()` always reuses `self.last_edge_ips` whenever non-empty for `location.host`. That workaround is only needed on Windows TUN (to avoid resolving via the dead TUN DNS relay). On Android, `addDisallowedApplication("org.todnet.rust")` (`TodnetVpnService.java:130`) exempts our own process from the TUN, so OS DNS always uses the physical network.
- **Symptom:** Moving from IPv4 Wi-Fi to an IPv6-only/NAT64 carrier (or a different PoP/IP) retries the old unroutable IPv4 literals for the full 60s `REBUILD_BUDGET`, then fails completely.
- **Fix:** On `#[cfg(target_os = "android")]`, re-resolve `location.host` in `dial_edge()` on failed attempts or after a network change (falling back to cached IPs only if DNS fails).

#### 5. Raw `edge_fd` reuse risk in `MasqueSession::protect_edge_socket()`
- **Location:** `crates/tod-net/src/masque.rs:219-220, 474-478, 700-725`, `crates/tod-net/src/engine.rs:1398, 2031`
- **Root cause:** `H2Handle` stores a raw `RawFd` (`i32`) copied from the `TcpStream`. If the H2 `conn` task closes and drops the stream before `protect_edge_socket()` executes, that integer fd can be recycled by the kernel for an unrelated socket (e.g., TUN fd, loopback server, DNS) and get passed to `VpnService.protect(fd)`.
- **Fix:** Guard `protect_edge_socket()` behind `if !self.is_alive() { return; }` at minimum, or better, hold an `Arc` / `OwnedFd` clone (or `Weak` handle) — or drop the post-connect re-protect on Android since `addDisallowedApplication("org.todnet.rust")` + pre-connect `protect()` already covers our UID (and log loudly if `addDisallowedApplication` fails at `TodnetVpnService.java:130-132`).

#### 6. Exit verification always fails on Android TUN mode
- **Location:** `crates/tod-net/src/engine.rs:1323, 1428-1432, 1633, 1649-1652, 2733-2735`
- **Root cause:** `skip_local_proxies = cfg!(target_os = "android") && cfg.tun_mode` disables the local HTTP/SOCKS proxies, leaving `http_addr` empty. `spawn_exit_verification()` still runs and calls `verify_exit_through_proxy("")`, which always errors with `"the local HTTP proxy is not available"`.
- **Symptom:** Spurious `exit_error` and warning on every Android TUN connect and rebuild whenever `verify_exit` is enabled.
- **Fix:** On Android TUN mode, either skip exit verification cleanly or probe directly through the TUN/edge session instead of requiring a local HTTP proxy listener.

#### 7. Kill-switch lies after `VpnService.onRevoke()`
- **Location:** `crates/tod-net/src/engine.rs:2376-2420`, `apps/android/src/lib.rs:182-198`, `crates/tod-net/src/tun/mod.rs:801`
- **Root cause:** When Android revokes the VPN, the OS has already torn down the TUN interface and routes. Yet `tunnel_lost()` still sets `st.blocked = kill_switch` and stores the dead `TunHandle` in `self.blocked_tun`. Also `_kill_switch` is ignored in `tun/mod.rs:801`.
- **Symptom:** UI claims traffic is blocked by kill switch while traffic actually flows unprotected on the physical network.
- **Fix:** Add a `revoked_by_os: bool` parameter (or distinct path) so OS revocation sets `blocked = false` and closes the handle instead of claiming kill-switch protection.

### 2.2 Medium-Impact Improvements

- **`nativeUnregisterService()` does not notify the engine when Android destroys the service** (`apps/android/src/lib.rs:154-162`, `TodnetVpnService.java:194-210`): Clears `SERVICE`, hooks, and any parked fd, but leaves an active `AndroidDevice`/`Engine` thinking it is `Connected`. Call `engine.tunnel_lost("VPN service destroyed")` if a TUN tunnel is active.
- **`startForeground()` failures on Android 14+ background starts are swallowed** (`TodnetVpnService.java:74-87, 137`): If `establishTunnel()` runs from a Rust background thread while app is backgrounded, `ForegroundServiceStartNotAllowedException` is only logged and VPN runs unprotected. Start foreground from `MainActivity` on Connect tap and surface failure.
- **Airplane mode / prolonged outage exhausts `REBUILD_BUDGET` (60s) permanently** (`engine.rs:694, 1944-2062`): Suspend retries while offline (`onLost`) and kick immediate reconnect on `onAvailable`.
- **`MainActivity.onDestroy()` / `nativeStop()` race window** (`MainActivity.java:464-467`, `apps/android/src/lib.rs:422-450`): A Connect initiated between `nativeShouldKeepAlive()` check and `nativeStop()` acquiring `LIFECYCLE` gets killed. `nativeStop()` also unconditionally clears `SERVICE` and hooks even if `TodnetVpnService` is still running.
- **`connect_edge_tcp()` uses `spawn_blocking` for TCP connect** (`masque.rs:291-322`): Detached task continues holding the fd and blocking a thread after outer timeout fires. Replace with async non-blocking `socket2` + `protect_socket` + `TcpSocket`/`AsyncFd`.
- **`MainActivity.startStatusNotifications()` polls loopback every 5s even when backgrounded** (`MainActivity.java:301-405`): Move notification updates to `TodnetVpnService` pushed from Rust.

### 2.3 Subtle Android-Specific Edge Cases

- **`AndroidEmitter::emit()` drops ICMP/ICMPv6 refusals on `WouldBlock`:** `tun/android.rs:241-250` sets `O_NONBLOCK` on the TUN fd, but `emit()` (`tun/android.rs:207-215`) calls blocking `write_all()` directly with no retry/readiness wait. Under load, QUIC (`port_unreachable`) and IPv6 (`destination_unreachable_v6`) refusals are silently dropped.
- **Per-app bypass is effectively Windows-only:** `tun/android.rs:518-524` calls `dialer.exe_for_tuple()` → `snapshot_owner_pids()` (`process_bypass.rs:195-198` → always empty on non-Windows). Android split tunneling requires `Builder.addDisallowedApplication(pkg)` in Java.
- **Doze & H2 keepalive latency:** `masque.rs:540-544` uses `interval(30s)` with `MissedTickBehavior::Skip` (prevents ping storms) and `PERIODIC_PING_TIMEOUT = 25s`. If carrier NAT drops an idle TCP socket during Doze, the first wake-time request can stall up to 25s unless escalated to 8s by a DNS failure.
- **MTU 1500 (`TodnetVpnService.java:126`, `tun/android.rs:356`, `dns.rs:34`):** Keep all three constants in sync if lowering to 1400/1420 for cellular buffers.
- **Dead code:** `MainActivity.readTokenFile()` (`MainActivity.java:407-421`), `TodnetVpnService.nativeProvideTunFd` declaration (`TodnetVpnService.java:37`).

### 2.4 Quick Wins vs Larger Architectural Improvements

**Quick wins:**
1. Fix `MainActivity.startStatusNotifications()` so it never sends `ACTION_STOP_FOREGROUND` while `state == "connecting"` or `blocked == true`.
2. Wire `forward_loop_android` exit errors to `engine.tunnel_lost(...)`.
3. Fix `tunnel_lost()` on OS revocation to clear `blocked = false`.
4. Skip or adapt `spawn_exit_verification()` on Android TUN mode.
5. Guard `protect_edge_socket()` with `self.is_alive()` and log loudly if `addDisallowedApplication` throws.
6. On Android, let `dial_edge()` re-resolve `location.host` instead of reusing stale `last_edge_ips`.
7. Call `engine.tunnel_lost()` in `nativeUnregisterService()` when a TUN is active.

**Larger architectural improvements:**
1. Service-owned lifecycle & notifications (`onStartCommand` handling Always-On VPN, `START_STICKY`, JNI state callbacks instead of Activity polling).
2. Connectivity-aware reconnection state machine (`onAvailable`, `onLost`, `onCapabilitiesChanged`, `onLinkPropertiesChanged`, `setUnderlyingNetworks()`, bypass `PROBE_DEBOUNCE`, suspend `REBUILD_BUDGET` offline).
3. Non-blocking `connect_edge_tcp()` via async socket after `protect_socket()`.
4. Native Android per-app split tunneling via `VpnService.Builder.addDisallowedApplication()`.

---

## 3. Windows — Performance, Throughput, Latency & Memory

Release profile in `foxy-rust/Cargo.toml:59-64` is already well-tuned (`opt-level = 3`, `lto = true`, `codegen-units = 1`, `strip = true`, `panic = "abort"`).

### 3.1 Top Throughput & Latency Bottlenecks

1. **TUN TCP receive window hard-capped at 64 KB (no RFC 1323 window scaling)** — `crates/tod-net/src/tun/mod.rs:519-529`
   - `read_buffer_size` and `max_unacked_bytes` are raised to 256 KB, but `ipstack` advertises a `u16` window without scaling, capping every TUN TCP flow at 64 KB in flight.
   - **Fix:** Upgrade/patch `ipstack` for window scaling or evaluate an alternative userspace stack (e.g., `smoltcp` with large windows).
2. **~16–20+ sequential `netsh.exe` / `route.exe` / `ipconfig.exe` subprocess spawns during TUN connect (and ~12+ on disconnect)** — `crates/tod-net/src/tun/netcfg.rs:203-240, 429-504, 526-619, 652-708, 803-867` & `tun/mod.rs:289-304`
   - `GetSystemDirectoryW` is also re-invoked every call (`netcfg.rs:194-200`). `LOCAL_PREFIXES` alone is 8 sequential `route.exe` calls; `set_address` is 4 sequential `netsh.exe` calls with retry sleeps. Under Defender/AV scanning this adds ~0.5–2+ s to connect and disconnect.
   - **Fix:** Replace with native Win32 APIs (`CreateIpForwardEntry2` / `DeleteIpForwardEntry2`, `CreateUnicastIpAddressEntry` + `SetIpInterfaceEntry`, `SetInterfaceDnsSettings`, `DnsFlushResolverCache`). Cache `system_program` dir in `OnceLock`. **Impact:** ~1–2 s → **<10 ms**.
3. **HTTP/2 `max_frame_size(16_384)` & single shared H2/TCP connection** — `crates/tod-net/src/masque.rs:277-285, 664` & `engine.rs:38`
   - A 64 KB write is split into four 16 KB H2 frames (4× frame/TLS record overhead). All flows share one TCP connection (head-of-line blocking on loss).
   - **Fix:** Raise `max_frame_size` (e.g., 64 KB if edge supports it); longer term consider a small pool of H2 connections or HTTP/3.
4. **No TCP `SO_RCVBUF`/`SO_SNDBUF` tuning on the edge socket** — `crates/tod-net/src/masque.rs:400-410`
   - Sets `set_nodelay(true)` and keepalive, relying on default Windows socket buffers despite advertising a 32 MiB H2 connection window (`masque.rs:281`). Benchmark/tune carefully without disabling Windows Receive Window Auto-Tuning.
5. **Per-write heap allocation & copy in `TunnelConn::poll_write`** — `crates/tod-net/src/masque.rs:1127`
   - `Bytes::copy_from_slice(&buf[..n])` allocates and copies up to 64 KB on every write.
   - **Fix:** Use `BytesMut` reuse/splitting or a `Bytes`-aware write trait for `TunnelConn`.
6. **Single `parking_lot::Mutex<tun::DeviceWriter>` shared between `ipstack` and `RawEmitter`** — `crates/tod-net/src/tun/mod.rs:845-924`
   - `RawEmitter::emit` (ICMP refusals) contends with the hot `ipstack` writer path using a `noop_waker`. Route ICMP refusals through a bounded channel or minimize lock hold time.

### 3.2 Blocking-on-Async-Runtime & Lock-Contention Hazards

- **Mutex held across `route.exe` subprocess spawn:** `crates/tod-net/src/tun/mod.rs:1002-1018` (`DestPins::acquire`) holds `self.routes.lock()` while calling `netcfg::add_host_route` (50–150 ms stall for concurrent bypassed flows).
- **`TunHandle::drop` spawns blocking subprocesses synchronously:** `crates/tod-net/src/tun/mod.rs:313-346` runs route deletions, `remove_ipv6_sinkhole()`, and `flush_dns()` on whatever thread drops it.
- **Process attribution blocking & lock-hold (`crates/tod-net/src/process_bypass.rs:163-193, 212-272, 284-315`):**
  - `pid_for` holds `self.table.lock()` across `GetExtendedTcpTable` + full `HashMap` parse (potentially twice on a miss).
  - `exe_for_pid` (`:259-272`) calls `OpenProcess` + `GetProcessTimes` + `QueryFullProcessImageNameW` **before** checking `self.exe_cache`.
  - `SharedProcessBypass::matches_exe` (`:57, 64-68`) calls `std::env::current_exe()` and normalizes it on every flow check instead of caching in a `OnceLock<String>`.
- **Synchronous `accounts.save()` under `s.inner.lock()` in 1 Hz `/api/state` poll:** `crates/tod-api/src/server.rs:530-537, 599` (and `:2493-2510`). Move outside the mutex / into `spawn_blocking`.
- **`clients.lock().await` + reaping loop on every TCP accept:** `crates/tod-net/src/httpproxy.rs:85-89` and `socks5.rs:71-75`.
- **Double SHA-256 + `std::fs::read` of embedded `wintun.dll` on every `start_tun`:** `crates/tod-net/src/tun/mod.rs:43-50`. Cache embedded digest in `OnceLock` and run verification in `spawn_blocking`.

### 3.3 Memory, Allocation & CPU Waste

- **128 KB heap buffers per active connection:** `stats.rs:173` (64 KB × 2 in `copy_counted`), `stats.rs:270` (`copy_bidirectional_with_sizes`), `httpproxy.rs:389` (64 KB). At 128 concurrent tunnels that is ~16 MB just in copy buffers.
- **DNS relay hot-path waste (`crates/tod-net/src/tun/dns.rs`):**
  - `cache_put` (`:944-946`): `cache.clear()` wipes all 512 entries on overflow instead of evicting expired / LRU.
  - `question_section` (`:1082-1106`): allocates a new `Vec<u8>` ~4–5 times per query — return `&[u8]`.
  - `question_label` (`:402, 1162-1197`): formats label string unconditionally even when debug logging is off.
  - `Bytes::copy_from_slice(query)` (`:829`) and `buf[..n].to_vec()` (`:969`) copy unnecessarily; `out = Vec::new()` (`:854`) isn't pre-sized.
- **Static assets copied & marked `no-store`:** `crates/tod-api/src/static_files.rs:9-26` calls `file.data.into_owned()` on every request; `server.rs:2381-2384` sends `Cache-Control: no-store` for immutable `.woff2` (133 KB), `.css`, `.js`, `.svg`. Return borrowed static bytes and cache immutable assets.
- **Per-PID `vec![0u16; 1024]` heap allocs:** `server.rs:1857` (`list_running_exes_windows`) and `process_bypass.rs:300` (`exe_path_and_created`).
- **1 Hz `/api/state` full snapshot clones:** `server.rs:526-558` clones `locations`, `settings`, `user`, and `accounts_view` every second even when unchanged.
- **`tokio = { version = "1", features = ["full"] }`** in `foxy-rust/Cargo.toml:27` pulls in unused features.

### 3.4 Connect Time & Startup Speed

- Native IP Helper + `dnsapi` APIs instead of `netsh`/`route`/`ipconfig` subprocesses (~1–2 s → <10 ms).
- Parallel bypass host resolution & pinning (`tun/netcfg.rs:803-861`) via `join_all`.
- Faster TUN readiness polling (`tun/mod.rs:774, 792`): 100 ms → 15–25 ms (or `NotifyIpInterfaceChange`).
- Staggered Happy Eyeballs dialing in `masque.rs:385-463` instead of sequential 5 s per IP.
- Keep `server.rs:348-358` invariant (no network calls before first window paint).

---

## 4. Android — Performance, Throughput, Battery, Memory & Speed

### 4.1 Top Throughput & Latency Bottlenecks

1. **Dedicated reader thread + `mpsc::channel<Vec<u8>>(128)` + per-packet heap allocation & 3× copies** — `crates/tod-net/src/tun/android.rs:278-336, 130-154`
   - Every IP packet reads into a 65 535 B scratch buffer, calls `buf[..n].to_vec()`, sends via `blocking_send` across an OS thread boundary, and copies again via `out.put_slice(...)`.
   - At 100 Mbps (~8 500–12 000 pps), this is ~10 000 `malloc`/`free`/s + cross-thread futex wakeups.
   - **Fix:** Replace reader thread + self-pipe (`:259-276`) + `mpsc` channel with `AsyncFd` readable readiness (`Interest::READABLE | Interest::WRITABLE`) calling `libc::read` straight into `out.initialize_unfilled()`.
2. **Per-packet `parking_lot::Mutex<File>` lock + unbatched syscalls on TUN write** — `crates/tod-net/src/tun/android.rs:156-191, 202-216`
   - Linux TUN `write()` is atomic per packet and thread-safe on the fd itself. `AndroidEmitter::emit` calls `guard.write_all(packet)` on the `O_NONBLOCK` fd under lock without handling `WouldBlock`.
3. **64 KiB heap buffer per direction per TCP connection (`copy_counted`)** — `crates/tod-net/src/stats.rs:173`, `tun/android.rs:578-595`, `masque.rs:1127`
   - 128 KiB per active TCP flow (6.4–16 MiB across 50–128 flows). Size to 16–32 KiB on Android or pool with `BytesMut`.
4. **Over-sized HTTP/2 receive windows for mobile RAM** — `masque.rs:280-281`, `tun/dns.rs:777-780`
   - Both MASQUE **and** DoH advertise `initial_window_size(4 MiB)` and `initial_connection_window_size(32 MiB)`.
   - **Fix:** DoH: `64 KiB` / `256 KiB`. MASQUE on Android: `1 MiB` / `8 MiB`.
5. **Per-flow `String` formatting + `Mutex` churn + `chrono::Utc::now().to_rfc3339()`** — `engine.rs:306-319, 475-484`, `masque.rs:224-226, 819, 849-855`, `tun/android.rs:511-514`
   - Cache `HeaderValue` for `Proxy-Authorization` in `H2Handle`; avoid RFC3339 formatting and token clones on every `CONNECT`.
6. **Cache-line contention on `Stats` counters** — `stats.rs:8-13, 40-45, 116-122`
   - `active_conns`, `total_conns`, `bytes_up`, `bytes_down` share one 64-byte cache line (minor/optional batching or padding).
7. **`spawn_blocking` for `connect_edge_tcp` & `dial_direct_bypass`** — `masque.rs:291-322`, `engine.rs:255-295`
   - Convert to non-blocking `socket2` + `protect()` + `tokio::net::TcpStream::from_std` + `tcp.writable().await`.
8. **Heap alloc for refused IPv6 UDP packet** — `tun/android.rs:614-628`
   - `Vec::with_capacity(48)` → use a stack `[u8; 48]`.

### 4.2 Battery Drain, Wakeups, Threads & Tokio Runtime Inefficiencies

1. **Dual continuous HTTP polling loops hitting `127.0.0.1`:**
   - **WebView (`ui/js/app.js:2004`, `server.rs:526-558`):** 1 Hz `GET /api/state` cloning and JSON-serializing the entire `locations` list every second even when idle/disconnected.
   - **Java notification poller (`MainActivity.java:309-404`):** Brand-new `HttpURLConnection` every 5s **even when backgrounded/screen off** (`statusPolling` only stops in `onDestroy()`, not `onPause()`/`onStop()`). Calls `nativeApiToken()` every 5s.
   - **Fix:** Push state transitions from Rust → Java via JNI; split/revision `/api/state` and slow idle polling.
2. **Over-sized Tokio multi-thread runtime** — `apps/android/src/lib.rs:303-306`
   - Default `new_multi_thread()` spawns 8 workers on an 8-core phone (plus blocking pool, reader thread, and `KEEPER` = 10+ native threads). Cap `.worker_threads(2)` (or `2..=4`) and set `.thread_name("todnet-rt")`.
3. **Unnecessary permanent `KEEPER` OS thread** — `apps/android/src/lib.rs:409-414`
   - `loop { std::thread::park(); }` forever serves no purpose (`RUNTIME` static already keeps it alive).
4. **H2 keepalive PING every 30s forever (even in Doze/screen off)** — `masque.rs:543`
   - Prevents cellular radio from staying in RRC IDLE. Consider backing off to 60–90s when idle/screen off (within edge idle timeout).
5. **JNI method lookup caching** — `apps/android/src/lib.rs:41-49, 68-73, 96-97`
   - Cache `jmethodID` for `protectSocket` / `establishTunnel`; use `Acquire`/`Release` on `VM_PTR`.
6. **UI/GPU battery drain** — `ui/js/app.js:334, 343-346, 1858`
   - Redundant `classList.toggle('is-android', ...)` every second; continuous **30 fps blurred canvas** (`flagbg.js`) on mobile WebView. Throttle or disable blur on `.is-android`.

### 4.3 Memory, Allocation & APK / Binary Size Waste

- `tokio = { version = "1", features = ["full"] }` (`foxy-rust/Cargo.toml:27`) — trim unused features.
- Unused `android-activity = { version = "0.6", features = ["native-activity"] }` (`apps/android/Cargo.toml:24`) — remove.
- Check if `axum-macros` (`Cargo.toml:47`) is needed; keep `ui/` assets trimmed (uncompressed `.so` means every MB saved reduces APK download size 1:1).
- `build-apk.ps1:220` properly stores `libtodnet_android.so` uncompressed with 16 KB alignment (`zipalign -P 16`).
- `masque.rs:324-343` properly caches `ClientConfig` in `OnceLock`.
- `server.rs:2382` returns `Cache-Control: no-store` for static assets — add caching/ETag for non-HTML assets.
- `server.rs:457-471` (`log_api_request`): allocates `req.uri().path().to_string()` + `format!(...)` on every poll even when debug logging is off.
- Dead helper `MainActivity.readTokenFile()` (`MainActivity.java:407-421`).

### 4.4 Cold Start & Connect Latency Improvements

- `MainActivity.onCreate()` (`:42-44, 96, 166-203`): `nativeStart()` initializes Tokio, `Store`, `AccountStore`, `load_location_snapshot`, binds loopback, and writes `api-token` to disk (`server.rs:2595`, unused on Android!) before calling `loadUrl`. Skip `write_api_token_file` on Android.
- `acquire_tun_file()` (`tun/android.rs:63-85`): Replace 250 ms sleep polling loop with `tokio::sync::Notify`.
- Cache `ic_vpn_notification` drawable resource ID instead of calling `getResources().getIdentifier(...)` every time (`TodnetVpnService.java:59-60`, `MainActivity.java:369-370`).

---

## 5. Windows — Auth, Security, Privacy, DNS & Leak Protection

### 5.1 Critical / High-Severity Findings

#### H1 — Missing NUL terminator passed to `ShellExecuteW` in `handle_open_url` (UB)
- **Location:** `crates/tod-api/src/server.rs:1452-1462`
- **Root cause:** `std::ffi::OsStr::new(url).encode_wide().collect()` omits `.chain(std::iter::once(0))`.
- **Impact:** Out-of-bounds heap read on every `/api/open-url` invocation.
- **Fix:** Append `.chain(std::iter::once(0))` and validate via `reqwest::Url::parse` (reject whitespace/control chars).

#### H2 — `wintun.dll` TOCTOU privilege escalation (unpacked to user-writable `%APPDATA%`)
- **Location:** `crates/tod-net/src/tun/mod.rs:53-82, 375-381`
- **Root cause:** Writes `wintun.dll` to user-writable `%APPDATA%\Todnet\`, hashes with SHA-256, then passes path to `wintun-bindings` with no directory ACL restriction and no open-handle lock.
- **Impact:** Violates the elevated/user trust boundary; vulnerable to race/junction attacks between check and load.
- **Fix:** Install/verify in an admin-owned directory (`{app}\` or `%ProgramData%\Todnet`) and/or hold a `FILE_SHARE_READ`-only handle during hash check and load.

#### H3 — DNS leak via Windows Smart Multi-Homed Name Resolution (SMHNR) & unblocked port 53
- **Location:** `crates/tod-net/src/tun/netcfg.rs:485-501`, `crates/tod-net/src/tun/mod.rs:441-489`
- **Root cause:** Only `Todnet` gets DNS `198.18.0.2`. Physical adapters retain DHCP IPv4/IPv6 DNS servers, with no NRPT rule or WFP block on UDP/TCP 53 or DoT 853.
- **Impact:** Windows DNS Client sends parallel queries across interfaces and accepts the fastest reply (especially IPv6 DNS).
- **Fix:** Install a temporary NRPT catch-all rule (`.` → `198.18.0.2`), or enforce DNS-only-to-`198.18.0.2` via a dynamic WFP session.

#### H4 — IPv6 leak protection relies on `netsh` sinkhole using friendly name & disables firewall block
- **Location:** `crates/tod-net/src/tun/netcfg.rs:625-632, 652-708`; `crates/tod-net/src/tun/mod.rs:473-489, 718-733`
- **Root cause:** `block_ipv6()` is a no-op calling `unblock_ipv6()`. `add_ipv6_sinkhole()` uses `interface={ADAPTER_NAME}` instead of `if_index`. `tun/mod.rs:473-489` omits `netcfg::remove_ipv6_sinkhole()` on failed kill-switch connect. When `kill_switch` is false (`tun/mod.rs:726-733`), sinkhole failure only warns and proceeds leaking.
- **Fix:** Target `interface={if_index}` with `store=active`, call `remove_ipv6_sinkhole()` on `tun/mod.rs:473`, and backstop IPv6 blocking with WFP.

#### H5 — Route-based kill switch fails open on crash, split-tunnel routes, and IPv6
- **Location:** `crates/tod-net/src/tun/netcfg.rs:30-32, 105-120, 160-186`; `crates/tod-net/src/tun/mod.rs:473-504`
- **Root cause:** `competing_default_routes()` only inspects IPv4 `0.0.0.0/0` (misses `0.0.0.0/1`, `128.0.0.0/1`, IPv6, DHCP renewals). On crash, Wintun adapter disappears along with its routes; `killswitch-restore.json` leaves no persistent block.
- **Fix:** Migrate kill switch to WFP (`FWPM_SESSION_FLAG_DYNAMIC` or explicit persistent permit-only filters with startup recovery).

### 5.2 Medium-Severity Hardening Opportunities

- **M1 — `Todnet.iss` duplicate autostart registry entry & missing Authenticode signing** (`installer/Todnet.iss:44-49`): Remove duplicate `ValueType: none; ValueName: "Todnet"` row; configure `SignTool`.
- **M2 — No DPAPI entropy on secrets; no explicit Windows ACLs on `api-token`/`secrets/`** (`secrets.rs:75-82, 128-136`, `atomic.rs:41-45`, `server.rs:2607-2618`): Add optional DPAPI entropy / Windows Credential Manager and explicit DACLs.
- **M3 — `clean_host` and `clean_bypass_domains` allow control chars / loose syntax** (`settings.rs:126-139, 308-314`, `dns.rs:813`): Restrict to RFC 1123 chars and reject control chars/whitespace.
- **M4 — Plaintext DNS query names persisted to `app.log` by default** (`dns.rs:424-432, 445-451`, `settings.rs:53-54, 90-92`): `first query: {label}` at `INFO` and every failed query `name={label}` at `WARN`. Redact/omit outside `verboseLogs`.
- **M5 — `save_location_snapshot` non-unique `.tmp` & Windows `rename` overwrite bug** (`server.rs:2025-2039`): `std::fs::rename` cannot replace existing files on Windows. Reuse `tod_core::atomic::write`.
- **M6 — Local API minor hardening** (`server.rs:2374-2396`): Add `X-Content-Type-Options: nosniff` and `Referrer-Policy: no-referrer`. (Existing CSP, constant-time token compare, `Host`+`Origin` checks are strong.)

### 5.3 Subtle Windows-Specific Leak & Security Edge Cases

- **Proxy mode leak surface (`sysproxy.rs:311-323`):** Only updates WinINET (`HKCU`); does not cover WinHTTP, system services, UDP/WebRTC, DNS, or non-proxy apps. Hardcodes `ProxyOverride = "<local>"` without mirroring `bypassDomains`.
- **Teredo / 6to4 / ISATAP:** `bypass.rs:165-178` classifies them properly, but Teredo tunnels IPv6 over IPv4 UDP 3544; WFP blocking needed to guarantee no bypass.
- **Per-process bypass (`process_bypass.rs:163-193`):** Fast-lived sockets missing the 300 ms table snapshot fail closed to tunnel. IPv6 TCP/UDP is not attributed.
- **Elevated vs user boundary:** Running the entire GUI + WebView2 + HTTP server elevated expands blast radius; split privileged TUN/WFP work into a minimal Windows service over an ACL'd named pipe.
- *(Positive notes)* Control-plane TLS (`tls.rs`, `masque.rs`, `dns.rs`) uses `rustls` + `webpki_roots` + `ring` with strict hostname verification. FxA/Guardian auth (`fxa.rs`, `guardian.rs`) uses redacted `Debug`, CSPRNG Hawk nonces, and authoritative edge-host matching (`server.rs:1346-1353`).

---

## 6. Android — Auth, Security, Privacy, DNS & Leak Protection

### 6.1 Critical / High-Severity Findings

#### H1. OAuth tokens stored in plaintext on Android (no Keystore encryption)
- **Where:** `crates/tod-core/src/secrets.rs:103-112`
- **Root cause:** `protect()` / `unprotect()` are no-ops under `#[cfg(not(target_os = "windows"))]`, writing raw JSON (`access_token`, `refresh_token`) to `files/todnet/secrets/<hex(email)>.bin`. Filenames also embed the account email.
- **Fix:** Back `secrets` with Android Keystore (`AES/GCM/NoPadding`, `StrongBox` if available) via JNI, and hash account keys (SHA-256) for filenames.

#### H2. Fake / broken kill-switch state on Android `onRevoke()`
- **Where:** `TodnetVpnService.java:186-191`, `apps/android/src/lib.rs:182-198`, `crates/tod-net/src/engine.rs:2376-2420`
- **Root cause:** After OS revokes the VPN, `tunnel_lost()` still stores the dead `TunHandle` in `blocked_tun` and sets `st.blocked = true`. Traffic leaves unencrypted while UI claims kill-switch protection.
- **Fix:** Pass `revoked_by_os` flag; always close handle and set `st.blocked = false`, pointing users to Android's system **"Block connections without VPN"** setting.

#### H3. Always-On VPN is non-functional (missing headless service boot path)
- **Where:** `TodnetVpnService.java:178-183`
- **Root cause:** `onStartCommand()` only handles `ACTION_STOP_FOREGROUND` and returns `START_NOT_STICKY`. Rust runtime/engine only start from `MainActivity.nativeStart()`.
- **Fix:** Decouple Rust runtime/engine boot into a process-level singleton / `Application` subclass callable from `TodnetVpnService.onStartCommand()` (`START_STICKY` when active).

#### H4. Privacy leak: DNS hostnames logged unconditionally to `log`/file
- **Where:** `crates/tod-net/src/tun/dns.rs:424-452`, `crates/tod-core/src/log.rs:189-194`
- **Root cause:** Logs `first query: {label}` at `INFO` and every failed query `name={label}` at `WARN`. `app.log` is opened without explicit `0o600` on Unix/Android.
- **Fix:** Omit/redact `{label}` outside explicit diagnostic opt-in; set mode `0o600` on `app.log` / `app.log.old`.

### 6.2 Medium-Severity Hardening Opportunities

- **M1 — WebView missing explicit file/content access hardening** (`MainActivity.java:96-103`): Call `setAllowFileAccess(false)`, `setAllowContentAccess(false)`, `setAllowFileAccessFromFileURLs(false)`, `setAllowUniversalAccessFromFileURLs(false)`, and `MIXED_CONTENT_NEVER_ALLOW`.
- **M2 — Unused `api-token` file written to disk on Android** (`server.rs:2595, 2607-2618`, `MainActivity.java:407-421`): Skip `write_api_token_file()` on Android and delete dead `readTokenFile()`.
- **M3 — Release APK signing password on CLI fallback & signing scheme hardening** (`tools/build-apk.ps1:252-258`): Avoid `pass:` CLI args (use `env:`/stdin); explicitly pass `--v1-signing-enabled false --v2-signing-enabled true --v3-signing-enabled true`.
- **M4 — `network_security_config.xml` allows cleartext to `localhost` unnecessarily** (`network_security_config.xml:5-8`, `MainActivity.java:129-131`): Keep `127.0.0.1` only.
- **M5 — `log.rs` lacks explicit `0o600` on Unix/Android** (`log.rs:189-194`).
- **M6 — Unconditional bypass-target logging at `INFO`** (`engine.rs:226-230`): Downgrade `target={authority} exe={exe_path}` to `debug_at`.
- **M7 — Backup/extraction exclusions** (`backup_rules.xml`, `data_extraction_rules.xml`): Add `app_webview`/`database`/`cache` exclusions as defense-in-depth (`allowBackup="false"` is already set).
- **M8 — `api_token` entropy & `X-Todnet-Boot` reload bug** (`server.rs:345`, `MainActivity.java:173-179`): `X-Todnet-Boot` is only sent on initial `loadUrl()`, so reloading `/` returns `403`. Prefer 256-bit OS CSPRNG token or serve UI via `WebViewAssetLoader`/`shouldInterceptRequest` to eliminate loopback TCP exposure entirely.

### 6.3 Subtle Android-Specific Leak & Security Edge Cases

- **Loopback port probing by other apps:** `403` JSON body (`{"error":"missing or invalid boot token"}`) allows fingerprinting Todnet's presence; consider empty `403`.
- **Private DNS (DoT, TCP/853):** Captured by TUN `0.0.0.0/0` + `::/0` routes (no ISP leak while connected; fails closed in Strict mode if unreachable).
- **Self-exclusion (`TodnetVpnService.java:129-132`):** Hardcoded `"org.todnet.rust"` with swallowed exceptions — use `getPackageName()` and log loudly.
- **Latent DNS leak in `dial_direct_bypass` (`engine.rs:250-254`):** Uses `lookup_host()` if ever given a hostname (currently IP literals only). Parse `SocketAddr` directly on Android.
- **Good defaults confirmed:** No `allowBypass()`, `setMetered(false)` intentionally omitted.
- **`MainActivity.TodnetBridge` (`MainActivity.java:64-90`):** Guard `startService()` in `ensureVpnPermission()` against `IllegalStateException`/`SecurityException`.

---

## 7. Windows — Platform Integration, Architecture, UX/UI & Build/Release

### 7.1 High-Impact Windows Desktop UX, Platform Integration & Lifecycle Issues

1. **Undefined behavior in `win32::message_box` (missing UTF-16 null terminators)** — `apps/windows/src/win32.rs:366-379`: Append `0u16` to `text` and `title` (or use `HSTRING`).
2. **`supports_rounded_corners()` always returns `true` on Windows 10** — `apps/windows/src/win32.rs:646-652`: Trailing `\0` in `REG_SZ` `CurrentBuildNumber` breaks `.parse::<u32>()`. Use `text.trim_end_matches('\0').trim().parse::<u32>().is_ok_and(|build| build >= 22000)`. Also read `?rounded=` in `ui/js/app.js` for a Win10 1px hairline border fallback.
3. **Ghost tray icon & skipped cleanup on exit** — `win32.rs:969-972`, `main.rs:202-203`: `ControlFlow::Exit` exits via `std::process::exit`, skipping `TrayIcon::drop` (`NIM_DELETE`). Store `tray: Option<Tray>` and set `tray = None;` before exiting.
4. **Frameless window edge-resize hijacks vertical scrollbar** — `ui/js/app.js:1935-1950`: Capture-phase `mousedown` treats `e.clientX >= innerWidth - 6` as right-edge resize. Move drag/resize to native `WM_NCHITTEST` (also improves Win11 Snap Layouts).
5. **Tray tooltip overwritten on every language apply/boot** — `ui/js/app.js:258-264`, `win32.rs:1039-1044`: Remove `endpoints.trayNotice(...)` from `applyLang`; respect `TRAY_KEY` flag on `CloseRequested`.
6. **WebView2 availability check is too shallow** — `win32.rs:338-364`, `Todnet.iss:54-64`: Check `pv` string value is non-empty and `!= "0.0.0.0"`, not just key existence.
7. **Stale WebView2 pre-paint backdrop colors** — `win32.rs:843-851`: Update `(0x0E, 0x0C, 0x0B)` / `(0xFB, 0xF7, 0xF4)` → `#0e0e11` / `#f6f6f8` to match `ui/app.css:10, 55, 90`.
8. **Idle 150 ms polling loop for tray events & quit** — `win32.rs:966-968`: Replace `ControlFlow::WaitUntil(150ms)` with `MenuEvent::set_event_handler` / `TrayIconEvent::set_event_handler` posting via `EventLoopProxy` + `ControlFlow::Wait`.
9. **Other Windows polish gaps:**
   - Command button displays macOS `⌘K` (`ui/index.html:39`) — change to `Ctrl+K`.
   - No `SetCurrentProcessExplicitAppUserModelID` call.
   - Fixed 32px tray icon (`tray.rs:63, 151`) instead of `GetSystemMetricsForDpi(SM_CXSMICON, dpi)` / `WM_DPICHANGED`.
   - No window geometry persistence (`win32.rs:783` hardcodes `1000x720`).
   - Autostart writes unelevated `HKCU\...\Run\Todnet = "<exe>" --minimized` (`win32.rs:450`), causing `tun-needs-admin` on boot when `tun_mode` is enabled.
   - `focus_existing_instance()` (`win32.rs:205-280`) never calls `AllowSetForegroundWindow` before `/api/show`.
   - Custom title bar uses raw Unicode `–`, `□`, `×`, `❐` at `40px` (`ui/index.html:42-44`, `ui/app.css:387`) instead of `46px` SVG/Segoe glyphs; verify RTL caption strip mirroring.
   - `backdrop-filter: blur(22px)` (`ui/app.css:1043-1055`) active even when disconnected — gate behind `body.flag-active`.
   - Missing `::-webkit-scrollbar` fallback (`ui/app.css:125-136`) for pre-Chromium-121 WebView2.

### 7.2 Architecture, Code Organization, Error Handling & Testability

- Split the 1,109-line `win32.rs` monolith into `single_instance.rs`, `autostart.rs`, `window.rs`, `platform.rs` and add unit tests for pure helpers (`parse_build_number`, `restore_rect_under_cursor`, `tray_label_and_tip`, `decode_rgba`).
- Replace poisonable `std::sync::Mutex::lock().unwrap()` (`tray.rs:156, 162, 165, 182`, `settings.rs:181, 226, 233, 237, 289`) with `parking_lot::Mutex`.
- Remove dead code: `_window_handle` (`win32.rs:815`), `#[allow(dead_code)] system_uses_dark_theme()` (`win32.rs:1065`), `fn _unused` (`tray.rs:186-187`), unreachable `main.rs:202-203`.
- Add `message_box` feedback on single-instance IPC timeout (`main.rs:78-87`) instead of silently exiting.

### 7.3 Build, CI, Installer & Release-Pipeline Gaps

- `build-release.ps1:58-61`: Hardcodes Windows SDK `10.0.22621.0` for `signtool.exe` — glob latest installed SDK instead.
- `Todnet.iss`: Remove duplicate `[Registry]` row (`:48-49`); add `runasoriginaluser` or note elevation mismatch on line 80; add `AppMutex=Local\Todnet.SingleInstance.9f2c` (and/or graceful `/api/quit` in `PrepareToInstall`); remove unused `..\ui\icon.ico` install (`:39`).
- `smoke-test.ps1:21-24, 62`: Clobbers live `%APPDATA%\Todnet\port` and `api-token`.
- `.github/workflows/ci.yml`: Add `--locked` to `cargo test --workspace` (`:27`); add `signtool verify /pa` and silent install/uninstall smoke test in release job (`:121-160`); create GitHub Release on tag push; add `-RequireInstaller` flag to `build-release.ps1:108-121`; fail release builds in `build.rs:26-31` if `rc.exe` is missing.

---

## 8. Android — Platform Integration, Architecture, UX/UI & Build/Release

### 8.1 High-Impact Android UX, Platform Integration & Lifecycle Issues

1. **Competing notification ownership & background `startService` risk** — `MainActivity.java:58, 301-405` vs `TodnetVpnService.java:30, 74-94, 137`
   - Both manage `NOTIFICATION_ID = 1` / `CHANNEL_ID = "vpn_status"`. When `MainActivity` is destroyed with active tunnel, updates stop.
   - `MainActivity.java:77, 279` call `startService` without `try/catch`; `:390` calls `startService(stopFg)` from background thread.
   - Notification strings hardcoded in English; uses `getResources().getIdentifier(...)` instead of `R.drawable.ic_vpn_notification`.
   - **Fix:** Sole ownership in `TodnetVpnService`, guard all `startService` calls, localize in `strings.xml` + `values-fa/strings.xml`.
2. **`POST_NOTIFICATIONS` permission flow (Android 13+)** — `MainActivity.java:350-359`
   - Requested lazily *after* `connected`, with no `onRequestPermissionsResult`, rationale, or denial recovery.
3. **Edge-to-edge, IME insets & deprecated system bar coloring (targetSdk 35)** — `MainActivity.java:208-272`, `tools/build-apk.ps1:145, 161`, `ui/app.css:326, 1130, 1157, 1166`
   - Padding `DecorView` with `systemBars() | displayCutout() | ime()` breaks true edge-to-edge and `env(safe-area-inset-*)`; `adjustResize` pushes fixed `.tabs` nav bar above the soft keyboard.
   - Remove reliance on deprecated `setStatusBarColor`/`setNavigationBarColor` on API 35+; hide `.tabs` when an input is focused.
4. **Light/dark boot flash & missing Android 12+ splash / monochrome icon** — `MainActivity.java:97, 155`, `ic_launcher.xml`, `build-apk.ps1:150-158`
   - Always boots dark `#0e0e11` until JS loads. Check `UI_MODE_NIGHT_MASK` in `onCreate()`, add `values/styles.xml` + `values-night/styles.xml`, add `<monochrome>` layer, and set `android:roundIcon="@mipmap/ic_launcher_round"`.
5. **WebView shell polish** — `MainActivity.java:96-152`
   - Add `OVER_SCROLL_NEVER`, `setSupportZoom(false)`, `setBuiltInZoomControls(false)`, `setDisplayZoomControls(false)`, minimal `WebChromeClient`, and Retry button + localized HTML on startup/load errors.
6. **VPN permission denial UX & Always-On / Quick Settings gaps** — `MainActivity.java:71-79, 275-296`, `TodnetVpnService.java:113-120`, `ui/js/app.js:408-415, 432-437`
   - On denial, offer localized `openTunDialog()` fallback instead of English Toast.
   - Add `android:launchMode="singleTop"` + `FLAG_ACTIVITY_SINGLE_TOP | FLAG_ACTIVITY_CLEAR_TOP` on `setConfigureIntent`.
   - Plan headless runtime boot for Always-On VPN + Quick Settings `TileService`.
7. **Predictive back & navigation UX** — `MainActivity.java:157-161, 423-448`, `ui/js/app.js:417-423`
   - Guard `moveTaskToBack(true)` with `!isFinishing()`. Have `__todnetHandleBack` close inline pickers (`procPicker`) and return to `vpn` tab before exiting.
8. **Mobile UI, CSS, Touch Targets, Haptics & i18n/RTL:**
   - Extend `body.is-android` touch targets (`.switch`, `.seg button`, `.star-btn`, `.btn.is-sm`) beyond `@media (max-width: 600px)` for tablets/landscape (`ui/app.css:1116-1223`).
   - Enlarge `.chip button` (`28×28px`, `:1182`) and `.logs-toolbar .seg button` (`36px`, `:1191`) to ≥44–48dp.
   - Mirror RTL `›` chevron (`ui/js/app.js:913, 1010, 1061`).
   - Fix misleading Android IPv6 warning banner (`ui/js/i18n.js:156` contradicts ULA sinkhole).
   - Re-enable `user-select` on error messages (`ui/app.css:149`).
   - Detect `!!window.TodnetAndroid` alongside UA (`ui/js/app.js:22`).
   - Fire `haptic()` on Connect/Disconnect CTA, segmented controls, and location picks.

### 8.2 Architecture, Code Organization, Error Handling & Testability

- Remove dead code: `readTokenFile()` (`MainActivity.java:407-421`), write-only `isConnected` (`MainActivity.java:53, 346`), unused `nativeProvideTunFd` (`apps/android/src/lib.rs:143-150`, `TodnetVpnService.java:37`), `KEEPER` thread (`lib.rs:409-414`).
- Remove unused `android-activity` and `log` deps in `apps/android/Cargo.toml:24, 26`.
- Rename `ACTIVITY_REF` → `APP_CONTEXT_REF` (`lib.rs:34, 269-285`).
- `interrupt()` polling thread in `MainActivity.onDestroy()` (`MainActivity.java:309-404`).
- Clear `tunnel = null;` after `tunnel.detachFd()` (`TodnetVpnService.java:138`).
- Use `getPackageName()` instead of hardcoded `"org.todnet.rust"` (`TodnetVpnService.java:130`).
- Break up 170-line `nativeStart()` (`lib.rs:248-416`).
- Add unit/Robolectric/Rust tests for Android helpers.

### 8.3 Build, CI, Manifest & Release-Pipeline Gaps

- Check in `apps/android/AndroidManifest.xml` (currently inline in `tools/build-apk.ps1:139-181`) with `android:supportsRtl="true"`, `android:roundIcon="@mipmap/ic_launcher_round"`, and `android:launchMode="singleTop"`.
- Reorder `tools/build-apk.ps1:200-215` so `aapt2 link --java gen` generates `R.java` **before** `javac`.
- Add `cargo clippy --target aarch64-linux-android` and release build to `.github/workflows/ci.yml:43-87`.
- Replace gawk-specific `strtonum($NF)` (`ci.yml:77`).
- Add signed Android APK release job + `SHA256SUMS.txt` entry to tag release workflow (`ci.yml:121-160`).
- Add `-Xlint:all` to `javac` in `build-apk.ps1`; consider cross-platform build / multi-ABI / AAB support.
- Add `values-fa/strings.xml`, `values/styles.xml`, `values-night/styles.xml`, `<monochrome>` adaptive icon layer, and `ic_launcher_round.xml`.
