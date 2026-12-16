# Todnet / Foxy — Application Design Document

> A deep-dive into how the application is designed and built: its architecture, every
> backend crate, every frontend screen, both platform shells, the security model, the
> build/release pipeline, and the deliberately documented limitations.
>
> Companion documents: `README.md` (user-facing overview), `ROADMAP.md` (phase status),
> `../CONTRIBUTING.md` (developer workflow). Version described: **1.0.0**.
> Status: ROADMAP Phases 0–5 and 7 complete; **Phase 6 is the only open phase**.
>
> **UI redesign in progress.** `TODNET_REDESIGN_BRIEF.md` calls for a complete
> redesign ("Ember at dusk"). Sections 9–10 below describe the v1.0.0 UI that the
> brief is replacing. The Phase 0 audit is in `docs/design/AUDIT.md`, deviations in
> `docs/design/DECISIONS.md`, and the new token/component/shell/Home work is being
> layered on top of those sections. Treat the brief as authoritative for the target.
>
> **UI migration (later): `web/` superseded by `ui/` (and removed).** The
> shipped binary embeds the minimal `ui/` bundle (`ui/index.html`,
> `ui/app.css`, `ui/js/{app,api,i18n}.js`, `ui/fonts/`). The former `web/`
> bundle was deleted from the tree once `ui/` was proven; it remains
> recoverable from git history. Sections below that describe `web/` file
> inventories describe that superseded bundle; the API contract they document
> is unchanged. UI tests live in `ui/tests/regressions.test.mjs`
> (`node --test ui/tests/*.test.mjs`).

---

## Table of contents

1. [Product overview](#1-product-overview)
2. [Repository layout](#2-repository-layout)
3. [Architecture at a glance](#3-architecture-at-a-glance)
4. [`foxy-core` — shared foundation](#4-foxy-core--shared-foundation)
5. [`foxy-auth` — Mozilla control plane](#5-foxy-auth--mozilla-control-plane)
6. [`foxy-net` — data plane](#6-foxy-net--data-plane)
7. [`foxy-api` — local control plane](#7-foxy-api--local-control-plane)
8. [HTTP API reference](#8-http-api-reference)
9. [Frontend design](#9-frontend-design)
   - [Design principles](#91-design-principles) · [Module inventory](#92-module-inventory) ·
     [State store](#93-state-store-in-depth-statejs) · [App shell](#94-application-shell-in-depth-appjs) ·
     [Rendering model](#95-rendering-model) · [Design system](#96-design-system-webcss) ·
     [i18n and RTL](#97-i18n-and-rtl) · [Components](#98-component-library-uijs) ·
     [Overlays](#99-overlay-system-overlayjs) · [Motion](#910-motion-system-motionjs) ·
     [Backend integration](#911-backend-integration-in-depth) ·
     [Accessibility](#912-accessibility-inventory) · [CSS file map](#913-css-file-map)
10. [Screens in detail](#10-screens-in-detail)
   - [Shell chrome](#101-shell-chrome) · [Home](#102-home--element-by-element) ·
     [Locations](#103-locations--element-by-element) · [Settings](#104-settings--element-by-element) ·
     [Logs](#105-logs--element-by-element) · [Auth dialogs](#106-auth-dialogs) ·
     [Account menu](#107-account-menu-and-confirmations) ·
     [TUN dialog / picker](#108-tun-dialog-and-location-picker) ·
     [Banners](#109-banners-toasts-and-notices--ui-behaviour) ·
     [Interactions](#1010-interaction-inventory) · [State mapping](#1011-visual-state-mapping)
11. [Windows shell](#11-windows-shell)
12. [Android shell](#12-android-shell)
13. [Security model](#13-security-model)
14. [Persistence and data files](#14-persistence-and-data-files)
15. [Build, release and CI](#15-build-release-and-ci)
16. [Testing](#16-testing)
17. [Design decisions and rationale](#17-design-decisions-and-rationale)
18. [Known limitations and remaining work](#18-known-limitations-and-remaining-work)
19. [Quick reference](#19-quick-reference)

---

## 1. Product overview

**Todnet** (internally "Foxy") is an unofficial Windows and Android VPN client for the
free 50 GB/month allowance included with a Mozilla Firefox account. It is not
affiliated with, endorsed by, or supported by Mozilla.

The defining design choice is **one shared Rust core with two thin shells**:

- The Windows shell is a native window (tao) hosting a WebView2 (wry) with a custom
  title bar and tray icon.
- The Android shell is a `NativeActivity` with no Java/Kotlin host code; it starts the
  same control server and opens the same web UI in the device browser.
- Both shells delegate all platform-specific behaviour to the same `foxy-api` control
  server through **host hooks**, so the UI and engine never contain platform code.

The network path is **MASQUE CONNECT over HTTP/2**: a TLS connection to a Mozilla edge
on port 2499 with ALPN `h2`, a bearer proxy pass from Guardian, and one h2 stream per
TCP flow. Locally the app exposes a SOCKS5 proxy (`127.0.0.1:1080`) and an HTTP proxy
(`127.0.0.1:8080`). On Windows an optional TUN mode captures all IPv4 traffic through
a userspace TCP/IP stack with DNS-over-HTTPS inside the tunnel.

The UI is a dependency-free ES-module SPA embedded into the binary at compile time
and served by the local control server. It talks only to `/api/*` JSON routes.

---

## 2. Repository layout

Repository root: `C:\Users\Expertbook\Desktop\projects\foxy` (a Git repository).

```
foxy/                              repository root
├── .github/
│   ├── workflows/ci.yml           fmt, clippy, tests, web tests, smoke, audit, signed release
│   └── ISSUE_TEMPLATE/            bug_report.md, feature_request.md
├── .gitignore                     ignores foxy-rust/target, dist, personal/, .opencode/
├── CONTRIBUTING.md                local checks, commit/PR rules, release process
├── personal/song-lists/           unrelated personal data (moved out of foxy-rust in Phase 0)
└── foxy-rust/
    ├── Cargo.toml                 workspace manifest, shared deps, release profile
    ├── Cargo.lock
    ├── README.md                  user guide and verification record
    ├── ROADMAP.md                 phased improvement plan and current status
    ├── DESIGN.md                  this document
    ├── crates/
    │   ├── foxy-core/             settings, accounts, secrets, atomic writes, log, types
    │   ├── foxy-auth/             FxA, Fastly, Guardian, server list, TLS, endpoints
    │   ├── foxy-net/              engine, MASQUE, proxies, TUN, sysproxy, stats, latency
    │   └── foxy-api/              Axum control server, middleware, embedded static UI
    ├── apps/
    │   ├── windows/               tao + wry shell, Win32, tray, resources
    │   └── android/               NativeActivity + JNI shell
    ├── ui/                        shipped UI (HTML, CSS, JS modules, tests, fonts)
    ├── installer/Todnet.iss       Inno Setup script
    ├── tools/
    │   ├── build-release.ps1      signed Windows release exporter
    │   ├── build-apk.ps1          signed Android APK exporter
    │   ├── smoke-test.ps1         headless control-plane smoke test
    │   └── verify-killswitch.ps1  elevated manual fail-closed verification
    └── dist/                      generated artifacts (git-ignored)
```

---

## 3. Architecture at a glance

### 3.1 Crate dependency DAG

```
foxy-core   (leaf: no internal dependencies)
    ↑
foxy-auth   (depends on foxy-core)
    ↑
foxy-net    (depends on foxy-core + foxy-auth)
    ↑
foxy-api    (depends on foxy-core + foxy-auth + foxy-net)
    ↑
apps/windows, apps/android   (depend on foxy-api, foxy-net, foxy-core)
```

The graph is strictly acyclic. Each layer re-exports a small public surface:

- `foxy-core` → `Settings`, `Defaults`, all status/wire types
- `foxy-auth` → `LoginResponse`, `TokenResponse`, `Entitlement`, `ProxyPassInfo`, `Country`
- `foxy-net` → `Engine`, `ConnectConfig`, `Stats`
- `foxy-api` → `new_state`, `router`, `AppState`, `VersionInfo`

`foxy-core` deliberately mirrors the JSON field names, endpoint fingerprints and wire
behaviour of the earlier Go implementation, so an existing `%APPDATA%\Todnet` profile
and the old web bundle work unchanged.

### 3.2 Process and task model

```
┌─────────────────────── one process ───────────────────────┐
│  Native shell main thread                                │
│   Windows: tao event loop (HWND owner, modal drag/resize) │
│   Android: Android looper (poll_events)                   │
│                                                           │
│  Tokio multi-thread runtime                               │
│   ├─ Axum control server (127.0.0.1:<ephemeral>)          │
│   ├─ Engine: listeners, session watcher, pass renewal,    │
│   │           exit verification, latency probes            │
│   ├─ SOCKS5 accept task + JoinSet of flows                │
│   ├─ HTTP proxy accept task + JoinSet of flows            │
│   └─ TUN forward_loop + JoinSet of TCP/DNS flows           │
│                                                           │
│  WebView2 / device browser                                │
│   └─ SPA polling /api/state at 1 Hz                       │
└───────────────────────────────────────────────────────────┘
```

The **host thread must remain free**: Windows forwards `/api/window` calls to the HWND
thread through a tao user-event channel (Win32 modal move/size loops must run there);
Android pumps `AndroidApp::poll_events` on the main thread while the server runs on
Tokio. Elevated `netsh`/`route` subprocesses use `block_in_place` so they cannot stall
proxy traffic.

### 3.3 Request / connect flow

```
UI  --POST /api/connect-->  foxy-api  --connect_impl-->  Engine::connect
                                                       │
                       ensure_valid_auth (single-flight refresh)
                       resolve location / fetch server list
                       normalize edge (async DNS, IPv4 first)
                       Guardian proxy pass (activate→retry on 401/403)
                       dial_h2 (TCP → TLS → HTTP/2, ALPN h2)
                       bind SOCKS5 + HTTP listeners
                       [optional] start TUN + DoH relay
                       publish Connected status
                       spawn session watcher / pass renewal / exit probe
                       apply Windows system proxy (proxy mode)
```

Every long-lived task is generation-checked: `Engine.generation` plus `Arc::ptr_eq` on
the session pointer ensure a stale task from an old attempt can never tear down a newer
connection.

---

## 4. `foxy-core` — shared foundation

Files: `lib.rs`, `appdir.rs`, `settings.rs`, `accounts.rs`, `secrets.rs`, `atomic.rs`,
`log.rs`, `types.rs`.

### 4.1 `appdir.rs` — data directory

- `OVERRIDE: OnceLock<PathBuf>` with `set_dir()` — **first call wins**. The Android shell
  passes `Activity.getFilesDir()/todnet` so state lives in private persistent storage,
  not the evictable cache.
- Windows: `%APPDATA%\Todnet`, created on demand. Android fallback: `temp_dir()/todnet`.
  Other platforms: `data_dir()/Todnet` or temp fallback.
- `path(name)` joins onto `dir()`, with a bare relative path as a last resort.

### 4.2 `settings.rs` — `settings.json`

`Settings` is `#[serde(default)]`, so partial legacy profiles merge instead of being
rejected. JSON names preserve Go parity:

| Field | JSON name | Default |
|---|---|---|
| theme | `theme` | `"system"` |
| language | `language` | `"en"` |
| country / city | `countryCode`, `cityCode` | `""` |
| transport | `transport` | `"auto"` |
| verify exit | `verifyExit` | `true` |
| SOCKS / HTTP ports | `socksPort`, `httpPort` | `1080`, `8080` |
| system proxy | `setSystemProxy` | `true` |
| TUN mode | `tunMode` | `false` |
| direct fallback | `directFallback` | `false` |
| kill switch | `killSwitch` | `false` |
| bypass domains | `bypassDomains` | `[]` (max 100 entries, 200 chars each) |
| autostart / minimized | `launchAtStartup`, `startMinimized` | `false` |
| logging | `verboseLogs`, `saveLogsToFile` | `false`, `true` |
| auto connect | `autoConnect` | `false` |

`Store` loads eagerly, strips a UTF‑8 BOM, normalizes enum fields (`pick_theme`,
`pick_language`, `pick_transport`), replaces zero ports with defaults, cleans bypass
patterns, and records read errors instead of overwriting the file. `save()` validates
ports (≥1, distinct), enums, and — critically — **if `kill_switch` is true,
`direct_fallback` is forced false** (the same exclusivity is enforced in the API patch
and in `Engine::connect`). Writes go through `atomic::write`.

### 4.3 `accounts.rs` — `accounts.json` / `tokens.json`

- `SavedTokens`: `access_token`, `refresh_token`, `scope`, `obtained_at`, `expires_in`,
  `email`. `valid()` requires a non-empty access token, a parseable timestamp and a
  60-second safety margin.
- `Account`: `email`, `uid`, `subscribed`, `max_bytes`, `quota_left`, `quota_max`,
  `quota_at`, `added_at`, `last_used`, `tokens`; `exhausted()` = `quota_max>0 &&
  quota_left<=0`. Email comparison is case-insensitive throughout (Go parity).
- `AccountStore { active, accounts }`. `load_from()` hydrates tokens from the secret
  store keyed by lowercase email (`"nameless"` when empty), migrates any legacy
  plaintext tokens found in the JSON once, normalizes (sorts, picks active), and
  deletes a legacy `tokens.json` **only after a successful write**.
- `save_at()` writes secrets first, then serializes a copy with the token fields
  blanked — so `accounts.json` never contains a usable credential.
- `remove()` deletes only that account's secret; `adopt_email()` names nameless
  accounts and merges duplicates.

### 4.4 `secrets.rs` — token secret store

- Windows: DPAPI (`CryptProtectData` / `CryptUnprotectData`, `CRYPTPROTECT_UI_FORBIDDEN`,
  `LocalFree`) — only the current Windows user can decrypt.
- Other platforms: plaintext in the app-private directory with `0700` directory /
  `0600` file permissions on Unix.
- Path: `<appdir>/secrets/<hex-encoded-email>.bin`, containing a small JSON blob.
- `load()` logs typed `[SEC]` errors and returns `None` on failure (the user re-signs
  in rather than running with a broken token). `save_with()` is injectable for
  failure tests and uses `atomic::write_with`, so a failed replacement never destroys
  the previous secret.

### 4.5 `atomic.rs` — crash-safe replacement

`write()` = `write_with(path, data, std::fs::rename)`. Algorithm: create parent dirs;
create `.<name>.tmp-<uuid>` with `create_new(true)`, `write_all`, `sync_all`; move any
existing target to `.<name>.bak-<uuid>`; rename temp → target; on failure restore the
backup; on success delete the backup. This matters because Windows `rename` cannot
replace an existing file — the naive "delete then rename" loses the only copy on a
failure.

### 4.6 `log.rs` — layered logging and panic hook

- `Level`: DEBUG / INFO / WARN / ERROR (Go string parity).
- `Layer` tags: `SYS` (platform), `L1/PHY`, `L2/DLL`, `L3/NET`, `L4/TCP`, `L5/SES`,
  `L6/PRES`, `L7/APP`, `SEC`.
- Global ring of 2000 records with monotonic `seq`; `since(seq)` powers `/api/logs`.
- File logging to `app.log`, rotates at 8 MiB to `app.log.old`, flushes each record.
- `next_flow_id()` gives every flow a correlatable id.
- `throttled_at(layer, key, msg)` emits one line per key per 60 s, bounded by 4096
  keys with FIFO eviction (keys can come from untrusted proxy authorities).
- `install_panic_hook()` logs the panic and location inside `catch_unwind` (so a panic
  while the log lock is held cannot recurse) before the process aborts — necessary
  because the release profile uses `panic = "abort"`.

### 4.7 `types.rs` — wire/UI shapes

- `ConnState`: `disconnected` (default), `connecting`, `connected`, `disconnecting`,
  `error`.
- `Status` carries the full engine snapshot: state, error, `blocked`, `ipv6Unprotected`,
  location, exit IP/country/latency, `exitError` (kept separate from `error` so a
  failed verification probe does not flip the connection state), proxy addresses,
  expiry, connected time, quota, transport, mode (`proxy`/`tun`), TUN name/IP,
  connection counters and byte counters, `verifying`.
- `Auth::valid()` uses a 2-minute safety margin; `parse_quota()` and `human_bytes()`
  handle the wire formats.

---

## 5. `foxy-auth` — Mozilla control plane

### 5.1 Shared HTTP client

A process-wide `reqwest::Client` (`.no_proxy()`, 30 s timeout, cookie jar, in-process
webpki roots) is shared because Fastly binds its challenge cookie to the connection
that earned it. Control-plane calls must never enter the tunnel the app installs.

### 5.2 FxA login

- `authPW = HKDF-Expand(PBKDF2-HMAC-SHA256(password, "quickStretch:<email>", 1000),
  "authPW")`.
- Hawk credentials are derived from the session token; `hawk_header()` builds the v1
  normalized string with RFC3339 timestamp, **OS-random 6-byte nonce** (`Uuid::v4`),
  method, request URI, host, port, SHA‑256 payload hash, then HMAC‑SHA256.
- Endpoints: `/account/login` (retries without `verificationMethod` on errno 107),
  `/session/verify_code`, `/oauth/token`, refresh, and `/v1/profile`.
- `FxaError` = `Api{status,errno,body}` | `Http` | `Captcha(PendingCaptcha)` | `Other`.
  Custom `Debug` and `fxa_failure_summary()` redact bodies, tokens and emails.

### 5.3 Fastly Client Challenge solver

The edge answers unauthenticated calls with HTTP 406. `send_with_challenge()` retries up
to 5 times, fetches the challenge page, parses `init([...],"token")`, and answers:

- `pow` — brute-force a 2-character suffix (62² candidates) so
  `SHA256(base + suffix)` matches;
- `pat` — request a Private Access Token (401/400 triggers a fallback answer);
- `clientmetrics` — a fixed browser-metrics payload.

It posts back to `/fst-post-back` with a browser User-Agent, up to 3 follow-up rounds,
and re-probes the page to confirm the cookie was accepted on this exit IP. An image
captcha produces `ChallengeError::NeedsCaptcha(PendingCaptcha)`, which holds the image
`data:` URL plus the same client (the handshake is connection-bound). The UI shows the
image and submits the answer through `/api/login/captcha`.

### 5.4 Guardian

- `GET /api/v1/fpn/token` → proxy pass + quota headers; `GET /api/v1/fpn/status` →
  entitlement (the alternative endpoint 401s); `POST /api/v1/fpn/activate` → 2xx or
  409 means success.
- JWT handling: base64url decode, validate `exp`/`nbf` against the local clock with a
  300 s skew, require a non-empty `sub`; empty `aud`/`iss` are diagnostic-only because
  the real Guardian values differ from local expectations — hard rejection broke every
  connect. A bounded `iat`-derived offset (±300 s) is used only for renewal timing;
  the edge is authoritative for signature and entitlement.
- 429 with numeric `Retry-After` → `GuardianError::RateLimited(Some(secs))`; 429
  without → `QuotaExceeded`; 401/403 → `TokenInvalid` (which triggers activate→retry).
  All error `Debug` impls redact bodies.

### 5.5 Server list, endpoints, TLS

- `fetch_server_list()` reads the Remote Settings `data` envelope, drops quarantined
  edges, records with empty hosts or invalid ports, cities left with no servers, and
  bails if no countries remain.
- Environment overrides (`TODNET_FXA_AUTH_URL`, `TODNET_FXA_PROFILE_URL`,
  `TODNET_GUARDIAN_URL`, `TODNET_SERVERLIST_URL`) are accepted **only for loopback
  hosts** — a tampered environment cannot redirect credentials to a third party.
- `tls::verified_config()` uses bundled `webpki-roots` with an explicit ring provider
  and ALPN `http/1.1`, avoiding the platform verifier's multi-second CRL/OCSP stalls.

---

## 6. `foxy-net` — data plane

### 6.1 Engine state machine

`Dialer { session, bypass, direct_fallback, blocked }`. Every public operation goes
through `Engine`, whose state is protected by `parking_lot::Mutex` fields: status,
session, stats, generation, cancel channel, listeners, TUN, parked `blocked_tun`,
proxy ownership, system-proxy snapshot, last config/pass, renewal handle.

**Routing** (`Dialer::dial`): bypass → direct; otherwise open a MASQUE tunnel; on failure
fall back to direct only if `!blocked && direct_fallback` and the error is not
`ConnectRejected` (an edge egress-policy refusal is never bypassed). `dial_tunnel_flow`
ignores bypass/fallback because in TUN mode destinations are IPs and a direct dial
would loop back through the tunnel's own default route. `direct_dial` refuses names
resolving to any private address (anti-DNS-rebinding), tries up to 8 addresses with
5 s timeouts.

**Connect** (`Engine::connect`): forces `direct_fallback=false` if kill switch is on;
creates a watch cancellation channel; under generation-then-status lock rejects an
already-active attempt, bumps the generation and publishes `Connecting`; clears old
config/pass, stops renewal, resets rapid deaths; runs `connect_inner`. `cancel()` uses
the same lock order and sends `true` on the watch channel.

**`connect_inner`**: rejects an empty token and `h3` (this build is h2-only); resolves
the location (20 s server-list timeout) or picks the fastest by measured latency;
normalizes the edge with async DNS (IPv4 first); fetches a Guardian pass with
activate→retry; dials h2 with a 30 s timeout (mapping "did not negotiate HTTP/2" to an
h3 hint); binds SOCKS5 and HTTP (one alternate port, then ephemeral); starts TUN after
publishing the session into the dialer; publishes the full status under the generation
and status locks; clears a stale system proxy when switching to TUN; releases any
previous kill-switch block; sets `ipv6_unprotected` on Windows when TUN+kill switch;
caches config and pass; spawns session watcher, pass renewal and exit verification;
applies the system proxy in proxy mode.

**Session death**: `watch_session` waits on the session's `dead` channel; after
generation + pointer check it clears the cached pass if the pass was rejected, counts
rapid deaths (give up after 3 within 15 s), sets `Connecting`, closes the socket, and
tries `rebuild_session`.

**`rebuild_session`**: within a 60 s budget it reuses a still-valid pass while backing
off from 1.2 s to 8 s, re-dials the edge (refreshing the pass when <60 s validity
remains), republishes under the generation lock, and restarts watcher/renewal/exit
probe. Listeners, TUN adapter and system proxy stay up; only the upstream h2 session
changes.

**Pass renewal**: a task sleeps in bounded 300 s slices until 120 s before expiry,
refreshes with a 15 s timeout, retries every 30 s, and calls `session.update_token()`
on the live session so existing CONNECTs do not get 401 from the old expiry.

**Exit verification**: a background probe of `https://www.cloudflare.com/cdn-cgi/trace`
through the **local HTTP proxy** proves the data path; results go to `exit_ip` /
`exit_country` or to `exit_error`, never to `error`/state.

**Kill switch / teardown**: on terminal upstream failure with the kill switch on, TUN
keeps its adapter and routes (the writer is kept alive for its `Drop` side effect),
forwarding is drained, competing default routes are suppressed, the dialer is marked
`blocked`, and `Status.blocked = true`; in proxy mode the system proxy is left pointing
at the dead local listeners. Only an explicit disconnect or a successful reconnect
lifts the block. `disconnect()` disconnects the engine, closes session → TUN →
listeners, restores the proxy and clears all state.

### 6.2 MASQUE transport (`masque.rs`)

Wire format: TLS to the edge with ALPN `h2`, then `CONNECT http://<authority>` with
`Proxy-Authorization: Bearer <pass>`; h2 DATA frames carry the raw TCP bytes.

`H2Handle` holds `SendRequest`, an `alive` flag, the current token behind a mutex, an
in-flight counter, an **owned `Semaphore(128)`** bounding concurrent CONNECTs, and two
independent `AbortHandle`s (connection driver and keepalive). `dial_h2()` tries every
resolved IP with per-attempt timeouts, requires ALPN h2, configures 1 MB initial
window, and spawns a 30 s PING keepalive with a 10 s ping timeout; a failed ping aborts
the driver and signals `dead`.

`open_tunnel()` acquires a semaphore permit held for the tunnel's lifetime, canonicalizes
the authority (rejecting userinfo and port 0), sends CONNECT under a deadline, maps
401/407 to `pass_rejected` and wakes the engine, and returns a `TunnelConn` implementing
`AsyncRead`/`AsyncWrite` with manual h2 flow control (partial DATA frames buffered,
exact `release_capacity`, absolute-total window reservation).

`MasqueError` = `Http2Unavailable` | `ConnectRejected{status,body}` | `OpenTimeout` |
`NoSession` | `Unhealthy` | `Other`; all variants redact response bodies in `Debug`.

### 6.3 Local proxies

- **SOCKS5**: no-auth only, CONNECT only (UDP ASSOCIATE → `0x05 0x07`), private
  destinations refused locally, 10 s timeouts, IPv4/IPv6/domain ATYP.
- **HTTP proxy**: bounded header parsing (8 KB lines, 64 KB total, 100 headers), handles
  `Expect: 100-continue`, CONNECT, and absolute/origin-form HTTP with `Content-Length`
  and chunked relay; strips hop-by-hop headers while preserving end-to-end ones;
  rejects userinfo, absolute https, mismatched Host, ambiguous framing and oversized
  chunk sizes.
- Both use one accept task plus a `JoinSet` of client tasks; `close()` aborts the
  acceptor and drains all flows so no detached transfer survives a disconnect.

### 6.4 Bypass, addressing, latency, stats

- `BypassList` matches `*.example.com` and `example.com` (plus subdomains), handles
  bracketed IPv6 authorities, lowercases patterns once and compares with suffix
  checks (no per-request allocation).
- `is_private_ip()` covers RFC1918, loopback, link-local, CGNAT, documentation ranges,
  multicast, and IPv4-mapped / IPv4-compatible / 6to4 / Teredo forms.
- `addressing::ipv4_first()` stable-sorts resolutions so a blackholed AAAA route does
  not cost the TCP timeout; IPv6-only hosts still work.
- `LatencyCache` has a 300 s TTL, 3 s probe timeout, deduplicated in-flight probes and
  at most 6 concurrent TCP probes; `fastest_location()` picks the lowest positive
  measurement or falls back to the first candidate.
- `Stats` uses atomics and RAII `ConnectionGuard`s; counted copies count bytes only
  after a successful write.

### 6.5 System proxy (`sysproxy.rs`, Windows)

`SystemProxy::apply()` captures the four registry values (`ProxyEnable`, `ProxyServer`,
`ProxyOverride`, `AutoConfigURL`), persists `proxy-restore.json` **before** writing the
registry, applies `127.0.0.1:<http port>`, sets `<local>` override, deletes the PAC URL
and broadcasts `INTERNET_OPTION_REFRESH`/`SETTINGS_CHANGED`. Failures roll back.
`recover()` restores at startup; `restore()` restores exact values and removes the
snapshot. Non-Windows builds are no-op stubs.

### 6.6 TUN subsystem (Windows, admin, IPv4 only)

**Adapter**: extracts WireGuard's signed `wintun.dll` from `include_bytes!` into the app
data dir and loads it by **absolute path** (a PATH hijack could otherwise load another
vendor's DLL). Configures a 198.18.0.1/15 adapter, MTU 1500, resolver 198.18.0.2
(not the adapter's own address, or Windows would answer locally), waits for the
interface index, then verifies Windows actually adopted the resolver — refusing to
connect when the kill switch is on and DNS is not ours.

**Routing** (`netcfg.rs`): finds the physical gateway, pins each edge IP to it before
moving the default route, resolves and pins bypass domains to the physical gateway
(point-in-time: CDN IP changes need a reconnect), sets address/MTU/metric via retried
`netsh`, adds a metric-1 default route (`route.exe`, `netsh` fallback), flushes DNS and
pins 8 local ranges off the tunnel. `run_hidden()` resolves executables from the
Windows system directory (never PATH, because TUN runs elevated), uses
`CREATE_NO_WINDOW` and `block_in_place` on multi-thread runtimes. Adapters are
enumerated through `GetAdaptersAddresses` with 8-byte-aligned buffers.

**Fail-closed forwarding**: `TunHandle` retains a `DeviceWriter` solely for its `Drop`
side effect so the adapter and default route remain registered while forwarding is
drained. `stop_forwarding()` aborts child flows and suppresses competing default
routes on other adapters; packets enter the adapter and are dropped. `close()`
restores suppressed routes first, then removes its own routes in reverse and flushes
DNS; `Drop` is a last-resort cleanup.

**Packet handling**: one `forward_loop` task owns a `JoinSet` of flows and reaps
children on every accept. TCP port 53 → DNS-over-TCP; other TCP → `dial_tunnel_flow`
then same-task counted splicing with an RAII stats guard. UDP port 53 → DoH relay;
**all other UDP is refused with a synthetic ICMP port-unreachable** so clients fall
back to TCP immediately. Errors from the edge ("Destination IP/Port Prohibited") are
mapped to actionable messages.

**DNS relay**: two DoH upstreams (Mozilla Cloudflare and Google DNS, different
operators), 12 in-flight queries, 2 connection setups, 32 pending UDP writes, a
512-entry TTL cache (max 300 s), 256-entry in-flight coalescing with a guard that wakes
all waiters on cancel, endpoint bench/cooldown with half-open probes, 90 s connection
pooling, response validation (question echo, response bit, ≤4096 bytes, per-query ID
rewrite) and TC-bit marking for oversized UDP answers.

**IPv6**: not carried. An earlier firewall-rule approach was unreliable and was removed;
the limitation is surfaced as `Status.ipv6Unprotected` and a UI banner.

---

## 7. `foxy-api` — local control plane

`AppState` holds the engine, settings store, `ServerInner` (accounts, auth, user,
pending session token, pending captcha), `HostHooks`, latency cache, location snapshot,
quota-save throttle, `refresh_lock`, `probe_lock`, `location_refresh`, version/platform,
window flags, tray notice, and the per-process API token/host.

`new_state()` loads accounts and the cached location snapshot from disk and performs
**no network I/O** — a fresh process must paint before any resolver stall can occur.

### 7.1 Middleware

Layers are added in order so the logger is outermost and sees rejected requests too:

1. `require_local_token` — on `/api/*`, requires `x-todnet-token` (constant-time
   comparison against the per-process UUID), an exact `Host` match (anti DNS
   rebinding), and an `Origin` of exactly `http://<host>` when present (anti CSRF).
2. `log_api_request` — logs method, path, status, duration; never bodies or query
   strings (they can contain credentials).

`serve_static` serves the embedded `ui/` bundle with `no-store`, injects the token as
`<meta name="todnet-api-token" content="…">` into HTML only (case-insensitive `<head …>`
match, HTML-escaped value, skipping `<meta>` inside comments), and sets a strict CSP:

```
default-src 'self';
script-src 'self' 'unsafe-inline';
style-src 'self' 'unsafe-inline';
img-src 'self' data:;
font-src 'self' data:;
connect-src 'self';
object-src 'none';
base-uri 'none';
frame-ancestors 'none'
```

### 7.2 Concurrency controls

- `refresh_lock: tokio::sync::Mutex<()>` — single-flight FxA refresh with a
  re-validation inside the lock, so two concurrent callers share one rotated token.
- `probe_lock` — `try_lock()` held for a whole latency batch; probes are skipped while
  connected in TUN mode (otherwise the tunnel captures them and the edge answers 502).
- `location_refresh` — callers wait for an in-flight server-list fetch and receive its
  published snapshot.
- `quota_saved` — live allowance is persisted at most once a minute; the same figure
  is overlaid onto the account views so the sidebar and Home agree.

### 7.3 Transactional settings

A settings POST validates the file-logging change, persists settings **before** applying
autostart, and rolls back both file and registry if the autostart hook fails (releasing
the hook mutex before rollback to avoid deadlock).

### 7.4 Anti-exfiltration

`connect_impl()` never trusts a caller-supplied edge host: it must exactly match the
authoritative cached server-list snapshot, so a malicious page cannot make the app send
its bearer token to an attacker-controlled host.

---

## 8. HTTP API reference

All responses carry `Cache-Control: no-store`. Base URL is `http://127.0.0.1:<ephemeral>`.

| Method | Path | Purpose |
|---|---|---|
| GET | `/api/state` | Full snapshot: status, settings, user, accounts, locations + revision, `settingsError`, version, platform, `proxyOwned`, `elevated`, `maximized`, `rounded` |
| POST | `/api/login` | FxA password login; may return `needsVerification` or `needsCaptcha` |
| POST | `/api/login/captcha` | Submit the image-captcha answer and resume |
| POST | `/api/verify` | Verify the emailed 6-digit code |
| POST | `/api/verify/continue` | Retry token exchange after out-of-band verification |
| POST | `/api/logout` | Clear auth and disconnect |
| POST | `/api/accounts/switch` | Switch active account, disconnect |
| POST | `/api/accounts/remove` | Remove account and its secret; disconnect if active |
| POST | `/api/accounts/check` | Force entitlement/quota refresh for all accounts |
| POST | `/api/connect` | Connect; optional `tunMode`, `location`, `countryCode`, `cityCode` |
| POST | `/api/cancel` | Cancel an in-flight connect |
| POST | `/api/disconnect` | Tear down the tunnel |
| POST | `/api/open-url` | Open a validated http(s) URL in the system browser |
| GET / POST | `/api/settings` | Read / transactionally patch settings |
| GET | `/api/locations` | Raw location array; `?refresh=1` forces a fetch; `x-locations-revision` header |
| GET | `/api/logs` | `?since=<seq>` records from the ring |
| GET | `/api/diagnostics` | Plain-text endpoint/log/proxy report |
| POST | `/api/show` | Host hook: show the native window |
| POST | `/api/ready` | Host hook: first frame painted (window reveal) |
| POST | `/api/quit` | Host hook: exit the app |
| POST | `/api/elevate` | Host hook: relaunch elevated |
| POST | `/api/window` | Host hook: minimise/maximize/restore/drag/resize/close |
| POST | `/api/tray-notice` | Host hook: transient tray notice text |
| GET (fallback) | `/*` | Embedded UI (token injection + CSP) |

---

## 9. Frontend design

The UI is a hand-written, dependency-free ES-module SPA served from the local control
server and embedded into the binary with `rust_embed`. There is no framework, no bundler,
no npm install, and no virtual DOM. The design goal is a native-feeling shell that paints
in under two seconds, never rebuilds DOM on the 1 Hz poll, and works equally well in
English (LTR) and Persian (RTL).

### 9.1 Design principles

1. **The state is the hero.** Home is organised around one animated status orb and one
   primary action; everything else is quiet supporting detail.
2. **Patch, never rebuild.** Every view builds its DOM once and then updates stable
   nodes. Change keys (`shownExitKey`, `sparkMode`, `list.dataset.sig`, `lastSig`, …)
   gate any structural rebuild.
3. **One source of truth for backend state** (`state.js`), one place for translating
   backend state to words (`describeState.js`), one place for overlays (`overlay.js`).
4. **Capability injection.** `app.js` hands each view an `app` object with the actions it
   may call; views never import the shell and the shell never touches view internals.
5. **No unsafe markup.** `h()` only sets `textContent`; the single explicit
   `trustedHtml` channel parses through a `<template>` and is used only for the icon
   sprite output from `icons.js`.
6. **Design for direction.** Logical CSS properties everywhere; the few JS measurements
   that depend on inline-start use the element's own computed direction.
7. **Accessibility is structural**, not an afterthought: real buttons, `role=switch`,
   `aria-pressed`, focus traps, live regions, focus restore, reduced-motion support.

### 9.2 Module inventory

| Module | Imports | Exports / responsibility |
|---|---|---|
| `web/index.html` | 5 stylesheets + `js/app.js` | Shell markup: inline SVG sprite, custom title bar, rail, banner/view hosts, layer/toast hosts, live region; pre-paint theme/language/direction bootstrap |
| `web/js/api.js` | — | `ApiError`, `api`, `apiText`, `endpoints`. Token header, `no-store`, AbortController timeouts, JSON validation, revision header |
| `web/js/state.js` | `endpoints` | `subscribe`, `getState`, `getSettings`, `isOffline`, `status`, `user`, `refresh`, `setLocations`, `setSettings`, `setStatus`, `startPolling`, `stopPolling` |
| `web/js/i18n.js` | — | English `en`, Persian `fa`, `LOCALES`, `DEFAULT_LOCALE`, `setLocale`, `getLocale`, `locale`, `isRTL`, `t`, `has`, `strings` |
| `web/js/dir.js` | `isRTL` | `rtl()`, `startOffset(el, container)` — inline-start measurement for thumbs |
| `web/js/icons.js` | — | `icon(name,{size,cls,title})`, `fox()`, `escapeAttr()`. All SVGs reference sprite symbols in `index.html` |
| `web/js/describeState.js` | `t` | `STATES`, `describeState`, `preferredLocation`, `describeError`, `formatDuration`, `formatBytes`, `ltrIsolate`, `formatDate`, `countryName` |
| `web/js/motion.js` | — | `DUR`, `reducedMotion`, `easeOut`, `watchVisibility`, `tween`, `flip`, `stagger`, `springIn`, `enableSpotlight`, `viewTransition`, `themeReveal`, `announce` |
| `web/js/components/ui.js` | `icons`, `i18n`, `dir` | `h`, `button`, `iconButton`, `switchControl`, `segmented`, `segmentedSet`, `badgeHue`, `avatarColor`, `flagChip`, `signalBars`, `copyValue`, `emptyState`, `skeleton`, `ring`, `tooltip` |
| `web/js/components/overlay.js` | `icons`, `i18n`, `ui` | `openModal`, `confirmDialog`, `openPopover`, `toast`, `clearToasts`, `showBanner`, `hideBanner`, `hideBannerIf`, `refreshBanner`, `hasBanner` |
| `web/js/views/home.js` | `i18n`, `icons`, `ui`, `overlay`, `describeState` | `createHome(app)` → `{root, update, tick}` |
| `web/js/views/locations.js` | `i18n`, `icons`, `ui`, `describeState`, `motion` | `createLocations(app)` → `{root, update, onEnter, setLoading, setError, setRefreshBusy, focusSearch}` |
| `web/js/views/settings.js` | `i18n`, `icons`, `ui`, `overlay` | `createSettings(app)` → `{root, update, onEnter, flashSaved}` |
| `web/js/views/logs.js` | `i18n`, `icons`, `ui`, `overlay` | `createLogs(app)` → `{root, onEnter, onLeave, focusSearch, start, stop}` |
| `web/js/views/auth.js` | `i18n`, `icons`, `ui`, `overlay` | `openLogin`, `openCaptcha`, `openVerify` |
| `web/js/app.js` | everything above | Shell: routing, rail, primary action, all API calls, theme/locale, keyboard, native window integration, app context, boot |
| `web/tests/regressions.test.mjs` | `node:test`, `node:assert`, `node:fs`, `i18n.js` | 7 dependency-free regression guards |

Dependency shape: `api → state → app`; `i18n` is a leaf used everywhere; `dir`, `icons`,
`motion`, `describeState` are services; `ui → overlay → views → app`.

### 9.3 State store in depth (`state.js`)

- **Fields**: `current`, `previous`, `settings`, `offline`, `inFlight`, `timer`,
  `listeners: Set`, `polling`, `visibilityHandler`.
- `subscribe(fn)` registers and **immediately invokes** `fn(current, previous)` so a
  dead service before subscription still surfaces the offline banner; returns an
  unsubscribe closure.
- `apply(data)`: `previous = current`, `current = data`, keeps the last known `settings`
  if the response omits it, clears `offline`, then `emit()` with per-listener
  `try/catch` so one bad listener cannot stop the others.
- `refresh()` guards with `inFlight`; on failure sets `offline = true`, emits once and
  returns `null`. `status()` falls back to `{state:'disconnected'}`, `user()` to
  `{signedIn:false}` so views never crash on a first-frame response.
- **Optimistic mutations**: `setStatus(patch)` exists so pressing Connect shows
  "Connecting" immediately instead of a second later; `setSettings(next)` and
  `setLocations(locations, revision)` let other flows update the store without a
  round trip.
- **Polling**: `startPolling(1000)` uses chained `setTimeout` — it reschedules *after*
  the response, so a slow service cannot stack ticks; it skips while `document.hidden`
  and re-runs immediately on `visibilitychange` when the tab becomes visible.
  `stopPolling()` clears the timer and removes the listener.
- `app.js` subscribes once at boot, starts polling, paints the shell, announces the
  first frame, then awaits the initial `refresh()`.

### 9.4 Application shell in depth (`app.js`)

**Boot sequence**: read cached theme/language/direction → `setLocale` → paint theme →
`translateStatic` → wire title-bar drag/resize → subscribe to state → start polling →
route from hash → announce first frame (`/api/ready`, with a 3 s fallback gate) →
await the first `/api/state` → server settings correct the cached locale/theme if they
disagree.

**`onState(state, prev)` ordering is deliberate**: offline banner first; early return
when there is no state; locale correction from `state.settings.language`; location cache
sync by revision; active view `update(augmented(state))`; `tick()`; rail/titlebar update;
connection-outcome banners last.

**`augmented(st)`** injects device-local `favorites` and `recent` into
`st.settings`, so views see one unified state object.

**View registry**: `ensureView()` lazily creates and caches each view, appending its
hidden root to `#viewHost`. `go(name, opts)` calls `onLeave` on the outgoing view,
toggles `hidden`, calls `onEnter`, updates with the current state, sets
`document.title`, moves focus to the new `<h1 tabindex="-1">`, and silently refreshes
locations when entering that view.

**Routing**: hash routes `#/home`, `#/locations`, `#/settings`, `#/logs`.
`UNAUTHENTICATED_VIEWS = {home, locations}`; settings/logs redirect to home when signed
out; `body.is-signed-out` hides the rail.

**Keyboard**: `Ctrl/Cmd+1..4` switch views (ignored while editing a field);
`Ctrl/Cmd+F` focuses the Locations or Logs search, or navigates to Locations and
rAF-polls until the view exists.

**App context handed to views** (capabilities only):
`state`, `settings`, `onPrimary`, `connect`, `disconnect`, `cancel`, `isCancelling`,
`openLocationPicker`, `refreshLocations`, `locations`, `locationsLoaded`,
`locationsError`, `toggleFavorite`, `selectLocation`, `saveSetting`, `setTheme`,
`setLanguage`, `elevate`, `copyDiagnostics`, `openLogin`, `openAccountMenu`,
`confirmSignOut`, `fetchLogs`, `navigate`.

**Native window integration**: `?native=1` or `window.chrome.webview` enables
`body.native-shell`; `?rounded=1` or `state.rounded` adds `has-rounded-window`.
The title-bar buttons call `/api/window` with `minimize`, `toggle-maximize`, `close`;
double-click toggles maximize; a 6 px edge zone reports `resize` with an edge name;
a drag begins only after a 5 px threshold.

**Locations cache**: accepts both `{locations:[...]}` and a bare array; validates
2-letter country codes or `REC`; coerces latency; rejects all-invalid non-empty
responses; merges by host or `country|city` identity so a late response cannot erase
fresh latency values; gates state-driven sync on `x-locations-revision`.

**Favorites/recents**: `localStorage` with one-time `foxy.*` → `todnet.*` migration;
max 40 favourites / 8 recents; stripped before settings POSTs so device-local data is
never sent to the control server.

### 9.5 Rendering model

`h(tag, attrs, children)` creates real DOM nodes:
- `text` → `textContent`; `class` → `className`; `on<event>` → event listener;
- only `trustedHtml` parses markup, through a `<template>` in a dedicated helper;
- `null`/`false` children are skipped; nested arrays are flattened.

Views patch stable nodes with `setText()` (writes only on change), rebuild keyed nodes
only when a signature changes, and use `hidden` rather than remove/insert for
visibility. Logs is append-only (one line per record, trimmed at 2000); a full rebuild
happens only on filter or clear. Locations uses FLIP animation on reordered rows with a
capped stagger. Route changes use the View Transitions API with an
`is-entering-forward/back` CSS fallback. Continuous animations pause when the document
is hidden via `body.motion-paused`, and all helpers short-circuit under
`prefers-reduced-motion`.

### 9.6 Design system (`web/css/`)

**Token families** (`tokens.css`):
- surfaces: `--bg` (`#0E0C0B` warm near-black), `--surface-1/2/3`
- borders: `--border`, `--border-strong` (tuned to 3.12:1 for field edges)
- text: `--text`, `--text-2`, `--text-3`, `--text-3-strong`
- accent: `--accent` (`#FF7A3D`) family plus `--accent-strong`, soft and line variants
- charts: up orange, down blue, allowance-ring ramp
- semantics: ok / warn / danger with soft, line and strong variants
- orb: glow, lit, rim, halo tokens
- elevation: shadows, focus ring and focus halo
- avatars: 8-colour ramp
- typography: `--font` (Vazirmatn variable → Segoe UI Variable Text → system),
  `--font-mono` (Cascadia Mono); 11 → 40 px scale with explicit line heights
- spacing: `--s-1..--s-14` = 4–56 px
- radii: 6 / 10 / 14 / 20 / 999 px
- motion: 80 / 140 / 220 / 360 / 700 ms and three easings including a spring
- layout: title bar 40 px, rail 208 px (76 px compact), content max 1120 px,
  orb 208/150 px, minimum window 760×560

**Themes**: dark is `:root` with `color-scheme: dark`; `[data-theme="light"]` re-tunes
every surface, border, text, indicator and orb token with documented contrast ratios.
`@media (prefers-contrast: more)` strengthens borders and muted text in both themes;
`@media (forced-colors: active)` maps cards/dialogs to Canvas/CanvasText, active nav,
selected rows and the segmented thumb to Highlight, and redraws switches and orb
shapes. Print hides chrome.

**Responsive**: compact rail below 860 px; the Home grid changes ratio (5fr/7fr →
4fr/6fr) but stays two-column to 760 px; below 640 px height the stage shrinks orb,
type and gaps while the card stack scrolls in its own column.

**Motion**: global reduced-motion override zeroes durations; JS helpers also
short-circuit; `body.motion-paused` pauses only continuous loops (orb glow, shimmer,
spinner), never one-shot feedback. View transitions are defined for rail, titlebar and
root with forward/back variants. One-shot animations include focus-in, toast-in/out,
modal-in/out, pop-in/out, banner-in/out, draw-check, star-pop, log-in, shake, settle,
shimmer and spin.

**File split** (a deliberate convention):
| File | Contents |
|---|---|
| `fonts.css` | @font-face declarations and OFL note |
| `tokens.css` | All design tokens, both themes, responsive token overrides |
| `base.css` | Reset, app shell, rail, title bar, focus, a11y, motion overrides, view transitions |
| `components.css` | Component skins only: buttons, switches, segmented, cards, chips, inputs, tooltips, skeletons, empty states, toasts, banners, modals, popovers |
| `views.css` | Layout-only rules for each view |
| `direction.css` | Loaded last so RTL overrides win |

### 9.7 i18n and RTL

- Two complete hand-written tables (English reference, Persian); comments state the
  policy: semantic stable keys, no machine translation, technical terms (TUN, SOCKS5,
  HTTP/2/3, QUIC, DNS, DoH, IP) stay in Latin script.
- `LOCALES` maps BCP-47 tags to `{name, dir, strings}`; `setLocale()` returns whether
  the locale actually changed; `isRTL()` reads locale metadata.
- `t(key, vars)` warns on missing keys and returns the key; interpolation uses
  `replaceAll('{k}', () => String(v))` with a **replacer function** so `$&` and `$1` in
  values remain literal (guarded by a regression test).
- `index.html` sets theme, language and direction before any stylesheet loads, using
  cached `todnet.lang` / `todnet.dir`, with legacy `foxy.*` migration.
- `applyLocale(code)`: sets locale, declares the *actual* rendered language/dir, caches
  them, translates static shell attributes, pushes a fresh tray notice, closes any
  location popover, destroys and recreates every view, re-navigates with focus, re-shows
  the banner in the new language, and clears toasts.
- RTL mechanics: logical CSS properties; `dir.js::startOffset()` for nav pill and
  segmented thumbs; popover flips side; title bar ordering stays LTR; `direction.css`
  mirrors chevrons/disclosures, reverses shimmer and toast progress, forces LTR for
  email/password/number/code inputs and the log transcript (`unicode-bidi: plaintext`).
  Values that must not be reordered use `ltrIsolate()`; `formatDate` forces Gregorian
  calendar with Latin digits; `countryName('REC')` returns the localized "Recommended".

### 9.8 Component library (`ui.js`)

| Component | API | Behaviour / a11y |
|---|---|---|
| `h` | `(tag, attrs, children)` | Real DOM; `text`, `class`, `trustedHtml`, `on*`; skips null/false. No `innerHTML` in `h()` (regression-guarded) |
| `button` | `{label, variant, size, icon, loading, fixed, onClick}` | Variants primary/secondary/ghost/danger; sizes sm/md/lg; `aria-label`, `aria-busy`; disabled while loading with spinner and hidden label; fixed width prevents layout jump |
| `iconButton` | `{name, label, size, cls}` | Always `aria-label` and `title`; decorative SVG `aria-hidden` |
| `switchControl` | `{checked, label, onChange, describedBy, disabled}` | `<button role="switch">` with `aria-checked`; flips its own state on click and calls `onChange(next)`; callers revert on save failure |
| `segmented` | `{options, value, onChange, label, disabled}` | `role=group` + `aria-label`; buttons with `aria-pressed`; absolute thumb moved with `insetInlineStart: startOffset()` so RTL is correct; value stored on wrapper `_value` so it cannot go stale |
| `segmentedSet` | `(wrap, value)` | Re-syncs a segmented control after external state changes and repositions the thumb |
| `flagChip` | `(countryCode)` | 37 bundled SVG flags; unknown codes fall back to a two-letter tile with an FNV-1a-derived hue; decorative `aria-hidden` wrapper |
| `signalBars` | `(level)` | Four decorative bars with level class |
| `ring` | `{size, stroke, value}` | SVG with a unique gradient id per instance, 12 o'clock start, `_set(v)` dash offset; semantic warn/danger styling via CSS |
| `copyValue` | `(value, onError)` | LTR mono value plus always-visible copy button; swaps icon/label to "Copied" for 1400 ms |
| `emptyState` | `{icon, title, text, action}` | Centred icon/title/text with optional action |
| `skeleton` | `(cls)` | `aria-hidden` shimmer placeholder |
| `avatarColor` | `(email)` | Stable hash into the 8-colour ramp, cached |
| `tooltip` | `data-tip`, `data-tip-pos` | CSS tooltip shown on hover and focus-visible |

### 9.9 Overlay system (`overlay.js`)

- **Modal** — `role=dialog`, `aria-modal=true`, `aria-labelledby` and
  `aria-describedby`, dismiss button, background children set `inert` (except
  `#layerHost`), `has-modal` root class, a layer stack so only the topmost dialog
  handles Escape/outside click, initial focus on an explicit control or first
  primary control, 140 ms leave animation, then focus restore and `onClose`.
- **Focus trap** — wraps Tab/Shift+Tab at the ends; excludes disabled controls, SVG
  `<use href>` nodes and zero-rect elements.
- **Popover** — 8 placements with viewport clamping, `--origin` for animation,
  configurable `role`/`aria-label`, ArrowUp/Down button cycling, topmost-only Escape
  and outside click, first-button focus and focus restore on close.
- **Toast** — the host is `role=status aria-live=polite`; individual toasts are
  deliberately not live regions. Kind icon, optional action, dismiss button, hover
  pauses the timer with a 1200 ms grace, progress line; all toasts are cleared on
  language change.
- **Banner** — `role=alert`, title/text/actions/details, dismiss; **keyed
  idempotency** means a 1 Hz poll cannot rebuild it; `bannerSpec.render` re-evaluates
  localized strings on language change; `hideBannerIf(key)` removes only its own
  banner so losing the connection does not clear an unrelated warning.

### 9.10 Motion system (`motion.js`)

`reducedMotion()` gates everything. `viewTransition()` wraps DOM swaps with the native
API and reports whether a transition is running so the CSS fallback stands down.
`themeReveal()` animates the theme change from the last pointer position. `flip()` and
`stagger()` animate reordered/filtered location rows. `enableSpotlight()` adds the
pointer-following sheen on cards. `announce()` clears then writes `#liveStatus` inside a
rAF so each state transition is announced exactly once. `watchVisibility()` toggles
`body.motion-paused`.

### 9.11 Backend integration in depth

- `api.js` reads `<meta name="todnet-api-token">` and sends `X-Todnet-Token` on every
  request; `cache: 'no-store'`; AbortController timeouts composed with caller signals;
  `ApiError` carries `{status, code}`; `apiWithRevision` reads `x-locations-revision`.
- **Timeouts**: state 5 s, connect 120 s, cancel 5 s, disconnect 30 s, openURL 5 s,
  settings 10 s, locations 20 s, logs 10 s, diagnostics 10 s, login/loginCaptcha 60 s,
  verify/verifyContinue 30 s, logout 10 s, account switch/remove/check 30 s, elevate
  10 s, ready 5 s, window 5 s, tray-notice 5 s.
- **First-frame handshake**: `announceFirstFrame()` posts `/api/ready` once;
  `markUiReady()` opens the location gate with a 3 s fallback if the service cannot
  answer. All location fetching awaits `whenUiReady()`.
- `saveSetting(patch)` strips device-local favourites/recent, POSTs, applies returned
  settings, repaints the theme, and re-shows the "Saved" chip after a language rebuild.
- `describeError` maps allowance/quota, administrator/`tun-needs-admin`, h3/QUIC/UDP,
  timeout, and 502/refused/bad-gateway to localized title/text, leaving unknown errors
  honest with raw details under a disclosure.
- `connect()` immediately sets optimistic `connecting`, honours `cancelRequested` so a
  deliberate cancel never raises an error, handles coded `tun-needs-admin` with a modal
  plus warning banner, otherwise shows a localized failure and announces it.
  `cancel()` and `disconnect()` toast and refresh in `finally`.

### 9.12 Accessibility inventory

- Semantic `button` elements for all actions; `role=switch`, `role=group`,
  `role=dialog`, `role=log`, `role=alert`, `role=status`, `role=menuitemradio`.
- `aria-label` on icon-only controls and rail buttons (so they stay named in compact
  mode), `aria-expanded`/`aria-haspopup` on the account card and location chip,
  `aria-describedby` linking row descriptions and modal subtitles, `aria-busy` during
  serialized settings writes, `aria-pressed` on segmented and Follow controls.
- Focus moves to the new view heading on route change; modals/popovers trap and restore
  focus; the location picker restores anchor focus on close; language change moves focus
  to the new heading.
- Live regions: a polite `#liveStatus` for state transitions, a polite toast host, and
  an assertive banner for failures; banners are keyed so they are not re-announced.
- Reduced motion, high contrast, forced colors, visible focus ring, minimum tap sizes,
  and keyed DOM stability so focus is never lost to the 1 Hz poll.

### 9.13 CSS file map

`fonts.css` (font faces) · `tokens.css` (tokens + themes + responsive overrides) ·
`base.css` (reset, shell, rail, title bar, a11y, motion, view transitions) ·
`components.css` (component skins) · `views.css` (view layout) · `direction.css` (RTL
overrides, loaded last).

---

## 10. Screens in detail

### 10.1 Shell chrome

`index.html` defines the persistent frame:

- **Custom title bar** (`#titlebar`): a status dot + text (`#titlebarState`) on the
  left; minimise, maximise/restore, close buttons on the right. Each has an
  `aria-label`/`title` with `data-i18n-label`/`data-i18n-title`. In native shell mode
  these call `/api/window`; in a plain browser they are hidden.
- **Rail** (`aside.rail`): brand (fox mark + "Todnet"), nav with four items — Home
  (1), Locations (2), Settings (3), Logs (4) — each with an icon, localized label,
  `data-i18n-title` shortcut hint and a sliding pill behind the active item; the
  account card at the bottom (`#accountBtn`) with avatar, email and "Firefox account"
  subtitle, `aria-haspopup=dialog` and `aria-expanded`.
- **Main**: `#bannerHost` above `#viewHost`. `#layerHost` holds modals/popovers;
  `#toastHost` is the polite live region for toasts; `#liveStatus` is the `sr-only`
  assertive/polite announcer.
- **Icon sprite**: an inline `<svg><defs>` with ~30 hand-drawn 24 px symbols
  (`i-fox`, `i-home`, `i-pin`, `i-gear`, `i-doc`, `i-power`, `i-stop`,
  `i-shield-check`, `i-copy`, `i-check`, chevrons, search, refresh, x, alert, info,
  lock, bolt, star, up/down, globe, user, plus, trash, external, eye/eye-off, wifi,
  sliders, palette, and the three title-bar glyphs). Filled variants exist for active
  navigation. All use `currentColor`, 1.75 stroke, round caps.

### 10.2 Home — element by element

**Structure**: `.view#view-home > .view-inner.home-inner`, containing the top row,
the mode bar, and the grid (`.home-grid` = stage + `.home-stack`). When signed out,
`render()` replaces all of that with the sign-in view.

#### 10.2.1 Top row (`home-top`)

- `.home-badges`: the `bypass` chip (alert icon + "Some traffic bypasses the tunnel"),
  visible only when `settings.directFallback` is on.
- flexible spacer.
- `.home-pills`: `transportPill`, visible only while connected with a transport —
  mapping `h2 → "HTTP/2"`, `h3 → "HTTP/3"`, `auto → "Auto"`.
- `tilesBtn`: an icon button ("Show/Hide session details") visible only while
  connected; rotates its chevron when open.
- The row's `hidden` flag is the AND of all three children being hidden.

#### 10.2.2 Mode switcher bar (`home-mode-bar`)

A full-width bordered row with three parts: label "Tunnel mode", a `segmented` with
**System proxy** / **TUN**, and a contextual `home-mode-hint` (flex-grow, so it gets
the remaining width instead of wrapping in the pill row):

| Condition | Hint | Action |
|---|---|---|
| `tunMode && !elevated` | "TUN mode needs administrator rights." | ghost **Restart as administrator** button (`app.elevate()`) |
| connected / connecting | "Applies on the next connection." | none |
| otherwise | hidden | none |

`setMode(value)` is optimistic: it returns early if a save is in flight or the value
is unchanged, POSTs `{tunMode: value==='tun'}`, re-syncs the segmented control on
success, and on failure reverts the thumb and toasts "Could not save settings". The
hint is keyed (`modeHintKey = 'admin' | 'next' | ''`) so the 1 Hz poll never rebuilds
its button mid-click. `update()` re-syncs the switch from `state.settings.tunMode`.

#### 10.2.3 Stage and orb

- `.card.stage#stage` with `data-state = idle | busy | ok | error` from
  `describeState().tone`, an ambient mesh layer, the stage body and the actions.
- `.orb-wrap#orbWrap` contains two glow layers, an SVG ring (track circle r=104,
  state arc r=104, dashed accent ring r=112), three glyph spans (power / stop /
  shield-check) inside `.orb-core`, and a transparent full-size `orbBtn`.
- Visual states:
  - **idle**: breathing core, power glyph, quiet ambient.
  - **busy**: spinning warn arc + reverse dashed ring, stop glyph.
  - **ok**: internally lit core, shield glyph with a drawn check; the arc drops to 0.5
    opacity so it does not read as a finished progress bar.
  - **error**: danger arc and a shake animation.
- Arc offsets: connected 0, connecting/disconnecting 28 %, error 12 %, otherwise full.
- `h1#stageHeadline` (28 px, two-line clamp, Persian-safe line height) and
  `p#stageSub`. `stageExit` repeats the verified IP (and country when the address is
  not a long IPv6 literal) for narrow windows.
- Subline `tick()`: connected → "All apps are protected." + formatted elapsed time;
  connecting → "Contacting {country} · {n}s", replaced after 25 s by "Taking too long?
  Try another location."

#### 10.2.4 Primary action and location chip

- `button#primaryAction` (large, fixed width) calls `app.onPrimary()`. Its label/state
  comes from `describeState`: Connect / Cancel / Disconnect / Retry. On a terminal
  failure it becomes a quiet secondary button ("Details" → Logs, or "Accounts" →
  account menu for allowance exhaustion) and the orb is disabled.
- `button.loc-chip#locChip` shows a flag chip + localized country name (or "Auto /
  Recommended") + chevron. It is keyed to avoid rebuilds, hidden on allowance
  exhaustion, and opens the location picker popover.

#### 10.2.5 The four cards (`.home-stack`)

1. **Exit IP** — `card-label` "Exit IP" with a lock icon; `ip-value#exitIp` in mono with
   a copy button (clipboard refusal toasts); `ip-meta#exitMeta` shows country ·
   "Verified in {n} s", a skeleton while verifying, "Unavailable — the connection
   failed" on connect failure, or "Verification failed" + "The tunnel is still
   connected. The verification service did not answer." on a probe failure. Rebuilt
   only when `[ip, exitFailed, exitError, verifying]` changes.
2. **Session** — head "Session" + "{n} active"; two tabular readouts Up/Down in B/s
   with arrow icons; total line "Session total {up} up · {down} down"; a 300×34 SVG
   sparkline with per-series autoscale, `vector-effect="non-scaling-stroke"`, orange
   up / blue down; legend after 3 samples; skeleton while connected with <3 samples;
   cleared on disconnect. Rates are computed over the last 5 samples divided by real
   elapsed time and committed directly, so a background window cannot show stale data.
3. **Allowance** — 60 px gradient ring + "Allowance"; "{left} left"; "of {total} ·
   resets {date}"; warn below 20 %, danger at zero, `is-empty` when no quota. Falls
   back to "Available after connecting" / "Waiting for the tunnel". Uses the same live
   figure as the rail so the two always agree.
4. **Connection details** — a `<details>` disclosure with rotating chevron and a `<dl>`
   of Protocol / Server / DNS / Mode. DNS reads "Mozilla DoH via tunnel" in TUN mode
   and "Resolved by the server" in proxy mode. Rebuilt only on signature change.

The stack is hidden unless connected and `tilesVisible`; `.home-grid.is-single` then
centres a max-520 px stage.

#### 10.2.6 Signed-out screen

Only the sign-in view: fox mark, `h1.sr-only` "Sign in to Todnet", lede "Free 50 GB a
month, through the Firefox account you already have.", disclaimer "An independent
Windows client for Mozilla VPN. Not affiliated with Mozilla.", primary "Sign in with
Firefox", secondary "Create an account" (`accounts.firefox.com/signup`), and an
English / فارسی language segmented in the footer. The rail is hidden via
`body.is-signed-out`.

### 10.3 Locations — element by element

- **Header**: "Locations" / "Choose where your traffic appears to come from."
- **Sticky toolbar**: `input[type=search]` "Search countries" with a search icon and
  Ctrl+F hint; Escape clears the query and stops propagation, ArrowDown focuses the
  first row; an **All / Favorites / Recent** segmented; a count badge ("{n} countries");
  a large refresh icon button that disables and spins during a fetch.
- **Recommended row**: bolt badge, "Recommended", "Chosen automatically by Mozilla",
  a "Use"/"Selected" action; always first.
- **Country rows**: one per country, with multiple edges collapsed into a row showing
  "{n} servers" and keeping the fastest. Each row has a flag chip, localized country
  name, a subtitle combining a latency band ("under 10 ms" or a value rounded to
  10 ms, wrapped in `ltrIsolate`) and the edge count, and `signalBars` relative to the
  fastest measured location. The selected row has a drawn check and `aria-pressed=true`.
  The favourite star is a **sibling** button with its own label ("Add {country} to
  favorites" / "Remove {country} from favorites") and a pop animation. Clicking a row
  calls `selectLocation`, clearing `cityCode` when several edges exist so the engine
  picks the best.
- **Grouping**: a hardcoded region map for 37 country codes and an order
  Europe → North America → Asia → South America → Oceania → Africa → Other; headings
  use translated region keys; rows sort by *displayed* localized name. The Recent
  filter deliberately drops region headings and keeps recency order.
- **States**: loading (9 skeletons + sr-only "Loading locations…"), error ("Could not
  load locations" / "Check your connection and try again." + Retry), empty ("No
  locations yet" + Retry), no results, no favourites, ready. `setError(false)` recovers
  to ready/empty instead of flashing the error. Refresh errors toast without replacing
  an existing list; a fetch that failed before the view existed still shows the error.
- **Keyboard**: roving arrow navigation computes the nearest row geometrically in the
  requested direction, with a horizontal penalty for vertical moves; FLIP animates
  reordered rows with capped stagger.

### 10.4 Settings — element by element

A max-860 px column. Header: "Settings" / "Connection, Windows integration and
appearance." The row helper links each description to its control with
`aria-describedby`, shows a keyed "Saved" chip per row, and one polite live region for
the whole view. Writes are serialized with `aria-busy` on the view and CSS pointer
suppression; failed switch writes revert the control.

| Group | Rows / controls | Notes |
|---|---|---|
| **Connection** (wifi icon) | Transport (Auto/HTTP/2/HTTP/3), Verify exit IP, Connect on launch, Direct fallback, Kill switch | Direct fallback is flagged `warn`: "That traffic leaves your ISP connection unprotected." Kill switch explains that TUN stays up but stops forwarding. The proxy/TUN switcher was moved to Home |
| **Bypass domains** (globe icon) | Description + wildcard hint + TUN HTTPS note; removable domain rows; text input + Add | Enter submits; validation for empty, >100 domains, >200 chars, invalid pattern, duplicate; focus returns to the next remove button after deletion |
| **Windows integration** (sliders icon) | Set Windows system proxy, Launch at startup, Start minimized | System proxy disabled in TUN mode with "Not used while TUN mode is selected." |
| **Appearance** (palette icon) | Theme (System/Light/Dark), Language (English/فارسی) | Theme uses a circular reveal from the last pointer position; language names are endonyms |
| **Advanced** (bolt icon) | SOCKS5 port, HTTP proxy port, Save logs to file, Verbose logs | Collapsed and `inert` by default; ports 1–65535 and must differ; blur/Enter commits, Escape reverts; hints "Disconnect before changing this." and "Port {port} was taken; the proxy is listening on {actual}." Verbose logs warn that target hostnames are logged |
| **Account** (user icon) | Signed-out prompt or email + "Your session is stored on this device." + tier / "{n} accounts saved…", Add account, Sign out | Sign-out confirmation warns that the tunnel will close |
| **About / diagnostics** | Version + platform line, About button, Copy diagnostics | About modal carries the Mozilla non-affiliation disclaimer; Copy diagnostics toasts success/failure |

### 10.5 Logs — element by element

The root is `dir="ltr"` because the transcript is technical; the header uses
`dir="auto"`.

- **Toolbar**: level segmented (All / Info / Debug / Warn / Error), search "Filter log
  lines", Follow toggle with `aria-pressed`, icon buttons Copy and Diagnostics, ghost
  Clear. Grouped in `.logs-actions` so Persian labels never orphan the last action.
- **Panel**: `role="log"`, `aria-label="Logs"`, `tabindex=0`; sticky "Jump to latest"
  button re-enables follow and updates its pressed state.
- **Data**: polls `/api/logs?since={seq}` every 1500 ms only while the view is active;
  `onLeave` stops the poll. Malformed records are filtered with a console warning
  rather than killing the stream; a failure shows "Could not reach the log service.
  Retrying automatically."
- **Lines**: `HH:MM:SS LEVEL message` in mono with level colours; search matches level,
  message and formatted time. Scrolling away from the bottom turns Follow off; being
  more than 64 px away reveals the jump button.
- **Clear/Undo**: clear stashes the lines and offers an Undo toast that merges the
  stash back with records that arrived after the clear.
- **Empty states**: "No activity yet" vs "No matching lines".

### 10.6 Auth dialogs

- **Sign-in**: title "Sign in with Firefox" (or "Add another account"), fox icon,
  email (`autocomplete=username`), password with a show/hide eye button (`aria-pressed`,
  label toggles), an `role=alert` error line, full-width "Sign in", and links
  "Forgot password?" (`accounts.firefox.com/reset_password`) and "Create an account".
  Client validation for missing fields and email shape precedes the API call;
  `needsVerification` / `needsCaptcha` responses open the matching sheet.
- **Captcha**: "Confirm it is you" / "Firefox's security check asks you to read an
  image."; the image `src` is constrained to `data:image/…`, alt describes it, answer
  field with `autocapitalize=off`; a wrong answer rotates the image and clears the
  field.
- **Verification**: "Confirm your sign-in"; six one-digit boxes with digits-only
  filtering, auto-advance, Backspace/arrow navigation and paste distribution; buttons
  "I clicked the link in the email" (`/api/verify/continue`) and "Confirm". Errors
  clear the boxes and refocus the first.

### 10.7 Account menu and confirmations

The account menu is a **modal**, not a flyout — the 208 px rail had no room for a
300 px panel without covering Home. It lists accounts with avatar, email, "Subscribed"
or "{left} of {total} left", an active check, `role=menuitemradio`/`aria-checked`, and a
per-account remove button when more than one account exists. Actions: Add account, Sign
out. Selecting a row switches accounts, refreshes, re-renders and toasts "Now using
{email}". `aria-expanded` on the rail card stays in sync. Removal and sign-out use
confirmation dialogs that warn about losing access / closing the tunnel.

### 10.8 TUN dialog and location picker

- **TUN dialog** — "TUN mode needs administrator rights", with "Restart as
  administrator", "Switch to system proxy mode", "Not now"; raised both from the mode
  switcher flow and from the coded `tun-needs-admin` connect error.
- **Location picker** — a popover beside the chip (`right-start` LTR, `left-start`
  RTL): up to 3 favourites then 3 recents tagged Favorite/Recent with a check on the
  selected country, a "Recommended / Fastest available" row, and a "Locations" row
  with a chevron. `aria-haspopup=dialog` and `aria-expanded` are set on the chip and
  restored on close.

### 10.9 Banners, toasts and notices — UI behaviour

| Key | Kind | Title / text | Recovery |
|---|---|---|---|
| `offline` | warn | "Cannot reach the Todnet background service" | removed only by `hideBannerIf('offline')` |
| `blocked` | warn | Kill switch title + "Traffic is blocked by the kill switch. Reconnect or disconnect to restore access." | Reconnect / Disconnect |
| `ipv6-unprotected` | warn | "IPv6 traffic is not carried by the tunnel…" | informational |
| `<error code>` | error | Localized title/text; raw details under "Details" | code-specific: allowance → Accounts/Settings; TUN → Restart elevated / Use system proxy; quic → Retry / Transport; default → Retry / Choose another location |

Failure banners carry a `render` spec so a language change re-translates them in place;
keyed idempotency prevents the 1 Hz poll from re-announcing them. Toasts are transient,
hover-pausable, and cleared on language change. The tray notice text is handed to the
native shell through `/api/tray-notice`.

### 10.10 Interaction inventory

| Gesture | Result |
|---|---|
| Click orb or primary button | Connect / Cancel / Disconnect / Retry (state-dependent) |
| Click location chip | Open location picker popover |
| Click location row | Select that country (clears stale city when multiple edges) |
| Click star | Toggle favourite (localStorage) |
| Search + ArrowDown / Escape | Focus first row / clear query |
| Arrow keys in Locations | Roving focus to nearest row geometrically |
| Segmented control click | Optimistic value change; revert on failed save |
| Switch click | Optimistic ARIA flip; revert on failed save |
| Port input blur/Enter / Escape | Commit / revert |
| Tiles chevron | Show/hide session cards |
| `Ctrl/Cmd+1..4` | Switch view |
| `Ctrl/Cmd+F` | Focus Locations/Logs search |
| Title-bar drag / double-click / edge hover | Move / toggle maximize / resize |
| Modal Escape / outside click / Tab | Close topmost only / focus trap |
| Language change | Rebuild all views, re-navigate with focus, re-show banner, clear toasts |

### 10.11 Visual state mapping

| Backend state | Orb | Headline | Primary | Cards |
|---|---|---|---|---|
| disconnected (signed in) | idle, power glyph | "Disconnected" | Connect | hidden |
| connecting | busy, spinning arc, stop glyph | "Connecting…" | Cancel | hidden |
| connected | ok, lit core, shield | "Connected" | Disconnect | shown; live IP/session/quota |
| disconnecting | busy | "Disconnecting…" | Disconnect (busy) | fading |
| error | error arc + shake | localized failure | quiet "Details"/"Accounts" | hidden; failure banner |
| blocked (kill switch) | error | "Traffic is blocked" | Disconnect/Reconnect | warning banner |

---

## 11. Windows shell

### 11.1 Startup

`#[tokio::main(flavor="multi_thread")]`; release builds use `windows_subsystem="windows"`
(no console). Order: DPI awareness v2 → arg scan → headless branch → single-instance
mutex → settings + logging → crash recovery (stale TUN rules, proxy restore) → autostart
refresh → Engine/HostHooks/AppState → `serve(state, 0)` → port file → auto-connect → URL
→ tao event loop on a blocking thread. On exit the server is aborted, port/token files
removed, and errors shown in a message box.

Modes: `--headless` (control server only, own quit hook, stdout log sink), `--minimized`,
`--verbose`, `--wait-instance` (used by elevated relaunch).

### 11.2 Single instance and identity

A named mutex `Local\Todnet.SingleInstance.9f2c`. If it is held, the second copy reads
the port and token files and POSTs `/api/show` with the token using a `.no_proxy()`
client, then validates the peer with an authenticated `/api/state` round trip before
claiming another instance is running.

### 11.3 Window, WebView2 and title bar

A borderless, initially hidden 1000×720 window (min 760×560); Windows 11 rounded
corners via `DwmSetWindowAttribute`. WebView2 availability is checked in four registry
locations before creation; missing runtime produces a clear error instead of an app that
never appears. The user-data folder is redirected to `%APPDATA%\Todnet\webview2`; the
WebView background matches the theme to avoid a flash; devtools are debug-only.

The page posts `/api/ready` on first frame, which reveals the window; page-load-finished
and a 3 s timer are fallbacks. Drag/resize are reported by the page through `/api/window`
and forwarded to the HWND thread via a tao user event; a maximized window is restored
under the cursor before a drag; a 5 px threshold prevents accidental drags.

### 11.4 Tray, autostart, elevation, shutdown

`tray-icon` + `muda`: Open Todnet, dynamic Connect/Disconnect, Quit. The icon changes
when connected; notices from `/api/tray-notice` appear as a 6-second tooltip (tray-icon
has no balloon API). Autostart writes/deletes the HKCU Run value `Todnet` with
`"<exe>" --minimized`, matching the installer; legacy names are removed. `/api/elevate`
checks current elevation, then relaunches with `ShellExecuteW("runas", "-wait-instance")`.
Shutdown uses a `QUIT_REQUESTED` atomic, an 8 s disconnect timeout, conditional file
cleanup and `process::exit(0)`; the event loop polls at 150 ms and a watchdog posts
`WM_CANCELMODE` so a mid-drag quit still ends.

---

## 12. Android shell

- A `NativeActivity` with `android:hasCode="false"` and no Kotlin/Java; data directory
  comes from `Activity.getFilesDir()/todnet` via JNI.
- A multi-thread Tokio runtime is built first; setup (settings, logging, panic hook,
  Engine, hooks, AppState, `serve(state, 0)`, `maybe_auto_connect`) happens inside one
  `block_on`, returning the engine and server handle.
- The main thread then pumps `app.poll_events(100 ms, …)`: `Destroy` ends the loop,
  Pause/Resume are logged (tunnel keeps running in the background), and input events are
  drained so the looper does not wake continuously.
- After destroy, `rt.block_on` disconnects the engine and aborts the server.
- The UI is opened with `ACTION_VIEW` + `FLAG_ACTIVITY_NEW_TASK` via JNI (Chrome exempts
  localhost from cleartext policy); failure is best-effort and the URL is logged.
- Limitations: no `VpnService` TUN, no embedded WebView — proxy mode only.

---

## 13. Security model

| Layer | Mechanism |
|---|---|
| Local API | loopback bind + per-process random token, constant-time checked on every `/api/*` |
| Browser attacks | exact `Host` check (anti DNS rebinding), exact `Origin` check (anti CSRF), strict CSP, `no-store` |
| Token delivery | injected into served HTML only, never in static JS; static files never contain a token |
| Credentials | DPAPI on Windows / `0700`/`0600` elsewhere; never in `accounts.json`; one-time migration; crash-safe writes; redacting `Debug` everywhere |
| Refresh safety | single-flight refresh; rotated tokens shared; live session token updated on renewal |
| Control plane | `.no_proxy()` so FxA/Guardian never enter the tunnel; in-process roots; endpoint overrides loopback-only |
| Kill switch | mutually exclusive with direct fallback in settings, API and engine; blocked dialer refuses non-bypass direct traffic; TUN adapter/routes retained while forwarding is drained; competing default routes suppressed |
| Destination safety | private/reserved/local addresses refused locally (including IPv4-mapped, 6to4, Teredo); direct dials reject names resolving to private IPs; userinfo and port 0 rejected; edge hosts must match the authoritative list |
| Resource bounds | 128 concurrent CONNECTs with owned permits, bounded HTTP proxy parsing, 2000-record log ring, 4096 throttled keys, bounded DoH cache/coalescing |
| Failure safety | generation + pointer checks on every async completion, explicit aborts and `JoinSet` drains, `Drop` fallbacks, panic hook before `panic=abort`, crash recovery at startup |

**Honest gap**: IPv6 is not carried by the TUN adapter, and the OS-level IPv6 block was
removed because Windows Firewall rejected the rule on real machines. The limitation is
surfaced as `Status.ipv6Unprotected` and a persistent UI banner.

---

## 14. Persistence and data files

All under `%APPDATA%\Todnet\` (Windows) or `<filesDir>/todnet` (Android):

| File | Content |
|---|---|
| `settings.json` | Preferences (token-free), Go-compatible field names |
| `accounts.json` | Account metadata with **blank** token fields |
| `secrets/<hex-email>.bin` | DPAPI-encrypted access/refresh tokens |
| `locations.json` | Last server-list snapshot for warm startup |
| `app.log`, `app.log.old` | Ring/structured log, 8 MiB rotation |
| `proxy-restore.json` | Crash-safe snapshot of prior system-proxy settings |
| `port` | Ephemeral control-server address |
| `api-token` | Per-process token for the single-instance `/api/show` flow |
| `webview2\` | WebView2 user data (Windows) |

---

## 15. Build, release and CI

### 15.1 Workspace and profile

Six members; `default-members` excludes Android. Shared dependency versions are defined
once in `[workspace.dependencies]`. Release profile: `opt-level=3`, `lto=true`,
`codegen-units=1`, `strip=true`, `panic="abort"`. Windows `build.rs` embeds the icon and
VERSIONINFO (company/product/version/original filename) — a resource-less binary is
exactly the shape AV heuristics distrust; a missing `rc.exe` emits a loud cargo warning.
`foxy-api/build.rs` declares `rerun-if-changed=../../ui` so `rust-embed` cannot ship a
stale UI.

### 15.2 Windows release (`tools/build-release.ps1`)

Version comes from `Cargo.toml`; an explicit mismatched `-Version` is a hard error.
Builds release exe, **requires** a signing certificate (`-CertificatePath`, password from
`-CertificatePassword` or `TODNET_CERT_PASSWORD`), signed with SHA-256 + timestamp; the
`-AllowUnsigned` escape hatch is for local development only and prints a loud warning.
Packages a zip (exe + README), runs Inno Setup (with a WebView2 prerequisite check and
the same autostart command), signs the installer, and writes a BOM-free `SHA256SUMS.txt`
covering only this release's artifacts.

### 15.3 Android release (`tools/build-apk.ps1`)

Requires `ANDROID_HOME`, JDK 17+ and a **release keystore** (debug fallback removed).
`versionCode = major*1000 + minor*10 + patch`. Per-ABI clang wrapper mapping for
`arm64-v8a`, `armeabi-v7a`, `x86_64`; builds the `.so`, generates the manifest, `aapt2
link`, injects the library, `zipalign`, `apksigner sign`, then `apksigner verify` and
`zipalign -c`.

### 15.4 Verification scripts

- `smoke-test.ps1` — starts `Todnet.exe --headless`, waits for port/token, checks
  `/api/state`, POSTs `/api/quit`, requires clean exit.
- `verify-killswitch.ps1` — elevated manual test: adapter exists, owns `0.0.0.0/0`, no
  HTTP data response to `1.1.1.1:443` while blocked, and `/api/state` reports
  `status.blocked = true`. A plain TCP handshake is insufficient because the userspace
  TUN stack can complete it locally.

### 15.5 CI

`.github/workflows/ci.yml` triggers on all pushes and PRs with five jobs: **rust**
(fmt, clippy `-D warnings`, workspace tests on Windows), **web** (Node 20, regression
tests), **smoke** (headless control-plane round trip), **audit** (`cargo audit`), and a
tag-gated **release** job that decodes the certificate from secrets, builds with signing
(no `-AllowUnsigned`), smoke-tests the signed exe and uploads the signed artifacts with
checksums.

---

## 16. Testing

- **67 Rust tests, 0 ignored**, across 18 `#[cfg(test)]` modules:
  - `foxy-core` — token encryption/reload, legacy migration, secret failure injection
    (old secret survives), atomic replacement, legacy/partial settings merge, kill-switch
    exclusivity, log rotation/flush/disable, panic hook, status type semantics.
  - `foxy-auth` — loopback-only endpoint overrides, Fastly init parsing and PoW solving,
    JWT temporal claims and subject validation.
  - `foxy-net` — IPv4-first addressing, bypass matching and authority parsing, extensive
    HTTP-proxy framing/header tests, latency parsing and fastest pick, MAsQUE capacity and
    pass renewal, counted copies, DNS coalescing/cancellation, ICMP packet validity,
    adapter/gateway discovery.
  - `foxy-api` — token injection (attributes + escaping + not in static files), token
    required, foreign Origin/rebound Host rejected, settings patch validation, window
    action validation, raw-array locations, stale-city fallback, edge allow-listing,
    TUN error code, live allowance overlay, concurrent refresh sharing one rotation.
- **6 web tests, 0 skipped** (`web/tests/regressions.test.mjs`, Node built-in runner):
  interpolation, locale change reporting, `$`-sequence preservation, `applyLocale`
  return value, keyed blocked banner, and the trusted-only markup channel.
- **Script-level**: headless smoke and elevated kill-switch verification (Section 15.4).

---

## 17. Design decisions and rationale

| Decision | Why |
|---|---|
| One shared core, two thin shells | All networking/auth/UI logic is written once; platform code stays in `HostHooks` and small shell crates. |
| No web framework or bundler | The UI is a handful of modules embedded with `rust_embed`; no build step, no dependency tree, instant cold paint. |
| Loopback control plane + injected token | The WebView/browser needs a private API without OS IPC; a token only the served page can read plus Origin/Host checks stops other origins and DNS rebinding. |
| Token injected into HTML, not a route | A `/api/token` endpoint would be readable by any local process; putting it in the HTML relies on same-origin policy. |
| DPAPI / `0600` instead of a JSON token field | `accounts.json` is rewritten on every quota refresh and was readable by any same-user process. |
| `panic = "abort"` + panic hook | Smaller/faster release binary; the hook writes the panic to the log before abort because there is no unwind. |
| In-process webpki roots | The Windows platform verifier added ~10 s and stalled unrelated local requests during CRL/OCSP checks. |
| IPv4-first dials | A blackholed IPv6 route otherwise costs a 21 s TCP timeout before IPv4 is tried. |
| `block_in_place` for `netsh`/`route` | Elevated subprocess waits could otherwise stall Tokio workers and proxy traffic. |
| Fail-closed kill switch | A "connected" label while traffic leaks is worse than a blocked state; the adapter is kept alive with no forwarding. |
| Honest IPv6 banner | The firewall rule was rejected by real Windows Firewall engines; pretending to block IPv6 would be worse than documenting the gap. |
| Skip latency probes while TUN is connected | The tunnel captured them and the edge answered 502 — wrong measurements and log spam. "Tunnel mode" moved to Home because it is a pre-connect decision. |
| Keyed banners / signature caches | The 1 Hz poll must not rebuild DOM, steal focus, or re-announce to screen readers. |
| Transactional autostart | A settings write that succeeded but a registry write that failed used to leave the UI and OS out of sync. |
| Mandatory signing in release script | Accidental unsigned/debug-signed publication is a trust and malware-heuristic risk. |

---

## 18. Known limitations and remaining work

**Documented limitations**

- HTTP/3 (QUIC) is not implemented; `transport = "h3"` returns a clear error and `auto`
  uses HTTP/2.
- Fastly image captchas cannot be solved in process; the user reads the image in the UI.
- Windows TUN requires administrator rights and carries **TCP + DNS only**; other UDP is
  refused with ICMP so clients fall back to TCP.
- IPv6 is not carried by TUN; the OS-level block was removed and the gap is surfaced in
  the UI.
- Android has no `VpnService` TUN and no embedded WebView; the APK is proxy mode and
  opens the UI in the system browser.

**Open Phase 6 work** (all eight items unchecked in `ROADMAP.md`)

1. Proxy-mode Windows firewall kill switch (block outbound except loopback + edge).
2. Android `VpnService` and embedded WebView UI.
3. Per-flow routing diagnostics in `/api/state` with a UI detail panel.
4. Configurable DoH endpoints and exit-verification URL; periodic re-resolution of
   pinned bypass IPs.
5. Selective UDP relay / QUIC support.
6. Runtime API-token rotation, scoped read-only tokens, rate-limited `/api/metrics`.
7. UX polish: persist Home tiles, "last refreshed", shortcut help, single-column narrow
   layout, trimmed logs, verification-code resend feedback.
8. ETag server-list caching with stale-on-error and snapshot age; pluggable challenge
   solver; `PendingCaptcha` expiry.

**Explicitly deferred hardening**: OS keyring and `zeroize`, PAT out of the query string,
bounded backoff/jitter in the challenge solver, registry I/O off the executor, buffered
log writes, a heavy multi-client stress suite, and WFP-level IPv6 blocking.

**Current artifacts**: `dist/` holds a local unsigned development build (built with
`-AllowUnsigned`), version `1.0.0`, with consistent checksums. It must not be published;
CI tag builds are the signed release path. No Android APK is present.

---

## 19. Quick reference

**Commands**

```powershell
# Checks
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --exclude todnet-android
node --test ui/tests/*.test.mjs
powershell -ExecutionPolicy Bypass -File tools/smoke-test.ps1

# Local unsigned dev build
powershell -ExecutionPolicy Bypass -File tools/build-release.ps1 -AllowUnsigned

# Signed release (CI or with your certificate)
powershell -ExecutionPolicy Bypass -File tools/build-release.ps1 -CertificatePath cert.pfx
```

**Key files**

| Concern | File |
|---|---|
| Workspace / profile | `Cargo.toml` |
| Settings / accounts / secrets | `crates/foxy-core/src/{settings,accounts,secrets}.rs` |
| Logging + panic hook | `crates/foxy-core/src/log.rs` |
| Auth flows | `crates/foxy-auth/src/{fxa,fastly,guardian,serverlist}.rs` |
| Engine / transport | `crates/foxy-net/src/{engine,masque}.rs` |
| Local proxies | `crates/foxy-net/src/{socks5,httpproxy}.rs` |
| TUN / DNS / routing | `crates/foxy-net/src/tun/{mod,dns,netcfg,icmp}.rs` |
| Control server | `crates/foxy-api/src/server.rs` |
| Embedded assets | `crates/foxy-api/src/static_files.rs` |
| UI shell / routing | `web/js/app.js` |
| UI state | `web/js/state.js` |
| UI screens | `web/js/views/*.js` |
| UI components | `web/js/components/{ui,overlay}.js` |
| Design tokens | `web/css/tokens.css` |
| Windows shell | `apps/windows/src/{main,win32,tray}.rs` |
| Android shell | `apps/android/src/lib.rs` |
| CI | `../.github/workflows/ci.yml` |

---

*This document describes the code as of version 1.0.0 with ROADMAP Phases 0–5 and 7
complete. When design changes are made, update this file together with `README.md` and
`ROADMAP.md` so the three stay consistent.*

---

## 20. Redesign status (Ember at dusk)

Sections 9–10 describe the v1.0.0 UI. `TODNET_REDESIGN_BRIEF.md` is now the source of
truth for the target UI. Work completed so far:

- **Phase 0:** baseline screenshots in `docs/design/baseline/`, findings in
  `docs/design/AUDIT.md`, deviations in `docs/design/DECISIONS.md`.
- **Phase 1:** new font set (Geist / Bricolage Grotesque / Geist Mono, self-hosted),
  full token replacement in `tokens.css` with measured contrast ratios, glass title
  bar with centred status pill, 46×44 window controls, ember-tinted sliding nav pill,
  gradient pill buttons, springy switches, 44 px inputs, display typography.
- **Phase 2 (partial):** glass modals/popovers, glass pill toasts, severity-edged
  banners, component gallery at `web/dev/components.html`.
- **Phase 3 (partial):** title bar and navigation rail restyled.
- **Phase 4 (partial):** Home Stage as a rounded dusk panel with grain; layered orb
  with contracting rings and sonar pulses; ember→mint state colours; display-font
  headline with plain-language copy ("Not protected" / "You're protected");
  mode switcher moved into the Stage; route pill and Protection checklist added.

- **Phase 5 (partial):** Locations quick picks (Recommended / Fastest now / Last
  used), a By region / Fastest first / A–Z sort control, 56 px rows and latency
  tones (mint/neutral/amber with the number always visible).
- **Phase 6 (partial):** Settings search that filters rows and hides empty groups,
  and three visual theme preview cards replacing the text segmented control.

- **Phase 7 (partial):** Logs level chips with live counts, "Updated HH:MM:SS"
  indicator and 13 px mono transcript.
- **Phase 8 (partial):** device-local session history (`web/js/history.js`,
  `todnet.history`, captured on connect→disconnect, shown as a Recent sessions
  strip on disconnected Home); three-step first-run onboarding
  (`web/js/onboarding.js`, `todnet.onboarded`, replayable from Settings → About).

- **Phase 9 (hardening):** single-column layout below 760 px (rail becomes a bottom
  tab bar, Home stacks stage then cards); reduced-motion keeps transitions at
  120 ms and removes blur, with an explicit `.reduce-effects` escape hatch;
  forced-colors support extended to all new elements; performance budget and
  measurement procedure recorded in `docs/design/PERF.md`. A user-facing
  System / Full / Reduced motion preference now maps to the same JS short-circuit
  and a `:root.motion-reduced` CSS mirror; high-contrast mode removes grain and
  glass transparency; forced-colors keeps every new control, focus ring and
  status chip visible. Regression tests assert both locale tables are complete,
  CSS uses logical directional properties, storage keys stay in the `todnet.`
  namespace, and the accessibility media fallbacks remain present.

- **Final visual polish:** connect choreography (white-hot flash, shockwave ring,
  drawn check), area sparkline with smooth Catmull-Rom path, gradient fill and a
  pointer scrubber showing exact rates, account modal cards, and the trusted-markup
  channel used for all SVG path markup.
- **Settings:** sticky section index with scroll-spy and smooth jump links.
- **Deferred:** the Locations dot-matrix world map (recorded as D-07 in
  `docs/design/DECISIONS.md`).

Still outstanding: Locations world map, the full screenshot matrix at all DPI/width
combinations, real DevTools performance measurements recorded in `PERF.md`, and the
brief's final docs alignment. See the brief §13 for the full phase plan.
