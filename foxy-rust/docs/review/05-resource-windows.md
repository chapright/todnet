# Todnet — Resource Performance Review 05 (Windows lens)

**Scope:** shared Rust core (`tod-net` engine/MASQUE/stats/TUN/DNS/latency,
`tod-api` poll paths, `tod-core` log/settings) and the Windows shell
(tao/wry/WebView2, tray, `win32.rs`, startup), judged from the Windows user's
perspective. Resource cost only (CPU/GPU/RAM/battery/startup/size);
throughput fixes are 03/04's (SPD-W/SPD-A), reliability 01/02's
(REL-W/REL-A), visual quality is 11's. Built on `00-architecture-map.md`,
`01-reliability-windows.md`, `02-reliability-android.md`,
`03-speed-windows.md`, `04-speed-android.md`; prior claims re-verified
against the working tree, not inherited. Review-only; the only write is
this report.

**Files reviewed:** `ui/js/flagbg.js` (full), `ui/js/app.js` (poll/render
paths: 1 s state poll, session timer, logs poll, `setText`/signature gates),
`ui/app.css` (animation/backdrop-filter greps + flag sections),
`crates/tod-api/src/server.rs` (`handle_state`, quota note, `new_state`,
locations load/refresh, `maybe_auto_connect`),
`crates/tod-net/src/engine.rs` (`status`/quota, renewal loop, network
watcher, egress counters), `masque.rs` (H2 windows, keepalive,
`TunnelConn`), `stats.rs` (full), `tun/mod.rs` (device, `forward_loop`,
`handle_tcp`/`splice`, `DestPins`), `tun/dns.rs` (constants, `handle`),
`latency.rs` (full), `process_bypass.rs` (full),
`socks5.rs`/`httpproxy.rs` (accept/copy paths),
`crates/tod-core/src/log.rs` (full), `settings.rs` (`Store::get`),
`apps/windows/src/main.rs` (full), `win32.rs` (startup, traywatch, event
loop, quit threads), `tray.rs` (full), workspace `Cargo.toml`,
`installer/Todnet.iss` (WebView2 section).

**Skipped + reason:** `ipstack` crate internals (external dependency —
assessed from config/call sites only, as in 03/04); WebView2/Chromium
runtime internals (black box — recipes given instead); Android hosts except
shared code; binary/icon/font contents; `Cargo.lock`.

**Measured (read-only, this review):**
- File sizes: `target/release/Todnet.exe` 9,133,568 B (8.71 MB, built
  2026-12-22); `dist/Todnet.exe` 8.59 MB (older copy);
  `dist/Todnet-1.3.17-windows-x64.zip` 4.36 MB containing the exe at
  8,919.5 KB uncompressed. `ui/` totals 0.62 MB (45 files): flags 0.21 MB
  (34 files), Vazirmatn font 108.5 KB. Embedded `wintun_amd64.dll`
  417.5 KB (inside the exe, not a sidecar file).
- WebView2 profile on this host: `%LOCALAPPDATA%\Todnet` 41.41 MB / 400
  files; `%APPDATA%\Todnet` 65.42 MB / 1,943 files (see RES-W-06).
- `%APPDATA%\Todnet\app.log`: 17,293 lines, 2,284,618 B. Startup stamps
  (redaction-safe, this host): one launch `starting → control listening`
  ≈257 ms, `→ native window and WebView2 host ready` a further ≈434 ms
  (≈0.7 s total); another launch ≈238 ms end-to-end for the same two
  stamps. `loaded 33 locations in … ms` samples: 269–285 ms (n=3 last).
- Code-derived arithmetic is labelled as such (dot counts, copies/MB).
  Nothing below invents a CPU/RSS/battery number.

**Explicitly not measured (recipe given per finding):** idle/connected CPU
or GPU % in Task Manager/WPA, peak RSS, battery drain rate, and cold-start
time on a laptop or AV-loaded machine. The GUI was **not** launched:
`--headless` runs recovery (`main.rs:258-264` — `recover_block_rules` +
`SystemProxy::recover`) with the REL-W-04 side effects, so even a
"headless briefly" run was correctly avoided. All numbers above are from
this Windows **dev host**; they do not transfer to a low-power laptop
without re-measurement.

---

## Timer / poll inventory (Windows; shared core marked both)

| Interval | Location | Cost class / notes |
|---|---|---|
| 33 ms rAF cap (30 fps) | `ui/js/flagbg.js:16,310-327` (`FRAME_MS`, `frameTick`) | **Moderate–continuous when connected+visible** — see RES-W-01. Stops when hidden (`document.hidden`, :312), reduced-motion (:340-352), or no layers. |
| 500 ms thread sleep | `apps/windows/src/win32.rs:1052-1069` (traywatch) | Small, **always** (even hidden/disconnected): `engine.status()` clone 2×/s. RES-W-05. |
| 1 s JS interval | `ui/js/app.js:2059` (`refreshState`) | Small work, real wakeups — RES-W-02. Guarded by `document.hidden` + `pollInFlight` (:344-349). |
| 1 s JS interval | `ui/js/app.js:1198-1203` (session elapsed) | Negligible work (`setText` gated, :114-116); second independent 1 Hz wake in renderer. |
| 1.5 s JS interval | `ui/js/app.js:1769-1770` (logs view poll) | Only while Logs view entered; cleared on leave. OK. |
| 1.1–1.2 s CSS `pulse` | `ui/app.css:294,487,1118-1121` | Opacity-only, only in `busy` (connecting) tones. Negligible. |
| 2.4 s JS timeout | `ui/js/app.js:131-134` (toast dismiss) | Transient. Negligible. |
| 30 s H2 PING | `crates/tod-net/src/masque.rs:687` (`interval`, `MissedTickBehavior::Skip`) | Negligible bandwidth/wakeup; 25 s timeout (:684). Agree with SPD-W Checked-OK. |
| 30 s/10 s TCP keepalive | `masque.rs:420-422` (edge socket) | Kernel-level, negligible. |
| 30 s TUN heartbeat | `tun/mod.rs:1284` (`ticker`) | Negligible: snapshot + reap + ≤2 log lines only if counters changed (:1320-1340). |
| ≤300 s renewal sleep slices | `engine.rs:2347` (`remaining.min(300s)`) | Negligible; wakes at expiry−120 s normally. Retry = 30 s only while failing (REL-W-10). |
| 15 min locations staleness check | `server.rs:2123` | **On-request check, no timer.** Negligible. |
| 300 s latency TTL | `latency.rs:12` | No periodic reaper; evict-on-access (:44-64). Probes only after refresh (`server.rs:2161`). |
| 90 s DoH pooled-conn idle | `tun/dns.rs:56` (`DNS_IDLE_TIMEOUT`) | Checked lazily on lease; no reaper task seen. Negligible. |
| 250 ms rebuild-pause poll | `engine.rs:2052` | Only while `network_available==false`; on Windows that flag is never cleared (REL-W-02), so inert here. |
| 1.2 s→8 s rebuild backoff | `engine.rs:705-708,2058` | Transient (failure only). Negligible steady-state. |
| 300 ms / 50 ms proc-table freshness | `process_bypass.rs:121-122` | On-demand per flow, only with bypass configured. RES-W-07. |
| 20 ms accept-error sleep | `socks5.rs:61`, `httpproxy.rs:75` | Only on accept error — prevents busy-spin. OK. |
| 10 ms child-wait poll | `tun/netcfg.rs:415` (`run_hidden`) | Only during route/subprocess ops, 3 s cap (:394). Startup/disconnect only. |
| 50 ms quit-wake thread | `win32.rs:114-121` | Only between quit request and `QUIT_READY`. Transient. |
| 100 ms modal watchdog | `win32.rs:67-83` (`recv_timeout`) | Only during modal move/size loops. Transient. |
| 3 s reveal fallback | `win32.rs:1162-1165` | One-shot startup thread. Negligible. |
| 150 ms single-instance wait | `win32.rs:224` | Startup contention path only (≤8 s elevated restart). Negligible. |
| Event-driven (park) | `engine.rs:2692-2694` (`thread::park` netwatch); tao `ControlFlow::Wait` `win32.rs:1175` | Zero idle cost by design — the old 150 ms UI poll was already removed (:1172-1174). Checked OK. |

No busy-spin found anywhere in steady state: the kill-switch drain branch
parks on `stack.accept()` (`tun/mod.rs:1306-1317`, 50 ms sleep only on
repeated stack error), and proxy/TUN accept paths block on I/O.

---

## Findings (by severity)

ID: RES-W-01 | Platform: both (Windows impact) | Severity: High
Evidence: The connected flag is a live canvas, not a static image —
`flagbg.js:13-17` (256×192 sample, `FRAME_MS=33`), `:310-327` (rAF loop
re-scheduled every frame while layers exist), `:199-255` (`drawLayer`):
per dot it computes `waveDisplacement` (3× `sin`, :84-93), builds a
template-string cache key `` `${r},${g},${b},${level}` `` per dot per
frame inside `shadeColor` (:169-181, called :249), then `arc`+`fill`
(:250-252). `dotSpacingFor` is 10–12 px (:33-36), canvas DPR up to 1.75
(:270,283). Code-derived count (labelled, not measured): a 1920×1080
window at 12 px spacing is ~14,400 dots × 30 fps ≈ **430k dot evaluations
per second** (3 sines + 1 string alloc + 1 arc each), sustained
for as long as the window is visible and connected. Compounding it,
`app.css:1073-1078` puts `backdrop-filter: blur(22px) saturate(160%)` on
`.card/.status-card/.modal` and `app.css:209-220` on the topbar *only*
while `body.flag-active` — i.e. a full-screen blur/saturate pass that must
re-blur the animating canvas every frame (the comment at :1071-1072 shows
the authors knew blur is the expensive part). The loop already stops
correctly when hidden (:363-370), under `prefers-reduced-motion` (:340-352
draws one static frame), and when disconnected (no layers, :414-417);
`pauseFlagTemporarily` (:306-308) only pauses 220 ms on view switches
(`app.js:1900`).
Status: Confirmed (implementation + code-derived counts); actual CPU/GPU %
Likely high but **not measured** (GUI not launched — see header).
User impact: While connected with the window open and the user idle
(reading, screen-sharing, laptop on battery), WebView2's renderer burns a
continuous 30 fps canvas+blur workload for a decorative background —
preventing CPU package deep-idle and competing with the TUN data path for
cores. This is very likely the largest single idle-connected resource cost
in the app, dwarfing every poll below. Disconnected or hidden-to-tray, the
cost drops to ~zero, which makes it easy to miss in testing.
Suggested fix: (a) drop the cap to ~12 fps (the wave is a slow 5 s cycle,
`flagbg.js:17` — 12 fps still reads smooth); (b) key the shade cache by a
packed integer (`r<<16|g<<8|b`, level in low bits via a `Map<number,…>`)
to kill the per-dot string allocation; (c) while `flag-active`, replace
`backdrop-filter` with the already-present translucent tint fills
(`app.css:1065-1069`) or restrict blur to the topbar only; (d) optionally
pause the loop after N seconds without pointer/keyboard input and resume
on activity. Effort: M | Risk: visual quality change only (11's call) |
Verify (user's machine, not measured here): connect, leave window visible
and idle 60 s; record renderer+GPU process CPU in Task Manager (or WPA
`GPU duration`); repeat with `prefers-reduced-motion` forced on — the
delta is this finding's cost. Re-run after fix; target <1% sustained CPU.

ID: RES-W-02 | Platform: both (Windows impact) | Severity: Medium
Evidence: `app.js:2059` fires `refreshState()` every 1 s (guarded by
`document.hidden` and the `pollInFlight` latch, :344-349 — good), plus a
second independent 1 s interval for the session clock (:1198-1203). Per
poll, Rust `handle_state` (`server.rs:549-588`) does: `engine.status()`
(clone `Status`, stats snapshot of 4 atomics, `recent_events()` clone ≤12,
quota-anchor lock+subtract — `engine.rs:890-920`), `settings.get()` (full
`Settings` clone, `settings.rs:253-255`), `s.inner.lock()` held across
`note_live_quota` + `account_views` (per-account string clones,
`server.rs:646-673`), then `location_cache.lock()` + **`locations.clone()`**
(33 entries, log-measured) and full JSON serialisation of status+settings+
accounts+**all locations** — every second, even when `locationsRevision`
is unchanged (the revision is *sent*, `server.rs:569-580`, but the body
always carries the full list; JS wholesale-replaces state at `app.js:356`
and re-gates rendering by signature — `setText` :114-116, details/settings
signatures :1190-1194,1532-1534 — so DOM cost is low, but bytes+clones are
paid regardless). Quota persistence is already correctly throttled to
60 s and moved off-lock (`server.rs:597-638`) — that part is fine.
Status: Confirmed (code path); measured host is fast, so per-poll wall
time here is sub-ms class — **not measured with a profiler**; the cost is
wakeup frequency, not per-call work.
User impact: A visible-but-idle window (connected or not) wakes the
WebView2 renderer main thread, the Axum handler, and 3 mutexes once per
second forever; two separate JS timers fire independently. On battery
this blocks timer coalescing/deep idle for exactly zero new information in
the steady state (nothing changed in >99% of polls). Hidden-to-tray the
JS guard should silence it — but that relies on Chromium reporting
`document.hidden` for a `set_visible(false)` WebView2 window, which is
**Likely but unverified** (see Open questions).
Suggested fix: (a) omit `locations` from the `/api/state` body when
`locations_revision` equals the client's last-seen revision (client keeps
its copy; a `/api/locations` fetch already exists); (b) fold the session
clock into the state tick (drop the second interval); (c) back off to
5 s when disconnected **and** revision/counters unchanged for several
consecutive polls, snapping back to 1 s on any state change. Effort: S–M |
Risk: stale-list edge cases if revision handling bugs creep in — mitigate
by always sending locations when revision differs or is 0. | Verify:
poll `/api/state` with `curl` ×10 and diff sizes; then on user's machine,
Task Manager renderer CPU over 60 s idle-visible, before/after.

ID: RES-W-03 | Platform: both (Windows impact) | Severity: Medium
Evidence: `log.rs:319-392` (`push`): every record formats an RFC3339
timestamp, locks the global state mutex, clones the entry for sinks, calls
`file.metadata()` — a filesystem syscall **per record** (:343-348) — then
`writeln!` + `flush()` per record (:381-387), all **while holding the
mutex**. The verbose gate is checked inside `debug_at`/`push`
(`log.rs:248-253,320-322`) *after* callers have already evaluated their
`format!(...)` argument — Rust evaluates args eagerly — so every
`debug_at(format!(…))` call site allocates a `String` even with verbose
off: TUN per-flow lines (`tun/mod.rs:1410-1445,1537-1543`), per-DNS-query
line including a `"<redacted>".to_string()` allocation via
`label_for_log` (`tun/dns.rs:405-411,444-452`), SOCKS accept/close
(`socks5.rs:124-127,186-192`). At default level the per-record cost is
paid by unthrottled warn paths: SOCKS connect failure
(`socks5.rs:167-170`, one per failed CONNECT) and DNS failure
(`dns.rs:457-464`, one per failed query) — under a refusal/retry storm
(RES/SPD-W-09 territory) these become a metadata+flush syscall pair each,
serialised on one mutex that every other logger (including the hot TUN
path's debugs) contends for.
Status: Confirmed (code); storm-rate impact Likely (needs failure rates
from the field — not measured).
User impact: Normally invisible (sparse logs). Under verbose logging or a
failing resolver/edge, logging itself becomes a synchronised file-I/O
sidecar on data-path-adjacent threads: latency jitter on flow setup and
DNS answers, plus allocator churn from discarded `format!` strings at
default level on every flow/query.
Suggested fix: (a) make debug sites lazy — `debug_at_layer(layer, || format!(…))`
or a `log_debug!` macro that checks `VERBOSE_FAST` before evaluating args;
(b) track approximate bytes-written in `State` and only `metadata()` every
N records (rotation is already size-triggered); (c) buffer INFO writes
(`BufWriter`, flush on WARN+ and on a size threshold) keeping the
flush-per-record guarantee only for WARN/ERROR and the panic hook.
Effort: M | Risk: crash loses buffered INFO tail (acceptable, documented);
rotation timing shift is cosmetic. | Verify: verbose on, TUN connected,
count `app.log` lines/s and flow-setup latency distribution before/after;
unit test `log.rs` rotation tests still pass.

ID: RES-W-04 | Platform: both (Windows impact) | Severity: Medium
Evidence: Data-path copying is layered: `copy_counted` allocates a fresh
64 KiB heap buffer per direction per flow (`stats.rs:179`, reused within
the flow), `CountingWriter`/`CountingStream` do a relaxed atomic add per
successful write (`stats.rs:116-139,219-237`) against two counters shared
by **all** flows (one hot cacheline pair under parallelism),
`TunnelConn::poll_write` then does `Bytes::copy_from_slice` — an
allocation + memcpy of every chunk (≤ h2 frame, max 64 KiB) —
`masque.rs:1315-1317`, and `poll_read` copies via `put_slice` plus a
`release_capacity` (window update) per read (`masque.rs:1205-1251`). Code-
derived (labelled): per MiB per direction at 64 KiB chunks ≈ 16 buffer
reads + 16 allocs+memcpys + 16 atomic adds + 16 window updates, before
h2/TLS framing copies of their own. The throughput consequence and the
"avoid the copy" fix are already filed as SPD-W-04/SPD-A-03 — this finding
is only the resource slice (allocations, atomics, copies/byte in
userspace), deliberately not re-arguing throughput.
Status: Confirmed (structure); CPU/MB **not measured** (no tunnel run —
correctly, per measurement rules).
User impact: At desktop throughputs the extra copy+alloc per chunk is
small vs network RTTs, but it is pure CPU subtracted from the same cores
running `ipstack` (whose per-packet costs are inside the external crate —
not inspected, see Skipped). The shared-counter atomics are the part most
likely to show up as contention with many parallel flows, since every
flow's every chunk RMWs the same two addresses.
Suggested fix: (a) read into a `BytesMut` in `copy_counted` and hand the
`Bytes` to `TunnelConn` without `copy_from_slice` (needs a `poll_write`
variant taking `Bytes`); (b) accumulate per-flow byte counts locally and
flush to the global `Stats` atomics every ~1 MiB or on close (UI totals
update at 1 Hz polls anyway — RES-W-02). Effort: M | Risk: Medium (touches
the counted-copy contract that `stats.rs` tests pin down — `add_up` only
after successful write). | Verify (user's machine): timed bulk download,
TUN on, perf/WPA sampling `Todnet.exe` — compare cycles/MB before/after;
`cargo test -p tod-net stats::` must stay green.

ID: RES-W-05 | Platform: Windows | Severity: Low
Evidence: `win32.rs:1052-1069`: a dedicated thread sleeps 500 ms in a
loop **forever** (visible, hidden, disconnected — it only exits on
`QUIT_READY`) calling `engine_watcher.status()` (Status clone + ≤12
route-event clones + quota lock, `engine.rs:890-906`) purely to detect
`(state, blocked)` changes for the tray icon. The tao loop itself is
event-driven `ControlFlow::Wait` (:1175) and tray icon/menu updates are
change-gated (`tray.rs:184-201` — icon decode only on change), so this
thread is the *only* perpetual native-side wakeup at idle. 2 wakeups/s of
a sleeping thread is tiny work, but it is non-zero forever and easily
removed.
Status: Confirmed.
User impact: Negligible-to-small steady drain; listed for completeness
because it is the one always-on native timer in tray-resident mode.
Suggested fix: raise the sleep to 2 s (tray tooltip latency is
user-invisible at that scale given the JS poll already runs at 1 s), or
drive it from an engine-side watch/Notify on status publication.
Effort: S | Risk: Low. | Verify: disconnect, hide to tray, watch thread
wakeups in WPA/ETW — expect ~0.5/s after fix vs 2/s now; tray icon still
tracks state within ~2 s.

ID: RES-W-06 | Platform: Windows | Severity: Low
Evidence: Measured on this host: current profile dir
`%LOCALAPPDATA%\Todnet\webview2` (`win32.rs:982-984`) = 41.41 MB / 400
files; a second, apparently legacy profile under
`%APPDATA%\Todnet\webview2` = **65.42 MB / 1,943 files** — ≈107 MB of
WebView2 cache/component data for an 8.71 MB app. The code never sets a
cache-size bound (`WebViewBuilder` at `win32.rs:1004-1020` configures
URL/devtools/background only; Chromium's own defaults apply) and never
migrates or cleans the legacy Roaming profile (the Roaming path is now
only the `LOCALAPPDATA`-unset fallback, :984).
Status: Confirmed (sizes measured read-only; legacy-status Likely — the
Roaming tree's contents are standard EBWebView caches from an older
profile location, e.g. `GrShaderCache`, `component_crx_cache`).
User impact: Disk footprint >12× the binary; the orphaned Roaming tree
also confuses support ("how much disk does Todnet use?") and any future
profile-corruption debugging. Runtime cost is indirect (AV scanning of
thousands of small profile files at startup is the usual tax).
Suggested fix: on startup, if the legacy Roaming `webview2` dir exists
and the Local profile is the active one, log its size once and offer
cleanup (or delete known-cache subdirs `GrShaderCache`/`Cache`/
`component_crx_cache` when the app is not running — safest from the
installer). Effort: S | Risk: deleting a live profile would corrupt
state — gate on "Local profile exists and is newer". | Verify: fresh VM
install → upgrade path → profile dir; expect one profile tree and a log
line; installed size measured with `Get-ChildItem -Recurse` as here.

ID: RES-W-07 | Platform: Windows | Severity: Low
Evidence: With process bypass configured, every new flow pays:
`snapshot_owner_pids()` — `GetExtendedTcpTable` into a fresh `Vec` sized
to the whole OS TCP table, parsed into a fresh `HashMap` of all rows
(`process_bypass.rs:174-212`) — cached only 300 ms (`:121-122`), with a
second snapshot on miss if >50 ms old (:249-260); then `exe_for_pid`
does `OpenProcess`+`GetProcessTimes` syscalls **before** the cache check
on every call (:278-288, :310-326), so the (PID,stamp) cache saves only
the image-path query, not the per-flow handle churn. Gating is correct:
`Dialer::exe_for_tuple` returns `None` immediately when the bypass list
is empty (`engine.rs:208-213`) and the TUN path additionally checks
`has_process_bypass()` (`tun/mod.rs:1454`), so this costs nothing by
default.
Status: Confirmed; impact only when bypass is configured.
User impact: Per-connection setup latency/CPU on churn-heavy workloads
(browser with bypass enabled) — a full-table snapshot up to ~3×/s plus
2 syscalls/flow. Small vs network RTT, hence Low.
Suggested fix: cache `(pid → (stamp, exe, fetched_at))` with a short TTL
and only re-stamp on TTL expiry; keep the 300 ms table cache. Effort: S |
Risk: PID-reuse attribution window widens slightly (TTL seconds) — the
creation-stamp key already guards correctness on re-check. | Verify:
bypass configured, count `GetExtendedTcpTable` calls via ETW/API monitor
over 60 s of browsing, before/after.

ID: RES-W-08 | Platform: Windows | Severity: Low
Evidence: Startup ordering (`main.rs:103-213`): settings load → logging →
`recover_block_rules()` + `SystemProxy::recover()` (**synchronous,
pre-window**, :135-146) → autostart refresh → `serve()` bind (:175) →
`maybe_auto_connect` (correctly detached spawn, `server.rs:2624`) →
`run_window` creates the WebView2 host synchronously on the event-loop
thread (:202-205). Measured on this host the whole pre-window path is
fast (≈0.24–0.7 s to "WebView2 host ready", header). The residual risk is
machine variance: recovery paths run `route.exe`/`netsh` subprocesses
(3 s caps each, `netcfg.rs:394`) before any window exists, so on an
AV-heavy machine first paint can wait on subprocess scanning that has
nothing to do with showing the window. The README's first-resolution
freeze history is **handled**: `new_state` explicitly does no network
(`server.rs:358-368`), locations paint from `locations.json`
(`server.rs:2014-2045,2147-2148`), and connect-time DNS is the only
first-resolution exposure (SPD-W-02).
Status: Confirmed (ordering); slow-machine delay Hypothesis (not measured
here — this host is the fast case).
User impact: Worst case tens-of-seconds-to-first-paint on a slow/AV
machine if recovery subprocesses stall; typical case measured sub-second.
Suggested fix: show the window first (reveal on page load already exists,
`win32.rs:1008-1012`), and run block-rule/proxy recovery concurrently on
a spawned task before `serve()`/connect paths need it — recovery is
idempotent and only matters before a connect can be attempted.
Effort: M | Risk: a connect attempted in the gap could race recovery —
gate `connect_impl` on a recovery-complete `Notify` (bounded wait).
| Verify (user's machine): cold start ×5 with per-phase log deltas
(`starting`, `control service listening`, `native window…ready`, reveal);
inject slow `route.exe` via PATH shim in a VM and confirm paint precedes
recovery completion.

ID: RES-W-09 | Platform: both (Windows impact) | Severity: Low
Evidence: Both proxy accept loops spawn an unbounded client task per
accepted connection (`socks5.rs:71-75`, `httpproxy.rs:85-89`); reaping is
`try_join_next` sweep on each accept. The 128-permit MASQUE semaphore
(`masque.rs:829`) caps *upstream tunnels*, but direct-fallback and
process-bypass direct flows do not take a permit (they never reach
`open_tunnel`), so neither listener has a hard cap on concurrent client
tasks/buffers (64 KiB × 2 copy buffers per flow, `stats.rs:276-281`).
Listeners are loopback-only (127.0.0.1), so the "attacker" is any local
process running as the user.
Status: Confirmed (no cap in accept path); exploitability/effect Low.
User impact: A misbehaving local client can accumulate tasks+buffers
memory linearly (each idle flow ≈128 KiB buffers + socket state) with no
backpressure except process memory. Normal browsers never approach this.
Suggested fix: cap concurrent client tasks per listener (e.g. 512,
reject beyond) — defence in depth, not a user-facing knob. Effort: S |
Risk: Low. | Verify: loopback load script opening 2,000 idle SOCKS
connections; RSS stays bounded and excess connections are refused.

ID: RES-W-10 | Platform: Windows | Severity: Low
Evidence: Build size is well-controlled — `strip = true`, LTO,
`codegen-units = 1`, `panic = "abort"` (`Cargo.toml:59-64`) — yielding an
8.71 MB exe / 4.36 MB zip **measured** (header). The residual costs:
(a) the exe is not otherwise compressed (zip ratio ≈2:1 is doing the
work; installer is Inno Setup LZMA over the same exe — the only installer
present in `dist/` is the old 1.3.7 setup at 4.98 MB, so the current
installer's size is **not measured**); (b) Wintun is vendored as a raw
417.5 KB DLL embedded in the exe and unpacked to `%ProgramData%\Todnet`
at first TUN use (00 §2.5) — unavoidable for a driver, correctly
hash-verified, no finding beyond noting it is inside the 8.71 MB;
(c) WebView2 is **not** bundled — the installer checks the registry and
prompts a download if absent (`Todnet.iss:53-89`), so install size stays
small on Win10/11 machines that already ship Evergreen, at the price of
a hard runtime dependency on machines that don't.
Status: Confirmed (profile + measured sizes); current installer size
not measured (absent from `dist/`).
User impact: None today; (c) is a deployment trade-off, not a defect.
Suggested fix: none required. Optionally ship the 1.3.17 setup exe into
`dist/` so its size is auditable, and record installer size in release
notes. Effort: S | Risk: none. | Verify: `Get-Item dist\*setup*.exe`
after the next release build.

---

## Checked and OK (verified sound — do not re-investigate)

- **No busy-spin in steady state.** Tao loop is `ControlFlow::Wait`
  (`win32.rs:1175`); tray/menu events are handler-driven (:1031-1044);
  the kill-switch drain parks on `accept()` (`tun/mod.rs:1306`); the
  network watcher parks forever (`engine.rs:2693`); proxy accept errors
  sleep 20 ms. The only perpetual native wakeup is RES-W-05's traywatch.
- **1 Hz poll work is correctly gated on the JS side.** `pollInFlight`
  latch prevents stacked polls (`app.js:348`); `setText` no-ops on
  unchanged text (:114-116); details/settings/locations redraws are
  signature-gated (:1190,1242,1532); `setFlagBackground` early-returns on
  unchanged country (`flagbg.js:384`). The waste in RES-W-02 is payload
  size + wakeups, not DOM churn.
- **Quota persistence is not per-poll I/O.** `note_live_quota` throttles
  to 60 s, only on change, and the save happens *after* dropping `s.inner`
  (`server.rs:597-638`) — the comment at :598-600 shows this was already
  profiled once. No finding.
- **Bounded caches everywhere it matters:** log ring 2,000 + 8 MiB file
  (+ one `.old`) (`log.rs:109-111`); throttle keys capped 4,096 (:432);
  DNS cache 512 entries / shared 256 / 12 in-flight (`dns.rs:35-68`);
  route events 12 (`engine.rs:317-320`); egress-timeout map swept on
  every insert (:140); control-plane cache ≤3 hosts (:2743-2749); exe
  cache cleared past 4,096 (`process_bypass.rs:293-296`); `DestPins`
  entries removed at refcount zero (`tun/mod.rs:1230-1245`); flag sample
  cache ≤33 country codes × 196 KB worst case, colour map cleared at 512
  (`flagbg.js:95,176-178`); latency cache evicts on access
  (`latency.rs:54-62`). Locations are a fixed ~33-entry snapshot, replaced
  wholesale — no growth vector.
- **Startup has no eager network.** `new_state` loads `locations.json`
  from disk and explicitly avoids first-resolution on the UI thread
  (`server.rs:338,358-368`); auto-connect is a detached spawn
  (`server.rs:2624`); measured sub-second to WebView-ready on this host.
  The README resolver-freeze history is addressed in current code.
- **Keepalive/renewal cadence is battery-sane.** 30 s H2 PING with
  `MissedTickBehavior::Skip` (`masque.rs:687-689`), kernel TCP keepalive
  30 s/10 s on the single edge socket (:420-422), renewal sleeps in
  ≤300 s slices and only retries at 30 s while failing
  (`engine.rs:2347,2436` — the retry *rate* under 429 is REL-W-10's
  reliability point; its energy cost is one 15 s-timeout HTTPS fetch per
  30 s, negligible). Agrees with SPD-W's Checked-OK on PING cost.
- **Flow-lifetime reaping:** TUN `JoinSet` children are swept on every
  accept and on the 30 s ticker (`tun/mod.rs:1321,1348`); proxy client
  sets abort-all on close (`socks5.rs:92-93`). No detached-task leak seen
  in the paths reviewed (cf. REL-W-03 for the separate stack-death
  notification gap — reliability, not resources).
- **Binary hygiene:** `strip=true` + LTO + `codegen-units=1`
  (`Cargo.toml:59-64`); measured 8.71 MB exe / 4.36 MB zip is lean for a
  Rust+WebView2 app with embedded driver, UI, flags and font (0.62 MB).
- **Hidden-window behaviour is designed-in where it counts:** flag loop
  stops on `document.hidden`, logs poll clears its interval on leave,
  state poll checks `document.hidden` — all verified in code (the
  WebView2 visibility semantics themselves are an open question below).

## Cross-references (one line each, outside this lens)

- **SPD-W-04/SPD-A-03:** `TunnelConn` copy + 128-permit semaphore — the
  *throughput* half is theirs; RES-W-04 files only allocs/atomics/copies.
- **SPD-W-09:** 502-refusal retry storms also multiply the unthrottled
  warn-log cost in RES-W-03 (one flush per refusal at default level).
- **REL-W-10:** renewal retries every 30 s ignoring `Retry-After` —
  reliability owns the fix; energy cost assessed here as negligible.
- **REL-W-04:** `--headless` recovery side effects are why no idle-CPU
  measurement was run in this review (header).
- **REL-W-13/SPD-W-01:** latency probe batches (6 concurrent) after each
  locations refresh are a brief CPU/network burst, correctly try-locked
  (`server.rs:2184`) and skipped in connected-TUN — no resource finding.
- **UX (11):** RES-W-01's fix trades visual smoothness/blur for CPU —
  the visual call is theirs; the CPU cost is this report's.
- **Platform (09):** RES-W-08's pre-window recovery subprocesses and
  RES-W-06's profile cleanup both touch installer/startup sequencing.

## Open questions (need user/machine input)

1. **Flag cost, measured:** on the user's laptop, connected + visible +
   idle 60 s — renderer/GPU CPU % with the flag animating vs
   `prefers-reduced-motion` forced? Decides RES-W-01 severity in the
   field (High here is code-derived).
2. **Hidden-window visibility:** when the window is hidden to tray
   (`set_visible(false)`), does WebView2/Chromium fire
   `visibilitychange → document.hidden`? If not, the 1 s JS poll and flag
   rAF keep running in tray-resident mode — test via `document.hidden`
   probe in devtools or a log line. Determines whether RES-W-01/02 extend
   to tray mode.
3. **Connected CPU/MB:** timed bulk download (TUN and proxy) with WPA/ETW
   sampling on the user's machine — cycles/MB and the `Bytes` copy and
   stats-atomics shares (RES-W-04). No number is claimed here.
4. **Cold start on a slow/AV machine:** per-phase timestamps from
   `app.log` (existing lines) on first launch after update — does
   recovery-before-window (RES-W-08) ever dominate time-to-paint?
5. **Idle RSS:** process tree (Todnet.exe + WebView2 children) RSS at
   idle-disconnected, idle-connected, and after 1 h of browsing — any
   growth would point at a cache not visible from this host's log
   (all reviewed caches are bounded, so growth would be a surprise
   worth chasing).
6. **Legacy profile:** is the 65 MB Roaming `webview2` tree on this host
   from an older build's profile path (safe to clean per RES-W-06), and
   do field installs show the same duplication?

*End of report 05. All line references verified against the working tree
this review. Areas marked not-measured were not measurable read-only on
this host; recipes are given per finding rather than invented numbers.*
