# Todnet — Resource Performance Review 06 (Android lens)

**Scope:** shared Rust core (`tod-net` engine/MASQUE/stats/TUN/DNS/latency,
`tod-api` poll paths, `tod-core` log/settings) and the Android shell (Java
host, `VpnService`, JNI `lib.rs`, `tun/android.rs`, QS tile, manifest/res,
APK packaging), judged from the Android user's perspective — battery first.
Resource cost only (CPU/GPU/RAM/wakeups/startup/size); throughput fixes are
04's (SPD-A), reliability 02's (REL-A), visual quality is 11's. Built on
`00-architecture-map.md`, `01-reliability-windows.md`, `02-reliability-android.md`,
`03-speed-windows.md`, `04-speed-android.md`, `05-resource-windows.md`
(RES-W); prior claims re-verified against the working tree, not inherited.
Review-only; the only write is this report. No device/emulator was used, no
tunnel was connected, and no settings were changed.

**Files reviewed (full or targeted reads as noted):**
`apps/android/src/lib.rs` (full), `MainActivity.java` (full),
`TodnetVpnService.java` (full), `TodnetTileService.java` (full),
`AndroidManifest.xml`, res values/styles (boot themes), `crates/tod-net/src/
tun/android.rs` (full), `tun/dns.rs` (constants), `masque.rs` (Android
windows/socket buffers `:295-431`, keepalive `:660-839`), `engine.rs`
(renewal `:2324-2462`, rebuild pause `:2029-2063`, `set_network_available`
`:2530-2541`, `spawn_blocking` protect `:244-283`), `stats.rs` (full),
`crates/tod-api/src/server.rs` (`handle_state`/`handle_status` `:545-589`,
`note_live_quota` `:601-638`, `new_state` `:296-370`, locations/probes
`:2109-2198`, `serve_static` caching `:2361-2450`, `is_elevated` `:2572-2604`),
`crates/tod-core/src/log.rs` (full), `ui/js/flagbg.js` (full),
`ui/js/app.js` (poll/render paths: `:344-369`, `:1198-1203`, `:1726-1772`,
`:2054-2062`), `ui/app.css` (flag/blur/Android sections `:1045-1256`,
`:200-220`, `:605-615`, `:760-830`), `tools/build-apk.ps1` (full),
workspace `Cargo.toml`.

**Skipped + reason:** `ipstack` internals (external — config/call sites only,
as in 03/04/05); Chromium/WebView internals (black box — recipes given
instead, none run); Windows-only hosts except shared-code contrast; res
icons/flags/font contents (sizes only); `Cargo.lock`; Keystore internals
(SEC); `dist/` signing material (existence only, by name — never-contents
rule in 00 §Scope, secrets are not resource evidence).

**Measured (read-only, this review, sizes only — never artifact contents):**

| Artifact | Measured |
|---|---|
| `target/aarch64-linux-android/release/libtodnet_android.so` | 9,287,312 B (8.86 MiB) |
| `dist/Todnet-1.3.17-android-arm64-v8a.apk` | 9,557,759 B (9.11 MiB); zip listing: `.so` entry STORED (compressed = uncompressed = 9,287,312 B), `classes.dex` 13,751/29,520 B (compressed/uncompressed), `resources.arsc` 4,092 B, launcher fg PNG 77,843 B |
| `dist/` APK history | 1.3.7–1.3.10 ≈ 4.74 MB; 1.3.11+ ≈ 9.45–9.56 MB (1.3.17 = 9,557,759 B) — the STORED change lands in this window (`git log`: `ec2929d fix(android): store libtodnet_android.so uncompressed with jar uf0 (v1.3.12)`, building on the `696f0c5` 1.3.11 change); do not attribute the whole doubling to compression alone, the `.so` also grew |
| `ui/` tree | 650,122 B total (45 files); `ui/flags` 221,523 B (34 files); `Vazirmatn-Variable.woff2` 111,152 B — all embedded in the `.so` via rust-embed, none ship as loose APK assets |
| `apps/android/res` source | 253,099 B (22 files); Java host sources 38,535 B total (dex above) |
| Host unit tests | `cargo test -p tod-net stats:: --locked`: **2 passed** (counted-copy contract). `cfg(android)` paths were **not** compiled/run on this host. |

Code-derived arithmetic is labelled as such (dot counts, cycles/MiB,
pings/hour, poll-payload class). **Explicitly not measured — requires the
user's device:** battery %/hr, radio state time, CPU/GPU %, Rust lib or
WebView RSS, cold-start wall time, screen-off behaviour of any timer, and
the cost of a packet of TUN traffic on a mobile SoC. Per-finding recipes
(Android Studio Profiler, `dumpsys batterystats`/`meminfo`) are given
instead of invented numbers.

---

## Agreement / challenge vs RES-W (05-resource-windows.md)

| RES-W | Android verdict | One-line why |
|---|---|---|
| 01 Flag canvas 30 fps + 22px blur | **Agree mechanism; Android delta mixed** | **Same canvas, same JS, same WebView-family cost** — the identical `ui/` bundle/`flagbg.js` runs in the Android WebView (flag shows from `status.location`, no exit probe needed). Android mitigates: canvas DPR cap 1.25 (`flagbg.js:283`), blur 8px not 22px (`app.css:1238`). Android amplifies: the 8px rule is **unconditional** on the main panels (not flag-active-only, `app.css:1230-1240`), `.notice` keeps 20px (`:1107-1108`, not overridden), low-end phone GPUs, and `drawFrame` still scales by the desktop 1.75 DPR cap (`flagbg.js:270`) against the 1.25 backing store. Screen-off continuation depends on Chromium hidden-state + a missing `webView.onPause()` wiring (RES-A-01). |
| 02 1s `/api/state` poll + ×33 locations JSON | **Agree; Android worse** | Poller lives in **JavaScript in the WebView renderer** (`app.js:2059`), not a Java `Handler` and not Rust — same as Windows. Android adds two more independent pollers a desktop doesn't have (JS session timer with no hidden guard; Java service poller, RES-A-02/03). Rust handler cost is identical code, but runs on a **2-worker** runtime shared with the TUN pump instead of a desktop core count. Payload is loopback (no radio/data cost), the cost is AP wakeups. |
| 03 `log.rs push()` metadata+flush, eager `format!` | **Agree (shared code, verbatim)** | Same `push()` (`log.rs:319-392`) on Android. Delta: writes land on phone flash in `filesDir/todnet/app.log`, and the mutex is contended by a 2-worker runtime whose other worker may be the TUN pump. Under a UDP-refusal storm (SPD-A-08) the Android emit path logs per retry (`tun/android.rs:250-263`). |
| 04 Layered copies/atomics | **Agree; memory-cheaper, cadence-costlier** | Same code, but Android copy buffers are 16 KiB (64 cycles/MiB/direction vs 16 desktop — arithmetic, `stats.rs:173-179`), i.e. 32 KiB vs 128 KiB live buffers per flow pair. That's the intended phone-RAM trade (SPD-A-07); the CPU/timer-cadence cost lands on only 2 workers. |
| 05 Traywatch 500 ms thread | **Disagree / N-A, with an Android analog** | No tray on Android. The analog is `TodnetVpnService.pollStatusLoop` — which is worse than RES-W-05: when `tunnelActive` it does JNI + loopback HTTP + a full `startForeground` notification rebuild every 5 s, and when not, a bare 1 s sleep loop, for the service's whole life (RES-A-02, REL-A-06). |
| 06 WebView2 profile 107 MB on disk | **Disagree / N-A shape; analogous question open** | No `EBWebView` tree. The Android analog is the system-WebView provider's per-app data (`app_webview/` + HTTP cache) under the app's data dir — **not measurable here** (release `debuggable=false`, `AndroidManifest.xml:22`; needs a device, recipe in RES-A-11/Open questions). App code sets no WebView cache size/mode (`MainActivity.java:124-137` sets JS/DOM-storage only). |
| 07 Process-bypass table snapshots | **Disagree / N-A** | `snapshot_owner_pids` returns empty off-Windows (`process_bypass.rs`, per REL-A-08), so there is no `GetExtendedTcpTable` cost on Android; the per-flow gate is an emptiness check (`engine.rs:198-200,208-213`). The bypass itself is inert in Android TUN (REL-A-08) — zero cost, zero function. |
| 08 Pre-window recovery before first paint | **Partly agree; Android ordering is better** | No `route.exe` recovery precedes the window. `nativeStart` runs on a background thread (`MainActivity.java:201`) while the WebView object is built on the UI thread; `loadUrl` waits only for the port (`:207-214`). Residual Android risks are different: first-WebView-process creation cost (unmeasured) and disk loads inside `block_on` (settings/accounts/locations, `lib.rs:551-574`, `server.rs:303,338`) gating first UI. `new_state`'s no-network-on-startup design (`server.rs:358-368`) transfers intact. |
| 09 Unbounded proxy client tasks | **Agree, mostly moot on Android** | Same accept loops, but Android proxy mode serves no system traffic by default (SPD-A-05), so the exposure is manually-configured apps only. The Android-shaped version is the TUN `JoinSet`: one unbounded spawned task per accepted flow (`tun/android.rs:429-438`), capped upstream only by the 128 MASQUE permits for tunnelled flows (RES-A-06). |
| 10 Lean binary (strip/LTO), WebView2 not bundled | **Agree; Android measured** | Same release profile (`Cargo.toml:59-64`). Android measured: 8.86 MiB `.so` inside a 9.11 MiB APK, 97% of the APK is the `.so` (entry table above). Like WebView2, the system WebView provider is **not** bundled — small APK, at the price of device-WebView version variance. The Android-specific size story is STORED-vs-deflate (RES-A-08). |

---

## Timer / poll / wakeup inventory (Android-specific; shared core marked)

| Interval | Where (Android) | Behaviour when backgrounded / screen off |
|---|---|---|
| 1000 ms JS `setInterval` → `/api/state` | `ui/js/app.js:2059`, guard `document.hidden` + `pollInFlight` (`:344-349`) | **SDK code never pauses the WebView** (no `onPause`/`onResume`/`pauseTimers` anywhere in `MainActivity.java`, full-read verified). The only gate is Chromium reporting `document.hidden`. Fetch is skipped when hidden, but the timer itself still fires in the renderer. Screen-off magnitude: **not measured — requires user's device** (RES-A-03). |
| 1000 ms JS session-clock interval | `ui/js/app.js:1198-1203` | **No `document.hidden` check at all** — gates only on `activeView==='vpn'` + connected; text changes every second while connected. Second independent 1 Hz renderer wake (RES-A-03). |
| ~1500 ms JS logs poll | `ui/js/app.js:1769-1770`, `:1727` hidden-guarded | Only while Logs view entered; `onLeave` clears it, but backgrounding the app is not a view-leave, so the interval persists hidden-guarded until the view changes. OK. |
| 33 ms rAF (30 fps cap) flag canvas | `ui/js/flagbg.js:16,310-327` | Stops on `document.hidden` via `visibilitychange` (`:363-370`) and inside `frameTick` (`:312`); reduced-motion draws one static frame (`:340-352`). Same Chromium-hidden dependency as above (RES-A-01). |
| 1000 ms Java sleep loop | `TodnetVpnService.java:236-243` (`!tunnelActive` branch) | Runs for the **whole service life** before the first tunnel (and after `closeTunnel()`): a volatile-flag check + `Thread.sleep(1000)`, ~1 wake/s in the app process, zero I/O. Mooted after first connect by REL-A-06's stuck `tunnelActive=true`. |
| ~5000 ms Java status poll | `TodnetVpnService.java:234-299` (`tunnelActive` branch) | Every iteration: `nativeEnsureStarted()` JNI (`:245` → LIFECYCLE lock + PORT check, `lib.rs:461-466`), `nativeApiToken()` JNI (`:249`), loopback `GET /api/status` (cheap endpoint, `server.rs:545-547` — `engine.status()` only, **not** ×33 locations), JSON parse, and — while connected — an unconditional `promoteForeground()` rebuild (channel + notification + `startForeground`, `:92-105,269-276`). Continues in background while the service lives; the 5 s `Thread.sleep` itself is deferrable by Doze, the work is not alarm-scheduled. RES-A-02. |
| Event-driven (no timer) | `ConnectivityManager.NetworkCallback` (`TodnetVpnService.java:311-359`, `registerDefaultNetworkCallback` `:355`) | Zero idle cost by design — the correct pattern. Each callback: binder `setUnderlyingNetworks` (`:362-369`) + JNI atomic flag flip, and on available a forced H2 probe packet (`lib.rs:267-274`, `engine.rs:2530-2534`). REL-A-03/04 cover its correctness gaps. Checked OK for resources. |
| Event-driven (no timer) | QS tile `onStartListening`/`onClick` (`TodnetTileService.java:44-65`) | One `nativeConnectionState()` JNI per panel-open / tap; per-tap one-shot `Thread`. No polling. Checked OK. |
| 30 s H2 PING (+25 s/8 s timeouts) | `masque.rs:687-689`, `MissedTickBehavior::Skip` | Shared core. 120 pings/hour arithmetic (2,880/day) on an otherwise idle tunnel, screen on or off — the session's only guaranteed periodic radio packet when idle. RES-A-04. |
| 30 s idle / 10 s interval TCP keepalive | `masque.rs:420-422` (edge socket) | Kernel-level. While H2 PINGs succeed, outbound ping data resets the TCP idle timer, so probes should stay suppressed; if the Tokio timer is Doze-deferred past 30 s, kernel probes every 10 s are the fallback — interplay unmeasured (RES-A-04). |
| ≤300 s renewal sleep slices | `engine.rs:2343-2351`; pass life ~10 min (`:2029-2031` comment), renew at exp−120 s (`:2880-2887` per 01) | ~8 min cadence, one Guardian HTTPS fetch per cycle. Retry every 30 s **while failing, with no `network_available` gate** (`:2431-2444`) — RES-A-10. |
| 250 ms rebuild-pause poll | `engine.rs:2048-2054` | 4 worker wakeups/s + budget extension, only while `network_available==false`; if that flag latches false (REL-A-03) it runs **indefinitely** (RES-A-09). |
| 1.2 s→8 s rebuild backoff, 60 s budget | `engine.rs:700-708,2058` | Transient (failure only). Negligible steady-state. |
| 90 s DoH pooled-conn idle | `tun/dns.rs:56` | Lazy expiry on lease; no reaper timer. First query after >90 s idle pays cold setup (SPD-A-06) — radio-forced, not timer-forced. |
| 300 s latency TTL / 15 min locations staleness | `latency.rs:12`; `server.rs:2123` | **On-request checks, no periodic timers.** Probe batch (6 concurrent, ~33 hosts) fires only after a locations refresh (`server.rs:2157,2161-2198`), try-locked, skipped while connected-TUN. A refresh triggered by opening Locations on LTE is a one-shot 33×TCP-connect burst — not a background drain. |
| Per-packet epoll wakeups | `tun/android.rs:132-211` (`AsyncFd` read/write), accept loop `:420-431` | No polling: the task parks in `stack.accept()`; each packet/flow wakes a Tokio worker. Inherent to a userspace VPN. The cost drivers are per-flow spawns/copies and the blocking emitter (RES-A-05/06). |
| 20 ms accept-error sleep | `socks5.rs`, `httpproxy.rs` (shared) | Proxy-mode listeners only; idle accept blocks. OK. |
| File I/O per log record | `log.rs:343-387` (shared) | `metadata()` + `writeln!` + `flush()` per record under the global log mutex. RES-A-07. |

**Doze posture (summary):** the app holds **no wakelock** (grep over
`apps/android` + crates: 0 hits for `WakeLock`/`PARTIAL_WAKE_LOCK`; manifest
declares no `WAKE_LOCK`, `AndroidManifest.xml:9-12`), requests no
battery-optimization exemption, and sets no exact alarms/WorkManager. The
2026 foreground service (`specialUse`, `AndroidManifest.xml:49-54`) is
promoted only while a tunnel is up/connecting/blocked
(`TodnetVpnService.java:160,269-283`) — which keeps the process kill-resistant
but does **not** hold the CPU awake: with the screen off and no traffic, the
AP can suspend and every timer above (Tokio, Java `Thread.sleep`, JS) is
deferred until a packet, callback, or maintenance window wakes it. That is
the resource-correct posture; its reliability flip side (deferred probes,
renewal late-wake already handled at `engine.rs:2355-2368`) is 02/09's.
Whether the FGS promotion cadence itself (RES-A-02) measurably delays
suspend entry is **not measured — requires user's device**.

---

## Findings (by severity)

ID: RES-A-01 | Platform: Android/both | Severity: High
Evidence: Same flag implementation as RES-W-01, running unchanged in the
Android WebView: `flagbg.js:16` (`FRAME_MS=33`), `:310-327` (rAF loop),
`:199-255` (`drawLayer` — 3×`sin`/dot at `:84-93`, template-string shade key
`` `${r},${g},${b},${level}` `` per dot per frame at `:169-181` called `:249`,
`arc`+`fill` `:250-252`). Android deltas, all verified: (a) dot count is
smaller — code-derived arithmetic (labelled): 390×844 CSS px at 10 px
spacing (`dotSpacingFor` `:33-36`) ≈ 3,315 dots/frame ≈ **99k dot
evaluations/s at 30 fps**, vs RES-W-01's ~14,400/frame ≈ 432k/s at
1920×1080 — but each evaluation runs on a phone SoC sharing thermal/battery
budget with the TUN pump; (b) canvas backing store is capped at DPR 1.25 on
Android (`sizeCanvas` `:283`) yet `drawFrame` still computes dot positions/
radii with the desktop cap 1.75 (`:270`, `:224`, `:251`) — on a DPR-3 phone
dots are laid out for 1.75× against a 1.25× canvas, so ~30% of evaluated
dots rasterize outside the clip (JS cost paid, GPU fill partially culled);
(c) blur: desktop 22px applies only under `body.flag-active`
(`app.css:1073-1078`); the Android override (`:1230-1240`) drops it to 8px
but applies to `.card/.status-card/.metrics-grid/.view-head/.toolbar/
.loc-list/.modal` **unconditionally** — always-on blur over the (possibly
flat) background, and over the animating canvas whenever connected;
`.notice` keeps blur(20px) (`:1107-1108`) with no Android override, and the
≤600px tab bar adds blur(12px) (`:1157-1158`). Backing-store arithmetic:
390×844 CSS px at DPR 1.25 ≈ 0.51 Mpix × 30 fps ≈ 15 Mpix/s of canvas
raster before blur passes. (d) the loop's hidden-stop (`:363-370`) relies on
Chromium firing `visibilitychange`; `MainActivity.java` (full read) contains
**no** `onPause`/`onResume`/`webView.onPause()`/`pauseTimers()` wiring
(grep: 0 hits in `apps/android`), so nothing in-app guarantees the WebView
pauses when the Activity is stopped or the screen goes off.
Status: Confirmed (implementation, arithmetic, missing pause wiring);
actual CPU/GPU % and any screen-off continuation **not measured — requires
user's device**.
User impact: While connected with the app visible and the user idle, this is
very likely the largest single idle-connected cost in the app (agreeing with
RES-W-01) — a continuous 30 fps canvas+blur workload on a shared phone SoC
that also runs the TUN data path on 2 Tokio workers. If the animation also
survives screen-off (unverified — see Verify), it becomes a battery drain
with no user-visible benefit at all. Disconnected, the 8px blur panels still
pay a (static-backdrop, likely cached) blur cost the desktop doesn't pay.
Suggested fix: (a) wire `onPause`→`webView.onPause()` / `onResume`→
`webView.onResume()` in `MainActivity` (do **not** call global `pauseTimers()`
without checking the API poll's hidden-guard interaction); (b) single-source
the DPR cap (use the `sizeCanvas` value in `drawFrame`, fixing the
clipped-dot waste); (c) RES-W-01's fixes ported: ~12 fps cap (5 s wave
cycle), integer shade-cache keys, and restrict Android blur to
`body.flag-active` panels + an 8px `.notice` override; (d) consider pausing
the wave entirely under Android battery-saver / while the device reports
thermal throttling. Effort: M | Risk: visual quality + WebView lifecycle
interactions (must not freeze the control UI — `onPause` on a WebView pauses
JS timers, which is the point; verify the 1s poll resumes cleanly).
Verify (user's device, not measured here): debug build with
`setWebContentsDebuggingEnabled` (`MainActivity.java:121-123`, debug-only by
design) — log `document.hidden` transitions on background/screen-off;
Android Studio Profiler (CPU + GPU) during 60 s visible-idle-connected vs
`prefers-reduced-motion` forced, then screen-off 5 min with
`adb shell dumpsys batterystats` before/after; repeat after the fix.
Agree/challenge: **agrees with RES-W-01** on mechanism and on fixes (a)(b);
the Android blur is cheaper per pass (8px vs 22px) but broader (always-on
panels), so RES-W-01 fix (c) needs the Android-scoped variant above.

ID: RES-A-02 | Platform: Android | Severity: High
Evidence: `TodnetVpnService.pollStatusLoop` (`TodnetVpnService.java:234-299`),
started as a daemon thread in `onCreate` (`:308-310`) for the service's whole
life. Idle branch (`:236-243`): `Thread.sleep(1000)` + volatile check,
forever, whenever `tunnelActive` is false. Active branch (every ~5 s):
`nativeEnsureStarted()` JNI (`:245` → `LIFECYCLE` lock + `PORT` check,
`lib.rs:461-466` — cheap but a JNI round-trip into a locked section),
`nativeApiToken()` JNI allocating a fresh string (`:249`, `lib.rs:339-346`),
a loopback `HttpURLConnection` to `/api/status` (`:250-264`, connect/read
timeouts 3 s), `JSONObject` parse (`:265`), and — the expensive part — on
`connected` an **unconditional** `promoteForeground()` (`:275-276`) →
`ensureChannel()` (`getSystemService` + `createNotificationChannel`, `:64-73`)
+ `buildNotification()` (new `Intent`, `PendingIntent.getActivity(
FLAG_UPDATE_CURRENT)`, `:75-90`) + `startForeground(...)` binder call
(`:92-105`). The connecting/blocked branch guards with `!isForeground`
(`:278-280`); the connected branch does not, and `establishTunnel` already
promoted (`:160`), so while connected this rebuild+IPC repeats every 5 s
(~720/hour, arithmetic) for as long as the tunnel and service live.
Compounding: Java `tunnelActive` is never cleared by a Rust-side disconnect
(REL-A-06 — set `:163`, cleared only in `closeTunnel()` `:430-431`), so after
the first connect of the process's life the poller **never returns to the
idle branch**: a permanent 5 s JNI+HTTP+JSON wakeup cadence (demote branch
then no-ops, `:107-112`) until the service is destroyed — which
`MainActivity.onDestroy` only triggers when `isFinishing()` and not
keep-alive (`MainActivity.java:412-415`), i.e. not on mere backgrounding.
Status: Confirmed (code); per-wake cost in mAh **not measured — requires
user's device**.
User impact: The app's own largest background wakeup source while connected:
every 5 s the AP wakes the app process, crosses JNI twice, runs a loopback
HTTP round-trip on one of the 2 shared Tokio workers, and makes two binder
calls into `system_server` (channel + foreground-service update) to re-post
an identical notification. None of this needs the radio (loopback), but on a
phone an unsynchronized 5 s cadence in the app process + `system_server`
work is exactly what prevents clean deep-idle residency between packets.
Suggested fix: (a) promote only on state/text *change* (cache last text +
`isForeground`, mirroring the connecting branch's guard) — `startForeground`
with an unchanged notification is a no-op the code currently pays full price
for; (b) drop the per-iteration `nativeEnsureStarted()` (PORT is stable once
booted; if boot is the concern, gate on `port==0` in Java or move the check
into the token call) and cache the API token instead of a JNI string per
iteration; (c) lengthen the connected-state poll to 15–30 s or drive it from
a Rust→Java state callback on transitions only (the architecture already has
Rust→Java JNI for protect/establish, `lib.rs:90-227`); (d) clear
`tunnelActive` on Rust disconnect (REL-A-06's fix removes this poller's
stuck-active mode entirely). Effort: S–M | Risk: notification staleness if
the change-gate misses a transition — gate on `(state, country, blocked)`
tuple, same keys the poller already reads. | Verify (user's device):
`adb shell dumpsys batterystats --reset`, connect, screen off 10 min,
`adb shell dumpsys batterystats org.todnet.rust` + Android Studio Energy
Profiler wakeup/lock traces; count `startForeground` calls/hour before/after
(logcat or a debug counter). Agree/challenge: this is the Android analog of
RES-W-05 (perpetual native timer) but materially heavier — RES-W-05's fix
(raise interval / event-drive) applies with (a)–(c) as the Android forms.

ID: RES-A-03 | Platform: both (Android impact) | Severity: Medium
Evidence: The 1s poller lives in **JS inside the WebView** — `app.js:2059`
(`setInterval` → `refreshState()`, guarded by `document.hidden` +
`pollInFlight` latch `:344-349`); not a Java `Handler`, not a Rust timer.
Per poll, Rust `handle_state` (`server.rs:549-588`): `engine.status()`
(clone incl. ≤12 route events), `settings.get()` full clone,
`s.inner.lock()` across `note_live_quota` + `account_views` string clones,
`location_cache.lock()` + **`locations.clone()`** (33 entries), then full
JSON serialisation (status+settings+accounts+all locations; `Location` is 6
short fields, `types.rs:30-42` — payload is small-KB class, loopback, so the
cost is wakeups/CPU, not data). Android deltas vs RES-W-02: (a) a **second**
independent 1 Hz JS interval for the session clock (`app.js:1198-1203`) with
**no `document.hidden` guard** — it evaluates `state.status` every second
even backgrounded (writing `setText` whenever connected, `:114-116` gated
per RES-W Checked-OK); (b) the Rust handler runs on **one of 2** Tokio
workers (`lib.rs:517-519`) shared with the TUN pump, DoH warm-up and TLS —
a slow poll (GC-less but allocation-heavy: 33-entry clone + JSON each second)
directly competes with data-path scheduling in a way a desktop never feels;
(c) background/screen-off behaviour rests entirely on Chromium's
`document.hidden` (no `webView.onPause()` wiring — RES-A-01 evidence): when
hidden, the fetch is skipped but both timers still fire in the renderer
process, which then wakes the app process's Axum only if Chromium un-throttles
— **not measured, requires device**; (d) quota persistence on this path is
correctly throttled to 60 s and saved off-lock (`server.rs:597-638`), but the
save still executes **on a Tokio worker** (accounts JSON + per-account secret
files, the latter via Keystore JNI when the service is registered) — off-lock
is not off-worker on a 2-worker phone runtime. The 5 s endpoint timeout vs
1 s cadence is handled by the latch (`app.js:344-349`); no poll stacking.
Status: Confirmed (code); screen-off timer behaviour Hypothesis pending
device (same probe as RES-A-01).
User impact: Visible-idle: 2 unsynchronized 1 Hz wakes/s across two processes
(renderer timer → loopback HTTP → app process) forever, for zero new
information in steady state — on battery this blocks timer coalescing, and
with the tunnel connected the session-clock interval writes the DOM every
second even if the user has switched to the Logs view (it gates on
`activeView==='vpn'`, `:1200`, so only while on Home — still the default
view). Backgrounded: protection depends wholly on unverified Chromium
semantics.
Suggested fix: RES-W-02 (a) omit unchanged `locations` (revision-gated),
(b) fold the session clock into the state tick, (c) back off to ~5 s when
disconnected-and-unchanged — plus the Android forms: (d) add the
`document.hidden` guard to the session timer (or fold it per (b)), and
(e) run the quota snapshot `save()` via `spawn_blocking` so Keystore/file
I/O never parks a data-path worker. Effort: S–M | Risk: RES-W-02's
revision edge cases; (e) is mechanical. | Verify (user's device): visible
idle 60 s pinned to Todnet processes in Android Studio CPU profiler
(renderer + app), then background/screen-off 5 min battery stats; `curl`
`/api/state` ×10 payload diff for (a). Agree/challenge: **agrees with
RES-W-02**, amplified by (a)/(b)/(d) above; disagrees only in emphasis — on
Android the payload bytes are loopback-free, the scheduling contention on
2 workers is the real delta.

ID: RES-A-04 | Platform: both (Android impact) | Severity: Medium
Evidence: H2 periodic PING every 30 s (`masque.rs:687-688`, `Skip` missed
ticks — good), 25 s timeout (`:684`); edge-socket TCP keepalive 30 s idle /
10 s interval (`:420-422`); pass renewal ~every 8 min (`engine.rs:2029-2031`
comment: pass valid ~10 min; renew at exp−120 s). Arithmetic (labelled):
30 s cadence = 120 pings/hour = 2,880/day on an idle connected tunnel,
screen on or off, each ping forcing a radio promotion + ACK round-trip (downlink
leg) — `MissedTickBehavior::Skip` prevents catch-up bursts after Doze, which
is correct. The TCP keepalive probes are expected to stay suppressed while
H2 pings succeed (ping data resets the idle timer), but if the Tokio timer is
Doze-deferred beyond 30 s the kernel probe cadence (10 s) becomes the floor
— the two mechanisms' interaction on Android is unmeasured. RES-W/SPD-W
assessed the PING as "negligible bandwidth" (03 Checked-OK, 05) — correct for
bytes, but on cellular the cost unit is radio promotion/tail energy per
wakeup, not bytes, and 30 s sits just past typical LTE RRC inactivity tails
(carrier-dependent — mechanism present, magnitude **not measured — requires
user's device**).
Status: Confirmed (cadence); "30 s ping keeps the radio hot" Likely;
magnitude Hypothesis (carrier/OEM dependent).
User impact: An idle-but-connected tunnel (the normal overnight/background
state) wakes the modem ~120×/hour, plausibly preventing deep RRC idle/DRX
between pings — for a VPN this is the classic idle-drain shape, and it is
invisible in bandwidth terms. Mitigating facts, verified: one shared edge
connection carries all flows (no per-app sockets), renewals are ~8-min
cadence, DNS is coalesced/cached (`tun/dns.rs:35-36,510-553` per 04), and
forced probes on handover (`engine.rs:2530-2534`) replace blind retries.
Suggested fix: measure first (Verify), then consider an Android-adaptive
periodic ping (e.g. 60–120 s) — the edge closes idle sessions after "a few
minutes" (`masque.rs:666-669`), so the safe ceiling is device/edge-specific,
not a guess; and align the TCP keepalive `with_time` above the H2 period
(e.g. 90 s) so the kernel layer is purely a dead-peer backstop, never the
metronome. Effort: S (constants) but M overall (needs device validation per
carrier). | Risk: too-long a period lets the edge reap the idle session →
rebuild churn (radio + failed first flows) worse than the ping cost. |
Verify (user's device): `adb shell dumpsys batterystats --reset`; connected,
screen off, no user traffic 30 min; `adb shell dumpsys batterystats
org.todnet.rust` modem/radio-usage lines + Android Studio Energy Profiler;
repeat with a debug build at 30 s vs 120 s ping. Agree/challenge: **challenges
SPD-W/RES-W's "negligible" framing for Android** — negligible bytes, non-trivial
wakeup cadence; agrees the debounce/Skip design itself is sound.

ID: RES-A-05 | Platform: Android | Severity: Medium
Evidence: Data-path wakeups are per-packet by design (userspace VPN): `AndroidDevice`
parks on epoll readiness (`poll_read` `tun/android.rs:132-164` — reads
straight into the caller's buffer, no per-packet heap copy; `poll_write`
`:167-211` non-blocking via `AsyncFd` — both Checked-OK in 04). Resource
edges are in the refusal path: `handle_udp_android` emits an ICMP
port-unreachable **per datagram with no throttle** (`:627-641`), where Windows
rate-limits to 1/200 ms/flow precisely because a QUIC/WebRTC flow would
otherwise emit (and contend on the writer lock) per packet (`tun/mod.rs:1649-1671`,
per SPD-A-08). Each Android emit takes the shared writer mutex
(`:224,227`) and, on `WouldBlock`, blocks inline in `libc::poll(20 ms)` up to
5 tries (`:226-257`) — up to ~100 ms of a Tokio worker per refusal under
backpressure (arithmetic: 5×20 ms), on a runtime with only 2 workers
(`lib.rs:517-519`) — and under a flood each emission also evaluates eager
`format!` debug args (`:250-263`, RES-A-07). Sinkholed-IPv6 UDP gets an
explicit ICMPv6 (`:597-620`); TCP/IPv6 is silently dropped (`:474-481`,
REL-A-13 — fallback timing unmeasured, no extra wakeups).
Status: Confirmed (structure/constants, via SPD-A-07/08 re-verified);
stall incidence Likely rare (needs TUN-fd backpressure + UDP flood).
User impact: A WebRTC/media app or QUIC retry loop generates an unbounded
stream of ICMP writes, each a mutex acquisition + potential 100 ms worker
park — delaying unrelated flows scheduled on the same worker and burning CPU
on packets nobody needs (the app only needs the first refusal to fall back
to TCP). Plasma case: screen-off + a misbehaving UDP app = wakeups with zero
user benefit.
Suggested fix: port the Windows 200 ms/flow refusal throttle
(`tun/mod.rs:1654-1666`) into `handle_udp_android` (Effort S), and make
`AndroidEmitter::emit` drop-on-WouldBlock (or `spawn_blocking`/bounded queue)
instead of inline polling (Effort S–M). | Risk: first-refusal fast-fail
(SPD-W-10 intent) is preserved by the throttle's first-packet exemption.
| Verify (user's device): bulk download while a UDP app floods a non-DNS
port; Android Studio thread traces for `todnet-rt` workers parked in `poll`;
count refusal log lines during a WebRTC call before/after. (Resource half of
SPD-A-07/08; throughput half stays with 04.)

ID: RES-A-06 | Platform: Android/both | Severity: Medium
Evidence: Thread/fd/memory accounting from code: (a) runtime is 2 named
workers (`lib.rs:517-519`, `enable_all()` `:520`) with **no explicit
`max_blocking_threads`** in code — the blocking pool therefore grows on
demand up to Tokio's default; `spawn_blocking` sites on Android: TUN
establish hook (`tun/android.rs:82`), per-bypass-dial protect (`engine.rs:257`),
processes listing (`server.rs:1861`, returns empty fast on Android per
REL-A-08). Blocking threads park idle but each is a live thread + stack.
(b) Java side threads: service `statusThread` daemon (`TodnetVpnService.java:308-310`,
life-of-service), one-shot `nativeStart` thread (`MainActivity.java:201`),
one-shot tile-tap threads (`TodnetTileService.java:54`); WebView/Chromium
threads are the provider's, in separate processes (unmeasured). (c) flow
tasks: `forward_loop_android` spawns an **uncapped** task per accepted
stream (`tun/android.rs:429-438`), reaped opportunistically via
`try_join_next` sweep per accept (`:423`) — long-lived flows accumulate;
tunnelled flows are indirectly capped by the 128-permit MASQUE semaphore
(`masque.rs:829`), direct/bypass flows are not (inert on Android per
REL-A-08, so the practical cap holds today). Per-flow live memory:
`copy_counted` 16 KiB heap buffer per direction (`stats.rs:174-179`, 32 KiB/
spliced pair — arithmetic), `TunnelConn` H2 buffering bounded by the Android
1 MiB/8 MiB windows (`masque.rs:298-299`), ipstack buffers configured at
256 KiB read/unacked (`tun/android.rs:340-343`; per-flow vs per-stack
semantics are inside the external crate — not asserted). (d) fds: TUN fd
held as reader-clone + writer (`:301-304`), 1 epoll instance per `AsyncFd`,
1 edge socket, ≤2 pooled DoH conns (`tun/dns.rs:68-70`), 2 loopback
listeners in proxy mode — all bounded. (e) leaks across recreation:
`configChanges` (`AndroidManifest.xml:28`) avoids Activity recreation on
rotation/density; `PORT` idempotence (`lib.rs:464-466`) prevents a second
runtime; `nativeStop` clears `SERVICE` + hooks (`lib.rs:662-668`) but not
`APP_CONTEXT_REF`/`VM_PTR` (process-lifetime by design, one global ref).
WebView is destroyed in `onDestroy` (`MainActivity.java:405-409`) even when
the runtime is kept alive — renderer memory releases, Rust stays.
Status: Confirmed (structure); RSS/thread counts **not measured — requires
user's device**.
User impact: Steady-state footprint is dominated by things this code doesn't
control (WebView renderer + GPU processes, typically the largest RSS in the
app on Android — unmeasured here) plus the 8.86 MiB `.so` mapped pages
actually touched. The code-controllable risks are the unbounded-by-default
blocking pool (each `spawn_blocking` under churn leaves a parked thread) and
unbounded flow tasks under a pathological local app — both slow-growth
shapes a user notices as "Todnet got sluggish / phone warm after hours",
not startup cost.
Suggested fix: set an explicit small blocking budget on Android
(`max_blocking_threads`, e.g. 8–16 — the pool's jobs are establish/protect,
both short); cap concurrent TUN flow tasks (reject/queue beyond a few
hundred — defence in depth, RES-W-09's fix ported). Effort: S | Risk:
too-small blocking pool queues establishes behind a stuck protect call —
sizes above are comfortably over the 2 known jobs. | Verify (user's
device): `adb shell dumpsys meminfo org.todnet.rust` (app + WebView
processes listed separately in priorities), `/proc/<pid>/status` Threads
count after 1 h browsing + a connect/disconnect cycle ×10; expect flat.

ID: RES-A-07 | Platform: both (Android impact) | Severity: Medium
Evidence: `log.rs:319-392` (`push`) is shared verbatim: RFC3339 timestamp
format, global mutex, entry clone for sinks, **`file.metadata()` syscall per
record** (`:343-348`), then `writeln!` + **`flush()` per record while holding
the mutex** (`:381-387`). `debug_at` checks `VERBOSE_FAST` (`:248-253`) but
callers evaluate `format!(...)` eagerly — every `debug_at(format!(…))` site
allocates even with verbose off (default off, `settings.rs:82`): Android
sites include per-flow refusal lines (`tun/android.rs:476-479,488-491`),
emitter failures (`:250-263`), per-DNS-query lines (RES-W-03 inventory).
Android delta: the file is `app.log` in internal storage
(`/data/data/<pkg>/files/todnet/`, `lib.rs:510-512,561-569`, enabled by
default per `settings.rs:90-92`), rotation at 8 MiB + one
`.old` (`log.rs:109-111` — bounded, Checked-OK); each `flush()` is a write
syscall to flash-backed storage (not `fsync` — no power-loss guarantee
claimed, but a syscall + page-cache dirtying per record), and the lock
serialises against the TUN pump's debug calls on the same 2-worker runtime —
under the RES-A-05 refusal storm, log I/O and emit retries compound.
Status: Confirmed (code); storm-rate impact Likely (needs field rates).
User impact: Normally invisible. Under verbose logging or a refusing
resolver/edge/UDP storm, logging becomes synchronised flash I/O on
data-path-adjacent threads: flow-setup/DNS latency jitter plus allocator
churn from discarded `format!` strings at default level on every flow/query.
Suggested fix: RES-W-03's, unchanged: lazy debug macros (check
`VERBOSE_FAST` before evaluating args), metadata every N records (track
bytes-written in `State`), `BufWriter` for INFO with flush on WARN+ and
panic hook. Effort: M | Risk: crash loses buffered INFO tail (acceptable,
documented in RES-W-03). | Verify (user's device): verbose on, TUN
connected, UDP-flood app running; count `app.log` lines/s + flow-setup
latency distribution before/after; `cargo test -p tod-core log::` stays
green (host tests exist, `log.rs:473-555`). Agree/challenge: **agrees with
RES-W-03 fully**; the Android delta is contention surface (2 workers) and
flash, not the mechanism.

ID: RES-A-08 | Platform: Android | Severity: Low
Evidence: Measured (header): APK 9,557,759 B with the 9,287,312 B `.so` as a
**STORED** (uncompressed) zip entry — `jar uf0` at `build-apk.ps1:180-183`,
required because `extractNativeLibs="false"` (`AndroidManifest.xml:20`)
makes the loader mmap the library straight from the APK (the prior
`CompressionLevel::NoCompression` path wrote a deflated entry and failed
install — `git log ec2929d`). 16 KiB alignment is enforced twice: ELF
LOAD check (`build-apk.ps1:106-117`) and `zipalign -P 16` (`:204-209`). Dex
is 29,520 B uncompressed; resources+manifest+icons ≈ 150 KB. One ABI per
APK (`-Abi` param, `build-apk.ps1:13,57-64`) — no multi-ABI bloat in a
single download. `dist/` history shows the APK roughly doubling across
1.3.10→1.3.17 (header table). Release profile is lean (`strip`, LTO,
`codegen-units=1`, `Cargo.toml:59-64` — same as RES-W-10).
Status: Confirmed (measured entry sizes + build script); the startup
benefit of STORED vs deflate+extract is **not measured — requires device**.
User impact: Sideloaders on metered connections or low-storage phones pay
~9.6 MB instead of roughly half that for the same code (deflate ratio
inferable from the 1.3.10-era artifact class, not measured for current
code); in exchange, install does no decompress+extract write of a 9.3 MB
library and cold library load is page-faults from an aligned mmap rather
than an extraction copy. On a modern phone the download delta likely
dominates the one-time install CPU saved; per-launch load savings are real
but small (mmap vs already-extracted `.so` in page cache after first run).
Suggested fix: keep STORED for the sideload script (correctness first,
documented tradeoff), but record the one-line rationale + measured sizes in
release notes; if a Play/AAB channel is ever added, ABI splits + delivery
compression recover the download cost without touching the sideload path.
Effort: S (docs) | Risk: none for docs; L for a delivery change. | Verify:
install both variants on device, `am start -W` cold ×5 (RES-A-11 recipe) +
install wall-time; expect STORED ≈ faster install-to-first-paint, ≈2×
download. Agree/challenge: extends RES-W-10 — Windows' "zip ratio does the
work" does not transfer; Android deliberately forgoes compression for load
path, which is defensible but should be a stated decision, not an accident
of a failed-install fix.

ID: RES-A-09 | Platform: Android | Severity: Low
Evidence: Rebuild offline-pause loop (`engine.rs:2048-2054`): while
`network_available==false`, a Tokio worker sleeps 250 ms, re-checks the
generation lock + atomic flag, and pushes `budget_end` out by 250 ms — by
design the budget **never expires** while paused (REL-A-03: if the flag
latches false on a handover race, this loop runs indefinitely, status stuck
in `Connecting`, 4 wakeups/s = 14,400/hour arithmetic on one worker, plus a
generation-lock acquisition per iteration contending with status
publication). The flag is only ever set by Android JNI
(`lib.rs:272,285`; `engine.rs:2530-2534` — available-path also fires a probe;
the lost-path has no wakeup channel, hence polling). No `Notify`/watch exists
for the flag.
Status: Confirmed (code); indefinite-pause trigger is REL-A-03's (Likely on
device).
User impact: In the healthy case (brief airplane/dead-zone) this is a
transient 4 Hz worker tick for seconds — negligible. In the latched-false
case it converts a correctness bug into a perpetual 4 Hz wakeup on a phone
that believes it is offline-idle — small but exactly wrong-direction for
battery, and it masks itself because nothing else happens (no dials, no log
spam).
Suggested fix: replace the poll with a `watch<bool>`/`Notify` signalled from
`set_network_available` (the setter already centralises both transitions,
`engine.rs:2530-2535`), keeping the generation check on wake. Effort: S |
Risk: Low (semantics preserved; wake latency improves from ≤250 ms to ~0).
| Verify: unit-level (flag flip wakes the loop) + device airplane-mode
mid-rebuild: worker wakeups in profiler drop to ~0 while paused.
Agree/challenge: resource face of REL-A-03/SPD-A-09; RES-W-05's inventory
already noted this loop is inert on Windows (flag never cleared there) —
on Android it is live code and should be event-driven like the network
callback that feeds it.

ID: RES-A-10 | Platform: Android/both | Severity: Low
Evidence: Pass renewal (`engine.rs:2324-2462`) sleeps in ≤300 s slices to
exp−120 s, then on failure retries every **30 s flat** (`:2436,2443`), each
attempt `fetch_pass_with_retry` under a 15 s outer timeout (`:2369-2372`; the
retry helper itself makes up to 3 tries with 500 ms/1 s sleeps against a
30 s-timeout client, `:2907-2943` per 01/03). The renewal task has **no
`network_available` gate** (grep: the flag is read only in the rebuild pause
loop `:2048` and setter) — while the device is offline/airplane-mode (or the
rebuild pause in RES-A-09 applies), renewal keeps attempting Guardian HTTPS
every 30 s (each doomed attempt still costs DNS/connect timeouts on the
physical path — self-excluded from the TUN, `TodnetVpnService.java:149`),
and a `Retry-After` from Guardian is parsed but never honoured as a delay
(REL-W-10, agreed in 02). Under Doze, Tokio timers defer, bounding the real
cadence — magnitude **not measured**.
Status: Confirmed (code); energy cost Likely small (one bounded HTTPS
attempt per 30 s only while failing).
User impact: During long offline periods with a tunnel session technically
alive (screen off, airplane, dead zone), the phone wakes its radio for
Guardian attempts that cannot succeed, ~120/hour arithmetic while failing,
plus a warn-log flush per failure (RES-A-07 compounding). Healthy-path cost
is one fetch per ~8 min — negligible.
Suggested fix: gate renewal retries on `network_available` (same signal as
RES-A-09 — ideally the same watch channel), honour `Retry-After` capped,
and back off exponentially (30 s → 5 min cap) while failing. Effort: S |
Risk: Low (renewal is wall-clock based and catches up on wake per
`engine.rs:2355-2368` — gating only delays doomed attempts). | Verify:
airplane mode mid-session with verbose logs: no Guardian attempts while
offline; reconnect → renewal lands within one backoff step.
Agree/challenge: agrees RES-W-10's reliability framing; adds the Android
energy face RES-W assessed as negligible on desktop mains/battery-plugged
assumptions — on cellular-idle it is a real (if small) radio wake.

ID: RES-A-11 | Platform: Android | Severity: Low
Evidence: Cold-start chain, all verified: process start → `System.loadLibrary`
(static init, `MainActivity.java:42-44`; also attempted in
`TodnetVpnService.java:36-42` and `TodnetTileService.java:15-21` — same-process
no-ops after the first) → `onCreate` builds the `WebView` on the UI thread
(`MainActivity.java:114-188`, background pre-painted to match the boot theme,
`:120` + `res/values/styles.xml`) → `nativeStart()` on a fresh worker thread
(`:201`) → JNI `LIFECYCLE` lock, panic hook, `getFilesDir` (`lib.rs:461-512`)
→ 2-worker runtime (`:517-522`) → `block_on` disk loads: settings store,
accounts load + `locations.json` snapshot (`server.rs:296-338`, explicitly
no network `:358-368`), loopback `serve()` bind, detached auto-connect only
if VPN consent pre-granted (`lib.rs:594-605`) → port returned →
`loadUrl` with `X-Todnet-Boot` (`MainActivity.java:207-224`) → first UI
paint; the service is started silently only if consent already exists
(`:218-224`). So first *content* paint waits for: library mmap (STORED,
RES-A-08) + WebView-object creation (Chromium provider process spawn —
outside this code, normally the dominant term) + settings/accounts/
locations disk reads + loopback bind. There is no pre-window subprocess
sequence (contrast RES-W-08) and no eager network. Always-On/service-only
restart boots Rust with **no WebView at all** (`TodnetVpnService.java:371-384`
→ `nativeEnsureStarted`, `lib.rs:445-450`) — the cheap path stays cheap.
Exit side: `onDestroy` destroys the WebView synchronously on the UI thread
(`MainActivity.java:405-409`) and spawns `nativeStop` on a thread (`:414`) —
exit jank, not startup.
Status: Confirmed (ordering); phase timings **not measured — requires
user's device**.
User impact: Typical cold start is bounded below by WebView-process creation
(unavoidable for this architecture, and shared with every WebView app) plus
small disk reads; nothing in the Rust boot path (no network, no subprocesses)
should dominate. The one user-visible wart: the window shows the themed
blank background from `onCreate` until `loadUrl`'s first paint, i.e. splash
duration = nativeStart duration — correct behaviour, but on a slow/flash-
loaded phone with a large `app.log`/accounts file it is the whole perceived
startup.
Suggested fix: none required structurally. Optionally, start the runtime
from a `Application.onCreate`/content-provider hook so JNI boot overlaps
Chromium provider init (already overlapped with WebView *object* creation —
marginal). Skip speculative optimisation until measured. Effort: S
(measure) | Risk: none. | Verify (exact recipe, user's device, ×5 each):
`adb shell am force-stop org.todnet.rust`;
`adb shell am start -W -n org.todnet.rust/.MainActivity` (TotalTime);
correlate with `app.log` stamps (`Android control host starting`
`lib.rs:570-573`, `android control server on http://…` `:606-609`) via
Android Studio Device File Explorer; compare warm (recents) vs cold. Then
decide whether RES-A-01's JS/blur work or provider init dominates.

---

## Checked and OK (verified sound — do not re-investigate)

- **No wakelock, no battery-exemption games.** Grep over `apps/android` +
  crates: 0 hits for `WakeLock`/`PARTIAL_WAKE_LOCK`/
  `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS`; manifest permissions are INTERNET,
  POST_NOTIFICATIONS, FOREGROUND_SERVICE(+SPECIAL_USE) only
  (`AndroidManifest.xml:9-12`). The FGS (`specialUse`, property
  `vpn_tunnel`, `:49-54`) is promoted only with a live/connecting/blocked
  tunnel. Doze deferral of the timers above is a reliability topic (02/09),
  not a resource defect in this code.
- **No busy-spin in steady state.** TUN read/write park on `AsyncFd`
  readiness (`tun/android.rs:144-202` — `WouldBlock` re-enters
  `poll_read_ready` after `clear_ready()`, which pends correctly); accept
  loops block; the network watcher equivalent is a true event callback
  (`TodnetVpnService.java:311-359`); QS tile is panel/tap-driven only
  (`TodnetTileService.java:27-65`); Tokio timers use `MissedTickBehavior::Skip`
  throughout the keepalive (`masque.rs:688`).
- **Shared bounded caches transfer unchanged:** log ring 2,000 + 8 MiB file
  (+`.old`) (`log.rs:109-111`), throttle keys ≤4,096 (`:432`), DNS cache 512
  / in-flight 12 / setups 2 (`tun/dns.rs:35-70`), route events ≤12,
  latency cache evict-on-access (300 s TTL, no reaper), flag sample cache
  ≤33 countries × ~196 KiB worst case (256×192×4 B per sample,
  `flagbg.js:13-14,95-121`), shade-colour map cleared at 512 (`:176-178`),
  JS log records/DOM rows capped at 1,000 (`app.js:1741-1761`). Locations
  are a fixed ~33-entry snapshot (`types.rs:30-42`). No growth vector found
  in reviewed paths.
- **Renewal/keepalive healthy-path cadence is sane:** ~8 min renewal cycle
  (10 min pass, exp−120 s), 30 s H2 PING with debounce, probe escalation
  without duplicate pings (`masque.rs:726-756`), quota persistence throttled
  60 s off-lock (RES-W Checked-OK transfers; worker-placement caveat is
  RES-A-03(e)). Failure-path cadence is RES-A-10.
- **Android-specific frugality already in code:** 2 Tokio workers instead of
  one-per-core (`lib.rs:514-519` — comment states the battery/thread
  rationale); 16 KiB copy buffers (`stats.rs:173`); 1 MiB/8 MiB H2 windows
  vs 4/32 desktop (`masque.rs:296-299`); 64 KiB/256 KiB DoH windows
  (per 04); flag canvas DPR cap 1.25 (`flagbg.js:283`); exit probe skipped
  entirely in Android TUN (`engine.rs:1719-1732` per 04 — saves a full
  HTTPS probe per connect); proxy listeners not bound in TUN mode
  (`engine.rs:1378-1394`); `Builder.setBlocking(false)`
  (`TodnetVpnService.java:125`) so the kernel never parks a thread on the
  TUN fd; metered-ness left honest (`:126-127` comment — Data Saver quotas
  see VPN traffic, no radio-policy gaming).
- **Startup has no eager network and no pre-window subprocesses** (RES-A-11):
  `new_state` reads disk only (`server.rs:358-368`); locations paint from
  `locations.json`; auto-connect is a detached spawn gated on consent
  (`lib.rs:594-605`); service-only boot never constructs a WebView.
- **Dex/Java overhead is negligible:** 29,520 B dex, three small Java files,
  no AndroidX (system `Activity`/`WebView` only,
  `MainActivity.java:3-32`) — nothing to startup-optimise on the Java side.
- **JS rendering gates transfer from RES-W Checked-OK:** `pollInFlight`
  latch, `setText` no-op on unchanged text, signature-gated redraws,
  `setFlagBackground` early-return on unchanged country (`flagbg.js:384`).
  The waste on Android is wakeup/payload/blur scope (RES-A-01/03), not DOM
  churn.

## Cross-references (one line each, outside this lens)

- **REL-A-01:** process-death kill-switch window — the resource flip side is
  that an FGS-less restart costs a full re-boot + re-dial (radio burst);
  persistence fix there bounds both.
- **REL-A-02 / SPD-A-04:** cold QS-tile 6 s fd-acquire failure — resource
  face: 6 s of worker + radio-idle waiting for a hook that will never
  register; fail-fast proposed there also saves the wake.
- **REL-A-03:** latched `network_available=false` — RES-A-09 is its 4 Hz
  wakeup cost; fix jointly (event-drive the flag).
- **REL-A-06:** stuck Java `tunnelActive` — RES-A-02's never-idle poller is
  its direct resource consequence; one fix (Rust→Java disconnect callback)
  serves both.
- **REL-A-10 / SPD-A-01:** stale `latencyMs` — resource face is benign
  (probes are on-request, try-locked, skipped in TUN; `server.rs:2161-2198`);
  only the fix's added re-probing needs a radio budget (min-of-2 doubles a
  one-shot burst, still on-request only).
- **SPD-A-02/03:** ipstack 64 KiB window + 1 MiB H2 stream window ceilings —
  resource face noted in RES-A-06 (in-flight buffering bounds are the RAM
  justification for the small Android windows; raising them is a RAM/
  battery trade, not free speed).
- **SPD-A-05:** Android proxy mode routes nothing — also means RES-W-09's
  unbounded proxy tasks and the two loopback listeners cost ~nothing in the
  default TUN configuration.
- **SPD-A-07/08:** blocking emitter + unthrottled UDP ICMP — RES-A-05 is the
  CPU/wakeup half; throughput half stays with 04.
- **REL-W-10:** renewal `Retry-After` ignored — RES-A-10 adds the offline-
  gate/backoff energy face.
- **Platform (09):** Doze/App-Standby deferral mechanics behind every
  "deferred by Doze" caveat above; OEM process-kill behaviour behind
  REL-A-01; WebView provider version variance behind RES-A-01's blur cost
  on old provider builds.
- **UX (11):** RES-A-01/03 fixes trade animation smoothness/blur for battery
  — the visual call is theirs; battery-saver-mode flag behaviour may want a
  settings surface.

## Open questions (need user's device — exact recipes)

1. **Flag + blur cost, and screen-off behaviour (decides RES-A-01 severity):**
   connected, app visible/idle 60 s — Android Studio Profiler CPU+GPU with
   flag animating vs `prefers-reduced-motion`; then screen off 5 min. Does
   `document.hidden` fire in both cases on this WebView build? (Debug build
   only: `setWebContentsDebuggingEnabled` is debuggable-gated,
   `MainActivity.java:121-123`.) If rAF survives screen-off, RES-A-01 is
   Critical-class; if Chromium hides reliably, it is a visible-idle cost only.
2. **Java poller wake cost (RES-A-02):** `adb shell dumpsys batterystats
   --reset` → connect → screen off 10 min → `adb shell dumpsys batterystats
   org.todnet.rust`; count app + `system_server` wakeups. Compare after the
   promote-on-change fix.
3. **Radio idle behaviour (RES-A-04):** same batterystats capture, modem/
   radio-usage section, idle-connected 30 min screen-off; does the 30 s PING
   (debug-build variant at 120 s) change radio-active time on this carrier?
   Also establishes the edge's true idle-session lifetime ceiling.
4. **Memory footprint (RES-A-06):** `adb shell dumpsys meminfo
   org.todnet.rust` idle-disconnected vs connected vs after 1 h browsing;
   note the WebView renderer/GPU processes separately (Studio Profiler →
   Memory). Any growth points at a cache this review bounded on paper.
5. **Cold start (RES-A-11):** recipe in RES-A-11 Verify. Determines whether
   anything Rust-side is worth optimising at all.
6. **APK load tradeoff (RES-A-08):** time install + cold `am start -W`
   for STORED vs a deflate+extract experimental build on the same device.
7. **WebView data growth (RES-W-06 analog):** Android Studio Device File
   Explorer sizes for the app's `app_webview/` + cache dirs after weeks of
   use; release builds (`debuggable=false`) can't be `run-as` — use a debug
   build or the profiler's allocation view. Determines whether a cache-size
   bound is needed.
8. **5 s poll actually firing while backgrounded:** with the app
   backgrounded and screen off, do `/api/status` handler invocations appear
   in `app.log` timestamps at 5 s cadence (FGS process alive) or Doze-clumped?
   Settles how much of RES-A-02 the platform already mitigates.

*End of report 06. All line references verified against the working tree
this review. Areas marked not-measured were not measurable read-only without
a device; recipes are given per finding rather than invented numbers.*
