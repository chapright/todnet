# Todnet — Architecture Map (Review 00)

**Scope:** full-codebase review map for Todnet (Windows + Android), codebase root
`foxy-rust/` inside git root `C:\Users\Expertbook\Desktop\projects\foxy`. Review-only;
no source was changed to produce this file.

**HEAD commit:** `895f6d08208e088cfed8f3fbf6f13024d96db020` (`fix(security): wintun SHA-256
check, blocked edge pin, cert-store signing (v1.3.14)`), branch `master`.
Workspace version in the working tree is **1.3.17** (`foxy-rust/Cargo.toml:20`).

**Dirty-tree note (load-bearing):** the working tree is dirty — 43 modified tracked files
plus 8 untracked product files. **All findings in this map apply to the working tree, not
to HEAD.** Untracked-but-product files include `apps/android/AndroidManifest.xml`,
`apps/android/java/org/todnet/rust/TodnetTileService.java`, `res/values/styles.xml`,
`res/values-night/styles.xml`, `res/values-fa/strings.xml`,
`res/drawable/ic_launcher_monochrome.xml` (plus two prior-review docs,
`EXPERT_REVIEW.md`, `EXPERT_REVIEW_CHECKLIST.md`). Modified files span every crate, both
shells, `ui/`, installer, tools and `.github/workflows/ci.yml` (full list: `git status`).
Nothing was stashed, committed, reverted or modified for this map.

**Method:** read `README.md`, `DESIGN.md`, `ROADMAP.md` heads, CI, manifests and build
scripts in full where relevant; read/grepped every Rust/JS/Java source file (line counts
and symbols via grep; full reads of `engine.rs`, `masque.rs`, `latency.rs`, `server.rs`
key sections, both shells, TUN modules). No tests were run and no network/system state was
touched; `cargo check` was **not** run (dirty tree + read-only mandate) — later experts
should not cite this map as build-verified. Secrets/account data encountered during
listing (e.g. keystore/password filenames under the gitignored `dist/`) are noted by
existence only, never by content.

**Leads (located, not concluded):**
- Latency `474ms` (Android) / `1485ms` (Windows): two different numbers exist — per-location
  `latencyMs` (TCP-connect-only probe, `crates/tod-net/src/latency.rs:113-186`, shown at
  `ui/js/app.js:853,887,1284`) and connected-exit `exitLatencyMs` (full HTTPS probe elapsed,
  `crates/tod-net/src/engine.rs:3137-3178`, shown at `ui/js/app.js:1053`). Which one the
  user saw is unconfirmed; see §7.
- `proxy CONNECT failed: 502: Destination IP Prohibited on port 5228`: produced at
  `crates/tod-net/src/masque.rs:26-27,1089-1153`; **no code path treats port 5228 specially**
  (only hit is a test fixture, `process_bypass.rs:368-396`). It is an edge egress-policy
  refusal (`ConnectRejected`), which never falls back direct (`engine.rs:589-595`).
- IPv6 sinkholed: Windows `crates/tod-net/src/tun/netcfg.rs:1074-1270` +
  `tun/mod.rs:832-847,1367-1375,1405-1415`; Android `TodnetVpnService.java:140-144` +
  `tun/android.rs:267-269,474-481,597-620`. The Windows dev network has **no global IPv6**,
  so `ipv6Unprotected` is suppressed exactly when it matters most (`tun/mod.rs:170-185`) —
  this cannot prove leak-freedom or fallback time. See §7.

Area codes used below: **REL** reliability · **SPD** speed/latency · **RES**
resource-performance (CPU/RAM/battery) · **SEC** security/privacy · **PLT**
platform-integration · **UX** UX/UI/a11y · **CQ** code-quality/testing/release.
Platform codes: **W** Windows · **A** Android · **B** both/shared core.

---

## 1. Architecture overview

```
                        ┌── Windows shell (apps/windows, bin Todnet.exe) ──┐
                        │  tao window + wry/WebView2, tray (tray-icon/muda)│
                        │  win32.rs: single-instance, DPI, elevate, hooks  │
                        └──────────────┬───────────────────────────────────┘
   ui/ (embedded SPA) ──HTTP /api/*──► │  tod-api (Axum, 127.0.0.1:eph.)    │
   poll 1s (app.js:2059)               │  token+Host+Origin gate (server.rs:500)
                        ┌──────────────┴───────────────────────────────────┐
                        │  Java host: MainActivity (WebView+bridge)        │
                        │  TodnetVpnService (VpnService, Keystore, notify) │
                        │  TodnetTileService (QS tile) ──JNI──► apps/android│
                        └──────────────┬───────────────────────────────────┘
                                       ▼
   tod-core ──leaves── tod-auth ── tod-net ── tod-api ── apps/{windows,android}
   (settings,        (FxA/Fastly/   (Engine, MASQUE    (control plane)
    accounts,         Guardian/      h2, SOCKS5/HTTP
    secrets, log)     serverlist)    proxies, TUN, sysproxy)

   Mozilla edge:443|serverlist-port ──TLS ALPN h2── MASQUE CONNECT (Bearer pass)
   Control: api.accounts.firefox.com / vpn.mozilla.org / Remote Settings (no_proxy, webpki)
```

Crate DAG is `tod-core ← tod-auth ← tod-net ← tod-api ← apps/*` (`DESIGN.md:134-144`
verified against the four `Cargo.toml` dependency lists). Workspace:
`foxy-rust/Cargo.toml:1-17` (6 members; `default-members` excludes Android),
release profile `lto, codegen-units=1, panic="abort"` (`Cargo.toml:59-64`).

**Communication planes:**
1. **UI ↔ core:** HTTP/JSON on `127.0.0.1:<ephemeral>` (`tod-api::server::serve`,
   `server.rs:2643-2665`). Every `/api/*` requires header `x-todnet-token` (two UUIDs,
   `server.rs:349-355`), exact `Host`, and exact `Origin` when present
   (`require_local_token`, `server.rs:500-532`). HTML gets the token injected as a
   `<meta>` tag (`inject_api_token`, `server.rs:~2425`); on Android the HTML additionally
   requires the `X-Todnet-Boot` header sent by the Java host (`serve_static`,
   `server.rs:~2361-2420`). Routes are registered at `server.rs:395-434` — the full list
   is in §2.1.
2. **Shell ↔ core (Windows):** in-process `HostHooks` closures (`server.rs:42-61`)
   forwarded over a tao user-event channel to the HWND thread (`win32.rs:1085-1154`);
   single-instance/quit via port+token files (`apps/windows/src/main.rs:353-365`,
   `win32.rs:231-313`).
3. **Shell ↔ core (Android):** JNI both ways — Java→Rust `nativeStart/nativeStop/
   nativeApiToken/nativeShouldKeepAlive/nativeEnsureStarted/nativeToggleConnection/
   nativeConnectionState` (`apps/android/src/lib.rs:326-450,455-681`); Rust→Java
   `protectSocket`, `establishTunnel`, `secretEncrypt/Decrypt`
   (`lib.rs:90-205`, `TodnetVpnService.java:114-227`). Data dir via
   `getFilesDir()/todnet` (`lib.rs:683-706`); ndk-context global ref for `/api/open-url`
   (`lib.rs:478-501`, `server.rs` `jni_open_url`).
4. **Data plane:** MASQUE `CONNECT http://<authority>` over one TLS→h2 connection to the
   edge (`masque.rs:461-850` dial, `949-1174` open). Local SIPs of traffic: SOCKS5
   `127.0.0.1:1080`, HTTP proxy `127.0.0.1:8080` (defaults `settings.rs` `Settings::default`),
   Windows system proxy → the HTTP listener (`sysproxy.rs`), Windows Wintun TUN +
   `ipstack` userspace TCP + DoH relay (`tun/mod.rs`, `tun/dns.rs:27-31` upstreams
   `mozilla.cloudflare-dns.com`, `dns.google`), Android `VpnService` TUN fd pumped by
   the same `ipstack` (`tun/android.rs:278-373`).
5. **Control plane to Mozilla:** one shared `reqwest` client, `.no_proxy()`, 30s timeout,
   cookie jar, in-process webpki roots (`tod-auth/src/lib.rs:26-42`, `tls.rs:16-30`).
   FxA login/Hawk (`fxa.rs`), Fastly challenge solver incl. image-captcha pause
   (`fastly.rs`), Guardian pass/entitlement/activate (`guardian.rs`), Remote Settings
   list (`serverlist.rs:45-156`).

**State lives in four places:** (a) `Engine.status: Mutex<Status>` + generation counter
(`engine.rs:633-693,852-882`); (b) `AppState.inner: Mutex<ServerInner>` — accounts, live
auth, pending session/captcha, `login_generation` (`server.rs:150-222`); (c) on-disk
`settings.json`/`accounts.json`/`secrets/*.bin`/`locations.json` via `tod_core::Store`/
`AccountStore`/`secrets`; (d) frontend `localStorage` favorites/recents/theme/lang
(`ui/js/app.js` top). `ConnState` wire states are `disconnected|connecting|connected|
disconnecting|error` (`tod-core/src/types.rs:7-31`); note **`disconnecting` is declared
but never assigned** anywhere in `engine.rs`/`server.rs` (grep: no hits) — a stale-state
lead for reliability experts.

---

## 2. Connect / reconnect / disconnect flows

### 2.1 API surface (verified, `crates/tod-api/src/server.rs:395-434`)
`GET /api/state|/api/status|/api/settings|/api/locations|/api/processes|/api/logs|
/api/diagnostics|/api/metrics`; `POST /api/login|/api/login/captcha|/api/verify|
/api/verify/continue|/api/logout|/api/accounts/switch|remove|check|/api/connect|
/api/cancel|/api/disconnect|/api/open-url|/api/settings|/api/show|ready|quit|elevate|
window|tray-notice`; fallback `GET /*` serves embedded `ui/` (`static_files.rs:6-38`).

### 2.2 Shared connect (both platforms)
1. UI `POST /api/connect` (`ui/js/api.js` `endpoints.connect`, 120s timeout) →
   `handle_connect` (`server.rs:1214-1228`) → `connect_impl` (`server.rs:1255-1360`):
   snapshot identity `(email, login_generation)` (`:1261-1264`) → `ensure_valid_auth`
   (single-flight under `refresh_lock`, 2-min validity margin, `server.rs:2498-2570`) →
   empty-cache locations trigger `refresh_locations` (`:1269-1276`) → identity re-check
   (`:1277-1287`) → `resolve_location` (`:1362-1440`: caller-supplied host must exactly
   match the cached Mozilla snapshot, `:1378-1390`; country/city fallback to
   `fastest_location`) → build `ConnectConfig` incl. alternates (same-country first,
   then by latency, truncated to 32, `:1312-1326`) → `Engine::connect`.
2. `Engine::connect` (`engine.rs:1020-1126`): kill-switch forces `direct_fallback=false`
   (`:1025-1031`); generation+status lock rejects if already Connecting/Connected,
   bumps generation, publishes `Connecting` preserving prior `blocked` (`:1033-1053`);
   clears `last_config/last_pass`, stops renewal, resets rapid-death counter (`:1064-1071`).
3. `connect_inner` (`engine.rs:1232-1698`), cancellation checked between every phase
   (`cancelled()`, `:1222-1230`, plus `select!` on the watch channel at `:1324-1327,1345-1347`):
   reject empty token (`:1238`) and `transport=="h3"` (`:1241-1246`) → resolve location
   (fetch server list, 20s timeout, only if none supplied `:1252-1270`) → cache resolved
   edge in config so rebuilds work (`:1272-1276`) → `normalize_proxy_url` async DNS,
   global-then-IPv4 ordering (`masque.rs:107-165`) → (Windows+blocked) pin control-plane
   hosts to physical gateway from cache/fresh DNS (`engine.rs:1306-1319,2800-2875`) →
   `fetch_pass_with_retry` (Guardian; activate→retry once on `TokenInvalid`, 2 transient
   retries with 500ms/1s backoff, `engine.rs:2907-2943`) → `dial_h2` 30s outer/20s inner
   (`:1341-1360`; Happy-Eyeballs race of top-3 IPs at 250ms stagger, per-addr 5s cap,
   sequential remainder — `masque.rs:461-608`; ALPN must be `h2` `:609-614`; H2 windows
   4MiB stream/32MiB conn desktop, 1MiB/8MiB Android `masque.rs:295-310`; TCP keepalive
   30s/10s + 1MiB socket buffers `masque.rs:418-431`; 30s PING keepalive, 25s periodic /
   8s probe timeout, 5s debounce, force-bypass on wake `masque.rs:680-820`) → bind
   SOCKS5+HTTP (skipped on **Android TUN** `:1376-1394`; one alternate port then
   ephemeral, `bind_socks/bind_http :3029-3075`) → optional TUN start (session published
   to dialer first `:1439-1459`) → start listeners, verify session still alive
   (`:1492-1517`) → publish `Connected` under generation lock, closing replaced previous
   generation slots (`:1532-1602`) → clear stale system proxy when switching to TUN,
   `release_kill_switch` (`:1608-1612`) → `ipv6_unprotected` (Windows TUN only,
   `:1617-1627`) → cache `last_config/last_pass`, reset rapid deaths, spawn watcher +
   renewal (`:1643-1647`) → Windows proxy-mode system proxy apply (`:1653-1690`) →
   background exit verification (`spawn_exit_verification :1703-1773`: 500ms delay;
   Windows TUN probes direct through the adapter, everything else through the local
   HTTP proxy, Android TUN skips cleanly; result → `exitIp/exitCountry/exitLatencyMs`
   or separate `exitError`, never flips state).
4. Tray/QS-tile/auto-connect all funnel into the same `connect_impl`:
   `connect_default` (`server.rs:1241-1253`), `maybe_auto_connect` (`server.rs:2609-2642`,
   spawns detached; Windows TUN only when elevated, Android gated on `VpnService.prepare`
   in `lib.rs:534-605`).

**Routing per flow** (`Dialer`, `engine.rs:332-505`): blocked → refuse; bypass-domain →
`direct_dial` (refuses any private resolved IP, ≤8 addrs × 5s, IPv4-first,
`engine.rs:507-587`); process-bypass (proxy mode, exe attributed from the accepted
socket, `engine.rs:367-385`; TUN mode via `exe_for_tuple` + per-destination route pins
on Windows `tun/mod.rs:1131-1259`, protected sockets on Android
`engine.rs:222-306`) → direct; else MASQUE `open_tunnel` (owned semaphore permit,
128 cap, `masque.rs:949-998`); fallback to direct **only** on transport errors, never on
`ConnectRejected` and never while blocked (`engine.rs:400-441,589-595`). TUN flows use
`dial_tunnel_flow` which ignores bypass/fallback entirely (`engine.rs:458-499`).

### 2.3 Reconnect paths (shared core, both platforms)
- **Edge-closed idle session:** `watch_session` (`engine.rs:1779-1796`) →
  `handle_session_death` (`:1798-1898`): generation+`Arc::ptr_eq` guard; if
  `pass_rejected` drop cached pass (`:1824-1832`); rapid-death accounting (dies <15s
  counts, >3 gives up `:1837-1858`, constants `:712-716`); set `Connecting`, close
  session, remove from dialer (`:1874-1891`) → `rebuild_session` (`:1992-2204`):
  60s budget (`REBUILD_BUDGET :700`), first delay 1.2s doubling to 8s (`:705-708`),
  **pauses while `network_available==false` and extends the budget** (`:2044-2054`,
  set by Android `onLost`/found `lib.rs:262-287`, `engine.rs:2530-2535`); reuses cached
  pass while >20s validity (`:2035-2038`), refreshes when <60s remain
  (`dial_edge :2219-2247`, 15s timeout, failure tolerated while old pass valid);
  edge-IP reuse from cache on Windows vs forced re-resolve on Android
  (`:2255-2307`); after 2 failures on one host cycles alternates (`:2173-2189`);
  publishes replacement under generation lock, re-anchors quota, restarts watcher/
  renewal/exit probe (`:2063-2164`). Listeners, TUN adapter and system proxy are
  **never restarted** during rebuild.
- **401/407 pass rejection:** `open_tunnel_inner` maps 401/407 → `pass_rejected=true`
  + fires `dead_tx` (`masque.rs:1089-1107`) → death handler drops pass → rebuild fetches
  a fresh Guardian pass. Note the *current* flow that hit 401 still returns
  `ConnectRejected` to its caller.
- **Pass renewal (pre-expiry):** `spawn_pass_renewal` (`engine.rs:2324-2462`) loops for
  the session's life: renews 120s before `exp` (floor now+30s, `next_renewal_at
  :2880-2887`), sleeps in ≤300s slices, 15s fetch timeout, retry every 30s, pushes the
  new token into the live session via `session.update_token` (`:2399-2421`; token swap
  is mutex + header cache, `masque.rs:231-247,913-917`). Late wake past expiry is
  handled by fetching fresh (`:2355-2368`).
- **Egress-timeout edge rotation:** 4× Fastly `connection_timeout` bodies within 600s
  per authority (`engine.rs:63-76,136-162`) → hook → `request_edge_rotation`
  (`:762-839`): 600s rate-limit, resolves+pins alternate **before** closing the live
  session, aborts if no global IPv4 resolved, then closes session → rebuild uses
  `next_rebuild_*` (`:2002-2026`).
- **OS network change / wake:** Windows `NotifyIpInterfaceChange` thread
  (`engine.rs:2641-2697`) → `on_network_changed` (`:736-755`, 1s debounce) re-pins TUN
  routes + forced H2 probe; Windows `WM_POWERBROADCAST` resume → `request_probe`
  (`win32.rs:46-54`); Android `NetworkCallback` → `set_network_available` + forced probe
  (`TodnetVpnService.java:315-359`, `lib.rs:262-287`). Forced probes bypass the 5s
  debounce and retry once after 2s (`masque.rs:700-804`).
- **Terminal failure:** `teardown_after_edge_failure` (`engine.rs:1904-1986`) bumps
  generation, sets `Error`; with kill switch: TUN kept draining
  (`blocked_tun`, `stop_forwarding` `tun/mod.rs:285-324` incl. competing-route
  suppression persisted to `killswitch-restore.json`, `netcfg.rs:334-362`) or system
  proxy left pointing at dead listeners; without: full teardown + proxy restore.

### 2.4 Disconnect (shared core)
`Engine::disconnect` (`engine.rs:2471-2523`): `release_kill_switch` first (the only
path that lifts a block besides a successful reconnect, `:980-988`), bump generation,
cancel watch → close session (aborts H2 driver + keepalive, `masque.rs:252-259,856-859`)
→ close TUN → `teardown_listeners` → restore system proxy, clear config/pass/renewal/
stats/quota → guarded `Disconnected`. `cancel` (`:1128-1216`) is the Connecting-state
variant and additionally tears down rebuild resources while preserving kill-switch
state. API: `POST /api/disconnect|/api/cancel` (`server.rs:1441-1450`); account
switch/remove/logout all call `disconnect` first (`server.rs:1087-1166`).

### 2.5 Windows-specific
Startup (`apps/windows/src/main.rs:29-227`): DPI/AppUserModel → arg scan
(`--headless/--minimized/--verbose/--wait-instance/--connect-tun/--quit/--version`) →
single-instance mutex `Local\Todnet.SingleInstance.9f2c` (8s wait for elevated restart,
`win32.rs:192-227`; second copy POSTs `/api/show` then validates `/api/state` before
claiming a live instance, `win32.rs:231-313`) → settings/logging → crash recovery
(`recover_block_rules` + `SystemProxy::recover`, `main.rs:135-146`) → autostart refresh
→ `serve()` + port file (`:175-188`) → tao event loop on `block_in_place` thread
(`:202-213`), window hidden until `/api/ready`/page-load/3s fallback (`win32.rs:1000-1020,
1156-1166,1246-1255`). Window commands are proxied to the HWND thread with 3s reply
timeout and pre-reply for modal drag/resize (`win32.rs:748-815,1085-1103,1229-1245`);
quit = 8s disconnect timeout, conditional port-file cleanup (`win32.rs:123-152`);
WM_ENDSESSION does synchronous proxy/block recovery (`win32.rs:38-45`); close hides to
tray (`:1256-1274`).
Proxy mode: `SystemProxy::apply_with_bypass` snapshots 4 registry values, persists
`proxy-restore.json` **before** writing registry, sets `127.0.0.1:<http>` +
`<local>`+bypass `ProxyOverride`, deletes PAC, broadcasts (`sysproxy.rs:21-250,375-541`);
non-Windows is a silent no-op stub (`sysproxy.rs:107-112` area) — engine also gates on
`cfg!(target_os="windows")` (`engine.rs:1653`).
TUN mode (`tun/mod.rs:462-694`): admin required (`:472-481`) → verify+unpack signed
`wintun.dll` to `%ProgramData%\Todnet` (fallback profile dir), SHA-256 vs embedded
(`:43-102`) → adapter `Todnet` 198.18.0.1/15 MTU1500 4MiB ring → `configure_network`
(`:697-862`): pin edge /32s + bypass IPs to physical gateway **before** default route,
`set_address` (native IpHelper, netsh fallback), metric-1 default route, flush DNS,
pin 7 local prefixes off-tunnel, IPv6 sinkhole (ULA `fd00:198:18::1/64` + `::/0`,
`netcfg.rs:33,1074-1170`), NRPT rule → verify resolver adopted (2s poll; kill-switch
**refuses connect** if resolver wrong or sinkhole missing, `:578-615`) → `ipstack`
(256KiB read/unacked) + `forward_loop` (`:1264-1390+`: TCP→`dial_tunnel_flow` splice,
UDP/53→DoH `serve_udp`, TCP/53→`serve_tcp`, other UDP→synthetic ICMP port-unreachable,
unknown-network→ICMPv6 unreachable). Kill switch drain keeps a `DeviceWriter` alive
solely for its Drop side-effect (`:138-148`). `DestPins` refcounted /32 pins for
process-bypass flows (`:1131-1259`). Headless mode mirrors recovery + quit hook
(`main.rs:245-308`).

### 2.6 Android-specific
Boot: `MainActivity.onCreate` (`MainActivity.java:110-239`) spawns a thread →
`nativeStart` (`lib.rs:455-626`, idempotent under `LIFECYCLE` lock): caches VM +
ApplicationContext global ref, installs panic hook **before** anything fallible,
`appdir::set_dir(getFilesDir()/todnet)`, **2-worker** Tokio runtime (`:517-519`),
`VpnService.prepare` check, `block_on` settings/engine/`serve`/auto-connect (TUN
auto-connect only if permission already granted, `:594-605`) → returns port; Activity
loads `http://127.0.0.1:<port>/?native=1` with `X-Todnet-Boot`, starts
`TodnetVpnService` only if permission granted. `TodnetVpnService.onCreate`
(`TodnetVpnService.java:301-360`) registers JNI hooks **without establishing**,
starts 5s status poller (promotes/demotes FGS by `/api/status`, never demotes while
connecting/blocked, `:234-299,385-395`), registers default-network callback.
TUN connect: Rust `acquire_tun_file` (parked fd or `establishTunnel` JNI, 6s wait,
`tun/android.rs:72-97`) → `Builder` 198.18.0.1/32 + `fd00:198:18::1/64` + routes
`0.0.0.0/0`+`::/0` + DNS `198.18.0.2`, MTU1500, `addDisallowedApplication(self)`
(`TodnetVpnService.java:114-165`) → fd detached to Rust; non-blocking AsyncFd device
(`tun/android.rs:118-211`), same `ipstack`+DoH, per-app bypass via `protect()` at dial
time (edge socket too: `masque.rs:312-372`, re-protected after TUN up
`engine.rs:1455-1458`, fd-recycle guard `masque.rs:861-906`). Proxy mode binds the same
loopback SOCKS5/HTTP **when `tun_mode` is false** (skipped in TUN mode,
`engine.rs:1376-1394`); `tunMode` **defaults to true on Android**
(`settings.rs` `Settings::default`, `cfg!(target_os="android")`).
Teardown: `onRevoke` → `nativeTunnelRevoked` → `engine.tunnel_revoked_by_os`
(`lib.rs:289-311`, `engine.rs:2556-2562` — closes blocked handle too, `blocked=false`);
service destroy with live TUN → `tunnel_lost` (`lib.rs:240-260`); pump EOF →
`notify_tunnel_lost` (`tun/mod.rs:956-973`, `tun/android.rs:446-455`);
`MainActivity.onDestroy` keeps runtime alive iff `nativeShouldKeepAlive`
(connected/connecting/blocked, `lib.rs:412-437`), else `nativeStop` disconnects+ drops
runtime (`lib.rs:628-681`). QS tile (`TodnetTileService.java`, untracked):
`nativeEnsureStarted`+toggle (`lib.rs:348-410`). Secrets: Keystore AES-GCM via JNI
(`TodnetVpnService.java:174-227`, `KS1` prefix `secrets.rs:146-194`) with app-private
plaintext fallback only if the hook is absent/fails.

### 2.7 Latency probing & edge selection (pinpoint for the lead)
`LatencyCache` TTL 300s, probe timeout 3s hard cap covering DNS+f all addresses
sequentially (`latency.rs:12-13,113-186`): `probe_target` tries addresses **in order**
(`ipv4_first`, `:166-180`) with no per-address deadline — elapsed includes DNS. Semaphore
6 concurrent (`:266`), in-flight dedupe (`:98-110`). Probes are scheduled after
`/api/locations` and after each server-list refresh (`server.rs:1951-2204`,
`schedule_location_latency_probes ≈:2161`), skipped while **connected in TUN mode**
(else the tunnel captures them → edge 502s, `:2161-2168`), guarded by `probe_lock`
try-lock. Server list refresh: 15-min staleness, 45s fetch timeout, persisted to
`locations.json` for warm paint (`server.rs:2109-2159`). `fastest_location` picks lowest
positive `latencyMs`, else first candidate (`latency.rs:307-343`); `resolve_location`
falls back country→fastest-in-country. UI sorts/displays raw `latencyMs` with
slow/mid color thresholds at 180/90ms (`app.js:841,1264-1284`). `exitLatencyMs` is a
separate full HTTPS-via-tunnel measurement (`engine.rs:3137-3178`, 12s client timeout
`:3095`). **Neither number includes TLS+H2+CONNECT**; which one showed 474/1485ms
cannot be determined from code alone (§7).

---

## 3. Complete file inventory

Platform: W=Windows, A=Android, B=both. "Areas" lists review coverage, not defects.
Binary/vendor assets are inventoried, not content-reviewed (see §6).

| Path | Plat | Areas | Role |
|---|---|---|---|
| `.github/workflows/ci.yml` | B | CQ | CI: rust fmt/clippy/test, web node tests, Android cross-compile+clippy+Java, smoke, audit, tag-gated signed releases (Win+Android) |
| `.github/ISSUE_TEMPLATE/bug_report.md` | B | CQ | Issue template |
| `.github/ISSUE_TEMPLATE/feature_request.md` | B | CQ | Issue template |
| `.gitignore` (repo root) | B | CQ,SEC | Ignores target/dist/keystores/password files/.opencode |
| `CONTRIBUTING.md` | B | CQ | Local checks, commit/release conventions |
| `foxy-rust/.gitignore` | B | CQ | target/, dist artifacts |
| `foxy-rust/Cargo.toml` | B | CQ,RES | Workspace members, shared deps, release profile (v1.3.17) |
| `foxy-rust/Cargo.lock` | B | CQ,SEC | Locked deps (not line-reviewed) |
| `foxy-rust/rust-toolchain.toml` | B | CQ | stable + rustfmt/clippy |
| `foxy-rust/README.md` | B | CQ | User guide; several claims stale (§4) |
| `foxy-rust/DESIGN.md` | B | CQ | Deep design doc; §9-10/§12/§15.3/§16/§18 stale (§4) |
| `foxy-rust/ROADMAP.md` | B | CQ | Phased plan; web/ paths stale |
| `foxy-rust/CODE_REVIEW.md` | B | CQ | Prior review @v1.3.10 (skimmed; its "no Android CI" claim is now stale) |
| `foxy-rust/TODNET_REDESIGN_BRIEF.md` | B | UX,CQ | "Ember at dusk" redesign brief (target UI) |
| `foxy-rust/EXPERT_REVIEW.md` † | B | CQ | Prior 8-expert review, untracked in working tree |
| `foxy-rust/EXPERT_REVIEW_CHECKLIST.md` † | B | CQ | Fix checklist for the above, untracked |
| `foxy-rust/crates/tod-core/Cargo.toml` | B | CQ | tod-core manifest |
| `foxy-rust/crates/tod-core/src/lib.rs` | B | CQ | Crate root/re-exports |
| `foxy-rust/crates/tod-core/src/appdir.rs` | B | PLT,SEC,CQ | Data dir: %APPDATA%\Todnet / filesDir/todnet / temp fallback; OnceLock override |
| `foxy-rust/crates/tod-core/src/settings.rs` | B | REL,SEC,CQ | Settings model+validation (kill⇔fallback, ports, bypass cleaning); Android TUN default |
| `foxy-rust/crates/tod-core/src/accounts.rs` | B | SEC,REL,CQ | accounts.json model, legacy plaintext migration, secret hydration |
| `foxy-rust/crates/tod-core/src/secrets.rs` | B(W/A split) | SEC,REL | DPAPI+entropy (W), Keystore AES-GCM hooks w/ plaintext fallback (A), atomic save |
| `foxy-rust/crates/tod-core/src/atomic.rs` | B | REL,SEC | Crash-safe temp+backup+rename writer used everywhere |
| `foxy-rust/crates/tod-core/src/log.rs` | B | REL,RES,CQ | 2000-ring, 8MiB file rotation, throttled logs, panic hook |
| `foxy-rust/crates/tod-core/src/types.rs` | B | REL,UX | Wire types: ConnState, Status, Location, Auth validity (2-min margin) |
| `foxy-rust/crates/tod-auth/Cargo.toml` | B | CQ | tod-auth manifest |
| `foxy-rust/crates/tod-auth/src/lib.rs` | B | SEC,REL | Shared no_proxy reqwest client + cookie jar + webpki |
| `foxy-rust/crates/tod-auth/src/endpoints.rs` | B | SEC | Endpoint defaults; env overrides loopback-only; UA fingerprints |
| `foxy-rust/crates/tod-auth/src/tls.rs` | B | SEC,SPD | In-process webpki roots, explicit ring provider, ALPN http/1.1 |
| `foxy-rust/crates/tod-auth/src/fxa.rs` | B | SEC,REL | FxA PBKDF2/HKDF/Hawk login, verify, OAuth, refresh, profile |
| `foxy-rust/crates/tod-auth/src/fastly.rs` | B | SEC,REL,SPD | Fastly challenge: PoW/PAT/metrics solver, image-captcha pause (`PendingCaptcha`) |
| `foxy-rust/crates/tod-auth/src/guardian.rs` | B | SEC,REL | Proxy pass JWT (exp/nbf/sub checks), entitlement, activate; 429 mapping |
| `foxy-rust/crates/tod-auth/src/serverlist.rs` | B | REL,SEC | Remote Settings fetch; quarantine/port filtering; protocols retained |
| `foxy-rust/crates/tod-net/Cargo.toml` | B | CQ | tod-net manifest (ipstack, windows/tun cfg deps) |
| `foxy-rust/crates/tod-net/src/lib.rs` | B | CQ | Crate root |
| `foxy-rust/crates/tod-net/src/engine.rs` | B | REL,SPD,SEC,RES | Engine+Dialer: connect/rebuild/renewal/killswitch/rotation/quota/exit probe (3387 lines) |
| `foxy-rust/crates/tod-net/src/masque.rs` | B | REL,SPD,SEC,RES | h2 dial (Happy Eyeballs), keepalive/probe, CONNECT open, TunnelConn flow control |
| `foxy-rust/crates/tod-net/src/latency.rs` | B | SPD,REL | LatencyCache + TCP probes + fastest pick |
| `foxy-rust/crates/tod-net/src/addressing.rs` | B | REL,SPD | ipv4_first/global_first ordering, is_global |
| `foxy-rust/crates/tod-net/src/bypass.rs` | B | SEC,REL | Domain bypass matcher, split_authority, is_private_ip/destination |
| `foxy-rust/crates/tod-net/src/process_bypass.rs` | W>(A hooks) | SEC,REL,PLT | Per-exe bypass: PID-tuple attribution (W), protect() registry (A) |
| `foxy-rust/crates/tod-net/src/socks5.rs` | B | REL,SEC,SPD | SOCKS5 CONNECT-only server, private-refusal, JoinSet lifecycle |
| `foxy-rust/crates/tod-net/src/httpproxy.rs` | B | REL,SEC,SPD | HTTP proxy + CONNECT, bounded headers/framing, chunked relay |
| `foxy-rust/crates/tod-net/src/stats.rs` | B | RES,REL | Atomic counters, ConnectionGuard, counted bidirectional copy |
| `foxy-rust/crates/tod-net/src/sysproxy.rs` | W (stub else) | PLT,REL,SEC | WinINET proxy snapshot/apply/restore + crash recovery |
| `foxy-rust/crates/tod-net/assets/wintun_amd64.dll` | W | SEC,PLT | Embedded signed Wintun driver (binary, hash-checked at runtime) |
| `foxy-rust/crates/tod-net/src/tun/mod.rs` | W>(A re-export) | REL,PLT,SEC,SPD | TunHandle, Wintun start/configure, forward_loop, DestPins, explain dial errors |
| `foxy-rust/crates/tod-net/src/tun/netcfg.rs` | W | PLT,REL,SEC | Adapters/routes/DNS/NRPT/IPv6 sinkhole/suppressed-route persistence |
| `foxy-rust/crates/tod-net/src/tun/dns.rs` | W+A | REL,SPD,SEC | DoH relay: 2 upstreams, cache/coalesce/bench (both TUNs) |
| `foxy-rust/crates/tod-net/src/tun/icmp.rs` | W+A | REL,SPD | ICMP port-unreachable + ICMPv6 sinkhole replies |
| `foxy-rust/crates/tod-net/src/tun/android.rs` | A | REL,PLT,SPD | VpnService fd pump via AsyncFd, Android forward loop |
| `foxy-rust/crates/tod-api/Cargo.toml` | B | CQ | tod-api manifest (axum/embed; jni+ndk-context on Android) |
| `foxy-rust/crates/tod-api/build.rs` | B | CQ | rerun-if-changed=../../ui for rust-embed |
| `foxy-rust/crates/tod-api/src/lib.rs` | B | CQ | Crate root |
| `foxy-rust/crates/tod-api/src/server.rs` | B | REL,SEC,PLT,UX | Axum control plane: all /api routes, auth/locks, locations, static serving (3138+ lines) |
| `foxy-rust/crates/tod-api/src/static_files.rs` | B | UX,RES | Embedded ui/ lookup + MIME |
| `foxy-rust/apps/windows/Cargo.toml` | W | CQ | todnet-windows manifest (tao/wry/tray-icon/muda/winresource) |
| `foxy-rust/apps/windows/build.rs` | W | CQ,SEC | VERSIONINFO + icon embedding |
| `foxy-rust/apps/windows/src/main.rs` | W | PLT,REL | Entry: args, single-instance, recovery, serve, headless mode |
| `foxy-rust/apps/windows/src/win32.rs` | W | PLT,REL,UX,SEC | tao/wry window, hooks, elevation, autostart, DPI, wake/shutdown subclass |
| `foxy-rust/apps/windows/src/tray.rs` | W | PLT,UX | Tray icon/menu/state sync/notices |
| `foxy-rust/apps/windows/src/icons.rs` | W | UX | .ico decode for window/tray icons |
| `foxy-rust/apps/windows/assets/icon.ico` | W | UX | App icon (binary) |
| `foxy-rust/apps/windows/assets/icon-tray-off.ico` | W | UX | Tray disconnected icon (binary) |
| `foxy-rust/apps/android/Cargo.toml` | A | CQ | todnet-android cdylib+bin manifest |
| `foxy-rust/apps/android/src/lib.rs` | A | PLT,REL,SEC | JNI host: runtime boot, hooks, tile/always-on entries, keepalive logic |
| `foxy-rust/apps/android/src/main.rs` | A(off-device) | PLT,CQ | Empty on Android; headless server off-device for testing |
| `foxy-rust/apps/android/AndroidManifest.xml` † | A | PLT,SEC,CQ | minSdk26/target35, FGS+tile+VpnService decls; version placeholders |
| `foxy-rust/apps/android/java/org/todnet/rust/MainActivity.java` | A | PLT,UX,SEC | WebView host, TodnetAndroid bridge (VPN perm, haptics, system bars) |
| `foxy-rust/apps/android/java/org/todnet/rust/TodnetVpnService.java` | A | PLT,REL,SEC | Builder/routes, protect, Keystore secrets, FGS poller, network callback |
| `foxy-rust/apps/android/java/org/todnet/rust/TodnetTileService.java` † | A | PLT,UX,REL | QS tile toggle (boot-on-tap) |
| `foxy-rust/apps/android/res/values/strings.xml` | A | UX | EN strings |
| `foxy-rust/apps/android/res/values/styles.xml` † | A | UX | Starting theme |
| `foxy-rust/apps/android/res/values-fa/strings.xml` † | A | UX | FA strings |
| `foxy-rust/apps/android/res/values-night/styles.xml` † | A | UX | Night starting theme |
| `foxy-rust/apps/android/res/xml/network_security_config.xml` | A | SEC | Cleartext localhost only |
| `foxy-rust/apps/android/res/xml/backup_rules.xml` | A | SEC | Backup exclusions (todnet/, webview) |
| `foxy-rust/apps/android/res/xml/data_extraction_rules.xml` | A | SEC | Cloud/device-transfer exclusions |
| `foxy-rust/apps/android/res/drawable/ic_launcher_background.xml` | A | UX | Adaptive icon bg |
| `foxy-rust/apps/android/res/drawable/ic_launcher_monochrome.xml` † | A | UX | Themed (monochrome) icon |
| `foxy-rust/apps/android/res/drawable/ic_vpn_notification.xml` | A | UX | Notification icon |
| `foxy-rust/apps/android/res/drawable-xxxhdpi/ic_launcher_foreground.png` | A | UX | Adaptive foreground (binary) |
| `foxy-rust/apps/android/res/mipmap-anydpi-v26/ic_launcher.xml` | A | UX | Adaptive icon def |
| `foxy-rust/apps/android/res/mipmap-{hdpi,mdpi,xhdpi,xxhdpi,xxxhdpi}/ic_launcher.png` + `ic_launcher_round.png` (×5 dirs) | A | UX | Launcher icons (10 binaries) |
| `foxy-rust/ui/index.html` | B | UX | Shell markup, topbar/tabs, module entry |
| `foxy-rust/ui/app.css` | B | UX,RES | All styles (1256 lines, single file) |
| `foxy-rust/ui/js/api.js` | B | REL,UX | /api client: token header, timeouts, endpoints map |
| `foxy-rust/ui/js/app.js` | B | UX,REL,RES | Whole SPA: views, polling (1s state, 1.5s logs), dialogs, locations |
| `foxy-rust/ui/js/i18n.js` | B | UX | EN/FA tables, formatting, country collapse/preferred |
| `foxy-rust/ui/js/flagbg.js` | B | UX,RES | Flag background rendering |
| `foxy-rust/ui/tests/regressions.test.mjs` | B | CQ,UX | Node regression guards |
| `foxy-rust/ui/fonts/Vazirmatn-Variable.woff2` | B | UX,RES | Persian font (binary) |
| `foxy-rust/ui/fonts/OFL.txt` | B | CQ | Font licence |
| `foxy-rust/ui/icon.ico`, `ui/icon-tray-off.ico` | B | UX | Favicon/tray assets dup of windows assets (binary) |
| `foxy-rust/ui/flags/LICENSE.txt` | B | CQ | Flag licence |
| `foxy-rust/ui/flags/{ar,at,au,be,bg,br,ca,cl,co,de,dk,es,fi,fr,gb,gh,ie,it,jp,kr,mx,my,nl,no,nz,pe,ph,pt,se,sg,th,us,za}.svg` (33) | B | UX | Country flag assets |
| `foxy-rust/installer/Todnet.iss` | W | PLT,CQ,SEC | Inno Setup: admin install, WebView2 check, --quit pre-install, autostart task |
| `foxy-rust/tools/build-release.ps1` | W | CQ,SEC | Signed zip+installer+SHA256SUMS exporter |
| `foxy-rust/tools/build-apk.ps1` | A | CQ,SEC | APK exporter: .so 16K-align check, aapt2/d8/jar uf0, zipalign, apksigner |
| `foxy-rust/tools/smoke-test.ps1` | W | CQ | Headless /api/state+/api/quit smoke (backs up live port/token files) |
| `foxy-rust/tools/verify-killswitch.ps1` | W | CQ,REL,SEC | Elevated manual fail-closed verification |
| `foxy-rust/docs/design/AUDIT.md` | B | UX,CQ | Redesign phase-0 audit |
| `foxy-rust/docs/design/DECISIONS.md` | B | UX,CQ | Redesign deviations log |
| `foxy-rust/docs/design/PERF.md` | B | RES,UX,CQ | Perf budget (references nonexistent font files — stale) |
| `foxy-rust/docs/design/RUNE_MIGRATION_PLAN.md` | W | CQ,PLT | Proposal to replace WebView2 shell (spike only, no prod code) |
| `foxy-rust/docs/design/baseline/*.png` (8) | B | UX | Baseline screenshots home/locations/settings/logs EN/FA |

† = untracked in working tree (dirty-tree file, still under review).
**Excluded by instruction (existence noted):** `foxy-rust/target/` (debug/release/
aarch64-linux-android build output), `foxy-rust/dist/` (ships 1.3.7–1.3.17 zips/APKs,
setup exes — **and local signing material filenames**: `debug.keystore`,
`release.keystore`, `release-password.txt`; gitignored but present on disk — security
experts must confirm rotation/never-publish handling), `.git/`, plus non-product
working-tree noise `.opencode/**` (agent skill tooling, gitignored) and
`.playwright-cli/*.yml` (browser-test artifacts). `personal/` referenced in docs does
not exist in this tree.

---

## 4. README / DESIGN discrepancies (verified against code)

1. **Android host (major):** `README.md:25` layout and `DESIGN.md` §1/§12/§18 describe a
   `NativeActivity`/`android-activity` shell with no Java that opens the UI in the
   device browser, proxy-mode only. Code is the opposite: Java `MainActivity` WebView +
   `TodnetVpnService` + QS tile, JNI-booted in-process server, TUN default
   (`settings.rs` Android default). `README.md:76-94,178-181` ("What works") is correct
   and contradicts its own layout line — internal inconsistency.
2. **UI bundle:** `DESIGN.md` §9–10/§19 describe a `web/` tree (`web/css/*.css` ×6,
   `web/js/state.js|dir.js|icons.js|views/*.js|components/*.js`, `web/tests/`). None of
   that exists; shipped UI is `ui/{index.html, app.css, js/{app,api,i18n,flagbg}.js,
   tests/regressions.test.mjs}`. The `DESIGN.md:17-24` header note acknowledges
   supersession but the body/§19 "Quick reference" still point at `web/`.
3. **Version/artifacts:** `DESIGN.md` says v1.0.0, `dist/` unsigned 1.0.0, "No Android
   APK is present" (§18). Code: 1.3.17; `dist/` holds 1.3.7–1.3.17 zips/APKs.
4. **versionCode formula:** `DESIGN.md` §15.3 and `README.md:175` say
   `major*1000+minor*10+patch` (1.0.0→1000). `build-apk.ps1` uses `*10000+*100`
   (>99-part guard) → 1.0.0→10000.
5. **IPv6 story:** `README.md:71-73` ("TUN carries IPv4 only, so IPv6 may bypass") and
   `DESIGN.md` §13/§18 ("OS-level block removed; banner") are superseded in effect:
   both platforms now install a sinkhole route and refuse v6 locally; Windows refuses
   the connect under kill-switch if the sinkhole fails (`tun/mod.rs:600-615`), and
   `ipv6Unprotected` is now conditional (`:170-185`). Neither doc describes the sinkhole.
6. **CSP/caching:** `DESIGN.md` §7.1/§8 claim `script-src 'self' 'unsafe-inline'` and
   `Cache-Control: no-store` on all responses. Code: `script-src 'self'` only; non-HTML
   static assets get `public, max-age=86400` (`server.rs` `serve_static`).
7. **API table:** `DESIGN.md` §8 omits `GET /api/status`, `GET /api/processes`,
   `GET /api/metrics` (all present, `server.rs:398,416,419`).
8. **Process/task model:** `DESIGN.md` §3.2/§12 ("Android looper `poll_events`", device
   browser, destroy→disconnect) does not match the Java-host + 2-worker runtime +
   keep-alive-on-destroy reality (`lib.rs:455-681`).
9. **CI:** `DESIGN.md` §15.5 lists five jobs and `CODE_REVIEW.md` claims no Android job;
   `ci.yml` now also has `android` (cross-compile+clippy+Java) and `android-release`
   jobs plus installer silent-install smoke.
10. **Edge port 2499:** `README.md:52`/`DESIGN.md` §1 present 2499 as fixed. Code never
    hardcodes it: port comes from the Remote Settings record (`serverlist.rs` `Server.port`;
    host string omits port iff 443, `masque.rs:107-196` defaults 443). 2499 is
    data-dependent — verify against the live list before calling it a contract.
11. **Settings fields:** `DESIGN.md` §4.2 table omits `bypassProcesses` and `dohEndpoint`,
    and gives `tunMode` default `false` unconditionally (code: `true` on Android).
12. **H2 windows:** `DESIGN.md` §6.2 says 1MB initial window. Code: 4MiB/32MiB desktop,
    1MiB/8MiB Android (`masque.rs:295-310`).
13. **Secrets:** `DESIGN.md` §4.4 ("plaintext on other platforms") / `README.md:37-38`
    ("app-private files on Android") omit the Android Keystore AES-GCM layer with
    plaintext fallback, and omit that Windows DPAPI uses app entropy `Todnet/secrets/v1`
    (`secrets.rs:196-232`) — docs understate both.
14. **WebView2 profile:** `DESIGN.md` §11.3 says `%APPDATA%\Todnet\webview2`; code uses
    `%LOCALAPPDATA%\Todnet\webview2` with appdir fallback (`win32.rs:980-989`).
15. **Elevation relaunch:** `DESIGN.md` §11.4 says args `-wait-instance`; code passes
    `-wait-instance -connect-tun` (`win32.rs:1141`, handled `main.rs:181-185`).
16. **Test counts/paths:** `DESIGN.md` §16 (67 Rust / 6 web tests, `web/tests/...`) and
    `ROADMAP.md` (`web/tests` paths) are stale-risk; current UI test file is
    `ui/tests/regressions.test.mjs` (267 lines). Counts not re-run for this map.
17. **"Only Java code is the host activity"** (`README.md:180-181`): now false — FGS
    service (keystore, poller, network callback) and QS tile service also exist.

Verified-consistent (no discrepancy): ports 1080/8080, token/Host/Origin model,
proxy-restore crash recovery, 2-min renewal lead (`engine.rs:2880-2887`), H2-only
(`h3` rejected `engine.rs:1241-1246`), DoH `198.18.0.2`, DPI/single-instance/tray flows.

---

## 5. Area assignment summary (coverage contract for later experts)

Later subagents (13 per brief; names as given): **Rel-W, Rel-A, Spd-W, Spd-A, Res-W,
Res-A, Sec-W, Sec-A, Plt-W, Plt-A, UX-W,half / UX-B(shared UI), CQ-W, CQ-A** — shared-core
files go to **both** platform experts of that area. Primary routing:

- **Reliability W:** `engine.rs` (connect/rebuild/killswitch), `masque.rs`, `tun/mod.rs`,
  `tun/netcfg.rs`, `sysproxy.rs`, `win32.rs` lifecycle, `apps/windows/src/main.rs`.
  **Reliability A:** `engine.rs`, `masque.rs`, `tun/android.rs`, `tun/dns.rs`,
  `apps/android/src/lib.rs`, `TodnetVpnService.java`, `MainActivity.java`.
- **Speed W/A:** `latency.rs`, `masque.rs` (dial/windows/keepalive), `engine.rs`
  (rebuild backoff, rotation), `httpproxy.rs`/`socks5.rs`/`stats.rs` copy paths,
  `tun/dns.rs`, exit-probe timing (`engine.rs:3076-3178`); A adds
  `tun/android.rs` AsyncFd pump + 2-worker runtime (`lib.rs:517-519`).
- **Resource-perf W/A:** `stats.rs`, `log.rs`, `masque.rs` windows/caps (128 streams,
  `masque.rs:829`), `tun/dns.rs` caches, `server.rs` poll paths, `ui/app.js` 1s poll +
  `app.css`; A adds FGS poller cost (`TodnetVpnService.java:234-299`), Doze behavior.
- **Security W/A:** `secrets.rs`, `accounts.rs`, `server.rs` token/CSP/static-route,
  `bypass.rs`, `process_bypass.rs`, `sysproxy.rs`, `tun/netcfg.rs` (routes/NRPT/sinkhole),
  `guardian.rs`/`fxa.rs`/`fastly.rs`, `dist/` signing-material presence, Android
  manifest/backup/network-config XMLs, `MainActivity` WebView settings/bridge.
- **Platform W:** `win32.rs`, `tray.rs`, `icons.rs`, `apps/windows/build.rs`,
  `installer/Todnet.iss`, `sysproxy.rs`, `tun/netcfg.rs`. **Platform A:**
  `apps/android/src/lib.rs`, both Java hosts + tile, manifest/res XMLs, `tun/android.rs`.
- **UX (shared UI, both):** `ui/index.html`, `ui/app.css`, `ui/js/{app,api,i18n,flagbg}.js`,
  `ui/tests/regressions.test.mjs`, flags/fonts; platform chrome: `tray.rs` (W),
  `MainActivity` insets/bridge + notification strings (A).
- **Code-quality/testing/release:** all `Cargo.toml`s, `Cargo.lock`, `ci.yml`,
  `tools/*.ps1`, `build.rs` files, `installer/`, all `#[cfg(test)]` modules +
  `ui/tests/`, docs (`README/DESIGN/ROADMAP/CODE_REVIEW*/EXPERT_REVIEW*`, `docs/design/*`).

---

## 6. Files reviewed / skipped

**Reviewed (read or grep-verified in content):** all Rust sources listed above except
where noted; `ui/js/{api,app(head+grep),i18n(head)}`, `ui/index.html` head,
`ui/tests` inventoried; `MainActivity.java`, `TodnetVpnService.java`,
`TodnetTileService.java` (full/head), `AndroidManifest.xml`, res XMLs; `ci.yml`,
`CONTRIBUTING.md`, both `.gitignore`s, `rust-toolchain.toml`; `tools/build-apk.ps1`
(full), `build-release.ps1` (head+structure), `smoke-test.ps1`, `verify-killswitch.ps1`
(head), `installer/Todnet.iss`; `README.md`, `DESIGN.md` (§1-9,11-20 read; §10 skimmed
via headers), `ROADMAP.md` head, `CODE_REVIEW.md`/`EXPERT_REVIEW*.md` heads + structure.

**Skipped with reasons:** flag SVGs (33), mipmap/icon PNGs/ICOs, `wintun_amd64.dll`,
`Vazirmatn-Variable.woff2`, baseline PNGs — inventoried by listing, binary/upstream
assets not content-reviewed; `Cargo.lock` — inventoried, not line-reviewed;
`EXPERT_REVIEW.md`/`CODE_REVIEW.md` bodies — prior reviews, heads only (later experts
must re-verify, not inherit); `target/`, `dist/` contents — existence/structure only
(no artifact forensics; keystore/password files noted by name only, contents never
read); `.opencode/**`, `.playwright-cli/**` — non-product tooling/artifacts.
`ui/app.css` and the bulk of `ui/js/app.js` were inventoried + grepped (poll, latency,
endpoints) rather than read line-by-line — UX experts own the deep read.

---

## 7. Open questions / measurement-needed (for later experts — do not conclude here)

1. **Latency numbers:** is `474ms`/`1485ms` the location `latencyMs` (TCP SYN only,
   sequential addresses, 3s cap, DNS included — `latency.rs:113-186`) or `exitLatencyMs`
   (full HTTPS via tunnel, 12s timeout — `engine.rs:3137-3178`)? Why the ~3× W/A gap:
   probe target port (host string port vs default 443, `latency.rs:189-248`), DNS resolve
   time inside the probe, Android 2-worker contention, or exit-probe-via-proxy overhead?
   Needs device + desktop captures of both fields side by side.
2. **502 / port 5228:** confirm the edge's `Proxy-Status`/body for that authority and
   whether 5228-class refusals should rotate edges (currently only
   `connection_timeout` bodies rotate, `engine.rs:69-76`), refresh passes, or just error
   per-flow. Check TUN vs proxy surfacing (`explain_dial_error`, `tun/mod.rs:1686-1695`;
   Android throttled log only, `tun/android.rs:533-540`).
3. **IPv6 sinkhole:** on a Windows host **with** global IPv6 (dev box has none):
   install success rate, ICMPv6-refusal reachability, Happy-Eyeballs fallback latency,
   and `ipv6Unprotected` accuracy. On Android: `::/0` + ULA refusal behavior across
   OEMs. Also: direct-dial/bypass paths are IPv4-first (`addressing.rs`) — interaction
   with sinkhole-refused v6 attempts.
4. **Rebuild under real edge behavior:** does the 1.2s→8s/60s rebuild actually land
   before users notice? Rapid-death give-up (3×<15s) vs flaky edges; Android offline
   pause (`network_available`) interaction with Doze-timer coalescing.
5. **Sleep/wake:** Windows resume probe (`win32.rs:46-54`) + forced-ping grace
   (`masque.rs:790-804`) vs real S3/S4 durations; Android Doze — renewal late-wake
   (`engine.rs:2355-2368`), FGS survival, `pollStatusLoop` wakeups.
6. **Throughput ceilings:** H2 window/buffer sizing (`masque.rs:295-310,418-431`),
   `ipstack` 256KiB buffers (`tun/mod.rs:627-641`, `tun/android.rs:339-344`), proxy copy
   buffers (`stats.rs`, `httpproxy.rs:25`), 128-stream cap behavior under load.
7. **DoH relay under loss:** bench/cooldown dynamics (`tun/dns.rs:51-72`), warm-up races,
   TC-bit handling for >1472B answers.
8. **Process-bypass accuracy:** PID-tuple attribution freshness (300ms table cache,
   `process_bypass.rs:121-122`) and the `DestPins` side-effect (other apps' traffic to a
   pinned IP leaves physically, `tun/mod.rs:1131-1137`).
9. **Kill-switch completeness:** proxy-mode has **no firewall** (system-proxy-only claim,
   `engine.rs:1675-1686` error surfacing when apply fails); TUN-mode competing-route
   suppression persistence across crash (`killswitch-restore.json`, `netcfg.rs:334-362`
   + `recover_block_rules :1366-1370`); Android kill-switch is drain-only inside the TUN
   (physical leak impossible only while `VpnService` lives — revoke path §2.6).
10. **Untracked working-tree features** (QS tile, checked-in manifest, FA/night res):
    intended for release? `build-apk.ps1` already compiles the tile + checked-in
    manifest — confirm CI `android` job compiles `TodnetTileService.java` (it lists only
    two Java files — verify).
11. **`dist/` signing material** (`release.keystore`, `release-password.txt`,
    `debug.keystore` present on disk): confirm they are local-only, rotated if ever
    shared, and that no build path ships them. Contents were not read for this map.
12. **`disconnecting` state** is declared but never assigned (§1) — UI handling of
    in-flight disconnects needs UX/reliability confirmation.
13. **Android `tunMode` default-on + auto-connect gating:** fresh-install first-run flow
    (permission timing between `nativeStart` prepare-check and bridge `ensureVpnPermission`)
    — test on device.

*End of map. Later experts: challenge line references against the working tree; HEAD-only
reading will miss the untracked Android files and ~43 modified files listed in §Scope.*
