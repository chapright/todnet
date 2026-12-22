# Todnet — Reliability Review 02 (Android lens)

**Scope:** shared Rust core (`tod-net` engine/MASQUE/latency + TUN, `tod-api`,
`tod-core`, `tod-auth` timeouts) and the Android shell (JNI bridge, Java
hosts, QS tile, manifest, `tun/android.rs`), judged from the Android user's
perspective. Reliability only. Builds on `00-architecture-map.md`; explicitly
challenges `01-reliability-windows.md` (REL-W) where shared code behaves
differently on Android. Review-only; the only write is this report. No
device/emulator was used and no network settings were changed — every
device-dependent claim is marked accordingly, and no numbers were invented.

**Files reviewed (full reads unless noted):**
`apps/android/src/lib.rs`, `apps/android/java/org/todnet/rust/MainActivity.java`,
`TodnetVpnService.java`, `TodnetTileService.java`, `apps/android/AndroidManifest.xml`;
`crates/tod-net/src/tun/android.rs` (full), `tun/mod.rs` (TunHandle, hook,
Windows contrast sections), `tun/icmp.rs` (full), `tun/dns.rs` (constants),
`engine.rs` (Dialer, connect/cancel, `connect_inner`, death/rebuild/renewal/
disconnect/tunnel-lost, exit probe), `masque.rs` (normalize, edge dial,
keepalive/probe, CONNECT open), `latency.rs` (full), `process_bypass.rs`
(Android hooks + non-Windows stubs), `sysproxy.rs` (non-Windows stub);
`crates/tod-api/src/server.rs` (connect/cancel/disconnect, auth refresh,
locations/latency scheduling, processes, `maybe_auto_connect`, serve);
`crates/tod-auth/src/lib.rs`; `crates/tod-core/src/settings.rs` (defaults);
`Cargo.toml` (release profile); `ui/js/api.js` (timeouts), `ui/js/app.js`
(connect/permission, latency display, route events, bypass UI — targeted).

**Skipped + reason:** `ui/app.css` and bulk of `app.js` (UX expert);
`res/` values/styles and icons (UX/PLT); `tools/build-apk.ps1` and CI YAML
(CQ expert; manifest read directly); Keystore internals in
`TodnetVpnService.java:174-227` seen in context only (SEC expert);
`Cargo.lock`; Windows-only lifecycle code except where contrast proves an
Android difference. **Not run:** any build/test (`cargo check` on the host
would not compile the `cfg(target_os="android")` paths that matter here, and
the tree is dirty) — stated plainly rather than implied.

**Measured (read-only greps this review):** `VALIDATED`/`NET_CAPABILITY`/`getActiveNetwork`/`requestNetwork`: 0 hits in
`apps/android`; `set_network_available` callers: Android JNI only;
`ConnState::Disconnecting` assignments in crates: none (declaration only,
`types.rs:11,21`); `provide_tun_fd` Java callers: none (parked-fd path is
dead code); `startService` in `TodnetTileService.java`: none.

---

## Agreement / challenge summary vs 01-reliability-windows.md

| REL-W | Android verdict | One-line why |
|---|---|---|
| 01 Guardian-through-dead-tunnel pinning | **Disagree (different)** | Android process is excluded from its own TUN (`addDisallowedApplication(self)`, `TodnetVpnService.java:149`), so Guardian/renewal go physical — no pins needed; the shape returns only if self-exclusion throws (REL-A-05). |
| 02 `network_available` flag | **Partly disagree** | Android has the flag and rebuild pause (`lib.rs:272,285`; `engine.rs:2048-2054`), but `onLost` is unconditional and captive portals are invisible to it (REL-A-03/04). |
| 03 TUN forwarder death unnotified | **Agree it was Windows-only** | Android has the hook the Windows report asked for (`tun/mod.rs:956-973`, called `tun/android.rs:446-455`); residual blocked-state flaw is REL-A-07. |
| 04 Single-instance/headless | **Disagree / N-A** | One process, no second headless copy; multiple entry points are serialized by `LIFECYCLE` (`lib.rs:461`), but a tile boot never starts the service (REL-A-02). |
| 05 Kill-switch fail-open | **Agree, different mechanism** | No system-proxy layer exists on Android (`sysproxy.rs:104-111` no-op); the block lives only inside the live `VpnService` fd/process (REL-A-01). |
| 06 502 prohibited, no rotation/surfacing | **Agree, Android surfacing is thinner** | Android TUN logs a throttled INFO "expected" line only (`tun/android.rs:533-540`); lead (b) is REL-A-09. |
| 07 `Disconnecting` never assigned | **Agree (shared)** | Still declaration-only; Android tile maps it to "connecting" (`lib.rs:377`) — a dead branch (checked ✓). |
| 08 Cancel not raced vs TUN start | **Agree (shared), Android worse** | Android adds a cancel-blind 6 s fd-acquire inside `start_tun` (REL-A-11). |
| 09 No overall connect deadline | **Agree (shared)** | Same unbounded phases plus Android's 6 s acquire; REL-A-11. |
| 10 Renewal Retry-After / generic error | **Agree (shared)** | Renewal fetch itself is *not* tunnel-pinned on Android (self-excluded) — timing differs, `Retry-After` ignoring is identical. |
| 11 Rotation cooldown burned pre-resolve | **Agree (shared)** | Stamp-then-abort at `engine.rs:783-790,820-832`; per-authority counter fragments the same way in TUN (authority is a dest tuple, `tun/android.rs:499-502`). |
| 12 Settings snapshot, not live | **Agree (shared)** | `ConnectConfig` snapshot (`server.rs:1328-1354`); on Android the one live-updated list (process bypass) is itself inert (REL-A-08). |
| 13 Stale latency snapshot | **Agree, Android worse + lead (a) resolved** | Probes are skipped for a whole TUN session (`server.rs:2166-2168`) even though self-exclusion would make them safe; `474ms` in default Android TUN must be `latencyMs`, not `exitLatencyMs` (REL-A-10). |
| 14 IPv6 sinkhole ordering/stale flag | **Disagree on ordering, agree on refusal asymmetry** | Builder installs `::/0` atomically at `establish()` (`TodnetVpnService.java:140-144`) — no sequential window; TCP-v6 refusal still has no explicit ICMP (REL-A-13). |
| 15 Rebuild budget overrun, no jitter | **Agree (shared)** | Identical loop (`engine.rs:2192-2196`); Android adds an unguarded re-resolve per attempt (`engine.rs:2291`). |
| 16 Quit-timeout recovery | **Disagree / N-A** | No quit path on Android; the analog is process death, covered by REL-A-01. |
| 17 Stale exit fields in rebuild | **Agree in code, mostly moot on Android** | `exit_*` are never populated in Android TUN (probe skipped, `engine.rs:1720-1732`), so there is nothing stale to show in the default mode. |
| 18 Corrupt restore-file handling | **Disagree / N-A** | Windows-only suppressed-route records; Android routes die with the fd. |
| 19 Elevation relaunch race | **Disagree / N-A** | Android analog is the consent-continuation race (REL-A-12). |
| 20 Wake probe (headless) | **Android different** | No headless mode; wake/handover detection rides the network callback + forced probe (`engine.rs:2530-2534`) — when the service exists (REL-A-02/03). Doze deferral itself is expert 09's. |

---

## Findings (ordered by severity)

ID: REL-A-01 | Platform: Android | Severity: High
Evidence: The kill-switch block exists only while the single app process and
its TUN fd live. One process hosts Activity + service + Rust lib
(`AndroidManifest.xml:49-58`, no separate process); `panic="abort"`
(`Cargo.toml:64`) makes any Rust panic a whole-process death; the fd is
owned by Rust (`tun/android.rs:301-305`) and the kernel drops the TUN
interface and its routes with it. Restart does not restore the tunnel by
default: `onStartCommand` returns `START_STICKY` only when the Java
`tunnelActive` flag is set (`TodnetVpnService.java:395`), the restart boots
Rust via `nativeEnsureStarted` (`:377-384` → `lib.rs:598-599`), and
`maybe_auto_connect` returns immediately unless the user opted in
(`server.rs:2610-2612`; `auto_connect` defaults false, `settings.rs:84`).
Sub-case: pump death *while draining* (blocked) drops the stack/device,
closing the fd, yet the notify path re-enters `tunnel_lost_inner` which can
publish `blocked=true` over the corpse (`tun/android.rs:411-414`;
`engine.rs:2590-2613`).
Status: Confirmed (code); OEM-kill/restart delivery timing Likely, device-dependent.
User impact: With the kill switch on, an OEM battery kill, crash, or
force-stop silently reopens physical routing — the exact leak the switch
exists to prevent — and after a sticky restart the user is simply
disconnected (no notification, tile reads disconnected) until they reopen
the app and tap Connect. In the sub-case the UI/tile can claim "blocked"
while traffic flows physical.
Suggested fix: Persist an "intended connected (+kill switch)" marker at
publication, clear it only on explicit disconnect; on service restart
(sticky/Always-On/null-intent), if the marker is set, auto-reconnect
regardless of the `auto_connect` preference. In `tunnel_lost_inner`, when
the lost handle was already the blocked one, publish `blocked=false` +
Error instead of re-stamping blocked. | Effort: M | Risk of fix: surprise
reconnect on metered networks after a crash — bound it to the marker and
existing rapid-death rules. | Verify (needs user's device): enable kill
switch, connect, force-stop/kill the process (system settings), relaunch —
expect automatic reconnect to the previous location and no physical-only
window visible in a `dumpsys connectivity` capture; repeat with the pump
killed while blocked.

ID: REL-A-02 | Platform: Android | Severity: High
Evidence: `TodnetTileService.onClick` only calls `nativeEnsureStarted()` +
`nativeToggleConnection()` (`TodnetTileService.java:51-65`) — it never
starts `TodnetVpnService` and never requests VPN consent (grep: no
`startService`). The establish/protect hooks exist only after
`TodnetVpnService.onCreate` (`lib.rs:211-227`), so a cold-process tile tap
reaches `acquire_tun_file` with no hook and waits out its 6 s deadline
(`tun/android.rs:72-97`) before failing with "Android VPN service is not
ready yet; reconnect in a moment" (`tun/android.rs:285`). The toggle path
also bypasses the consent gate that `nativeStart` applies to auto-connect
(`lib.rs:537-549,598-605` vs `lib.rs:402` `connect_default`), and failure
is log-only (`lib.rs:403-407`) — the tile just flips back to inactive.
Same failure if the service was destroyed (`nativeUnregisterService`
clears the hooks, `lib.rs:244-248`) while the runtime survives.
Status: Confirmed.
User impact: The QS tile — presumably added precisely to connect without
opening the app — cannot make a first/cold TUN connection at all, and
fails silently (6 s of nothing, tile snaps back). It only works if the
Activity or Always-On already created the service in this process.
Suggested fix: In `onClick`, start `TodnetVpnService` (the tile is a
`Service`, so `startService` is available) before toggling when
`VpnService.prepare(...) == null`; when consent is missing, launch consent
via the tile's `startActivityAndCollapse` (or open the Activity) instead
of dialling. Clear the 6 s path by failing fast with a tile subtitle.
| Effort: S–M | Risk of fix: Low; service start is idempotent
(`onCreate` only registers hooks). | Verify (device): force-stop app,
pull down QS panel, tap tile — expect the tunnel to come up without
opening MainActivity; repeat after swiping the app from recents.

ID: REL-A-03 | Platform: Android | Severity: High
Evidence: `onLost` calls `nativeNetworkLost()` **unconditionally**
(`TodnetVpnService.java:344-353`), outside the `underlyingNetwork ==
network` guard that protects `underlyingNetwork`/`updateUnderlyingNetworks`.
So a handover where the new network's `onAvailable` lands first (setting
`underlyingNetwork`) and the old network's `onLost` lands second still
latches `network_available=false` in Rust (`lib.rs:285`). Nothing re-raises
it until a later `onAvailable`/new-network `onCapabilitiesChanged`/
`onLinkPropertiesChanged` (`TodnetVpnService.java:317-341`), while the
rebuild pause loop has no timeout and extends the budget forever
(`engine.rs:2048-2054`) — status sits in `Connecting` over a healthy new
network. Conversely the flag boots `true` (initial value,
`engine.rs:877`) and no initial `getActiveNetwork()` query exists, so a
service created while already offline starts un-paused.
Status: Confirmed code logic; callback-ordering trigger Likely (platform-defined ordering, no device to observe).
User impact: After a Wi-Fi↔mobile handover that races this way, the tunnel
appears stuck in `Connecting` indefinitely with traffic blackholed through
the still-up TUN (dialer has no session) until the user manually
disconnects/reconnects or another network event happens to fire.
Suggested fix: In `onLost`, only call `nativeNetworkLost()` when the lost
network *was* the underlying/default one (move it inside the guard); seed
the flag from `ConnectivityManager.getActiveNetwork()` at registration;
add a max pause (e.g. re-probe/try dial anyway after N minutes) so a
stale `false` self-heals. | Effort: S | Risk of fix: Low. | Verify
(device): connect on Wi-Fi, force handover to mobile data repeatedly
(airplane-toggle one radio, or disable Wi-Fi mid-session) — expect at most
one rebuild to `Connected` with no manual intervention and no indefinite
`Connecting` in `/api/state` polls.

ID: REL-A-04 | Platform: Android | Severity: High
Evidence: The callback never inspects capabilities: grep-verified 0 hits
for `NET_CAPABILITY`/`VALIDATED`/`requestNetwork` in `apps/android`;
`onCapabilitiesChanged` receives `caps` and ignores it
(`TodnetVpnService.java:323-332`); registration is
`registerDefaultNetworkCallback` (`:355`) with no internet/validated
filter. A captive-portal network therefore counts as "available": the
rebuild pause releases, each `dial_edge` attempt burns its timeouts
through the portal (`engine.rs:2210-2318`), the 60 s budget expires
(`engine.rs:700,2192-2196`), and `teardown_after_edge_failure` clears
`last_config`/`last_pass` (`engine.rs:1981-1985`). `set_network_available(true)`
after portal auth only forces a probe on a *live* session
(`engine.rs:2530-2534,2537-2541`) — there is no session, so nothing
restarts a rebuild. (Doze-related deferral of these callbacks/timers is
expert 09's territory; the reliability impact is noted here only.)
Status: Confirmed (absence of validation check + terminal teardown); portal timing Hypothesis (no device).
User impact: On hotel/airport/café Wi-Fi, joining the portal starts the
60 s death clock; authenticating at second 70 leaves the user in `Error`
(or kill-switch `blocked`, machine offline) with the tunnel never retrying
even though the network is now genuinely up — manual reconnect required,
with no UI hint that this is what happened.
Suggested fix: Track `NET_CAPABILITY_VALIDATED` (or INTERNET+VALIDATED) in
the callback and drive `network_available` from it; don't clear
`last_config` on terminal rebuild failure — park into a paused-rebuild
state that a validated-network return can resume (the pause loop already
supports this shape). | Effort: M | Risk of fix: VALIDATED can lag real
connectivity on some OEMs — combine with a slow periodic retry probe
instead of a hard gate. | Verify (device, user's portal AP): connect,
handoff to a portal SSID, wait >60 s before authenticating, then
authenticate — expect automatic recovery to `Connected` without touching
the app.

ID: REL-A-05 | Platform: Android | Severity: Medium
Evidence: Self-exclusion is best-effort: `addDisallowedApplication` is
wrapped in try/catch that logs "tunnel may not work" and then establishes
anyway (`TodnetVpnService.java:148-155`, `establish()` at `:156`). Three
things silently depend on that exclusion succeeding: Guardian pass fetch
and renewal (shared `no_proxy` client, `tod-auth/src/lib.rs:30-36` —
`no_proxy` stops proxy use, not TUN capture), latency probes
(`latency.rs:173` bare `TcpStream::connect`, no `protect()`), and the
re-resolve in rebuild (`engine.rs:2282-2291`, whose comment assumes
exclusion). The edge socket itself is the exception: it is protect-or-fail
(`masque.rs:333-339`) and re-protected after TUN-up/rebuild
(`engine.rs:1455-1458,2156`).
Status: Confirmed code path; trigger frequency unknown (the call normally succeeds).
User impact: If exclusion ever throws (OEM quirk, package-state race), the
tunnel establishes, the edge dials fine, but pass renewal/rebuild fetches
loop into the dead/stale tunnel and fail — the Android-shaped return of
REL-W-01 ("can never succeed until manual disconnect"), plus wrong latency
probes. The log line is the only signal; nothing refuses the connect.
Suggested fix: Treat exclusion failure as fatal for `establishTunnel()`
(return -1) like the Windows kill-switch hard refusals, or route
Guardian/probe sockets through `protect()` as belt-and-braces.
| Effort: S | Risk of fix: A transient exclusion failure becomes a connect
error instead of a mysterious later failure — intended fail-closed.
| Verify (device/OEM): fault-inject by temporarily throwing from the
Java call; expect a refused connect with a clear log, not a half-working
tunnel.

ID: REL-A-06 | Platform: Android | Severity: Medium
Evidence: Java `tunnelActive` is set true in `establishTunnel`
(`TodnetVpnService.java:163`) and cleared only in `closeTunnel()`
(`:430-431`, called from `onRevoke`/`onDestroy`). Rust closes its own fd on
disconnect (`engine.rs:2491-2494`) with no JNI back to Java, and after
`detachFd()` the Java `ParcelFileDescriptor` is null (`:161-162`), so Java
believes a tunnel is active forever after the first connect. Consequences
verified in code: the status poller never takes its idle branch and calls
`nativeEnsureStarted()` every ~5 s (`:236-245`) — which re-boots a fresh
Rust runtime/engine if `nativeStop` dropped it (PORT cleared,
`lib.rs:658-659`; boot path `lib.rs:464-466,551-611`), resurrecting the
engine (and any auto-connect) after the user closed the app;
`onStartCommand` keeps returning `START_STICKY` and skips the boot call
(`:377-395`); `ACTION_STOP_FOREGROUND` is ignored (`:386-390`).
Status: Confirmed (divergence); resurrection race Likely (needs poller to
be inside the JNI call across `nativeStop`).
User impact: State divergence between the two owners: notification
demotion still tracks Rust via HTTP polling, but process lifetime,
stickiness, and boot decisions follow a stale Java flag — up to an
orphan Rust runtime (with auto-connect attempts against a dead service,
hooks cleared) surviving an explicit app close until the OS reaps the
process.
Suggested fix: Clear `tunnelActive` from a Rust→Java callback on
disconnect/tunnel-lost (or derive it in the poller from `/api/status`
instead of the cached flag); drop the poller's `nativeEnsureStarted()`
call, or gate it on "runtime stopped AND service still intended-alive".
| Effort: M | Risk of fix: Low–Medium (touches lifecycle; keep the
`LIFECYCLE` serialization). | Verify (device): connect, disconnect in-app,
swipe app away; watch `dumpsys activity processes`/logcat — expect no
lingering `todnet-rt` runtime and no unexpected auto-connect attempts.

ID: REL-A-07 | Platform: Android | Severity: Medium
Evidence: Revoke fans out two independent Rust transitions with no dedup:
`onRevoke` spawns `tunnel_revoked_by_os` (`TodnetVpnService.java:399-404`;
`lib.rs:301-311`), then `stopSelf()` → `onDestroy` →
`nativeUnregisterService` spawns a second `tunnel_lost` if
`is_tun_active()` still reads true (`TodnetVpnService.java:424`;
`lib.rs:240-260`). `tunnel_lost_inner` unconditionally bumps generation
(`engine.rs:2565-2569`) and computes the block from `last_config`, which
it never clears (contrast `disconnect` `engine.rs:2502-2506` and terminal
teardown `:1981-1985`); the second transition can therefore publish
`blocked=true` (`engine.rs:2608-2613`) after the revoked one published
`blocked=false`, with no TUN handle left in `blocked_tun`.
Status: Confirmed code path; interleaving Likely but timing-dependent.
User impact: With the kill switch on, system-revoking the VPN (another VPN
app taking over, user toggling Always-On off) can end in a UI/tile state
claiming kill-switch-blocked while traffic actually flows physical —
the worst-confidence failure shape — or flicker between Error/blocked.
Suggested fix: Single-owner the transition: have `onDestroy` not spawn a
second `tunnel_lost` when a revoke transition for the same handle is in
flight (generation/handle check inside Rust), and clear
`last_config`/`last_pass` in `tunnel_lost_inner` after reading the kill
flag. | Effort: M | Risk of fix: Low. | Verify (device): kill-switch on +
connected, revoke via system Settings/another VPN profile, repeat ×10 —
expect final state always `Error`, `blocked=false`, tile inactive.

ID: REL-A-08 | Platform: Android | Severity: Medium
Evidence: Both bypass lists are inert in Android TUN mode. Process bypass:
attribution is Windows-only — `snapshot_owner_pids` returns empty off
Windows (`process_bypass.rs:214-217`) and the creation stamp is `None`
(`:328-331`), so `exe_for_tuple` can never match; the Android TUN handler
gates on it anyway (`tun/android.rs:506-512`) and always falls through to
`tunnel`. Domain bypass: Windows pins bypass hosts off-tunnel at TUN start
(`tun/mod.rs:670-677,757-770`); the Android `start_tun` wrapper discards
its parameters (`tun/mod.rs:924-932`) and `handle_tcp_android` never
consults domain bypass (destinations are bare IPs). The UI still offers
both (`app.js:1375-1417` picker — which returns an empty list on Android,
`server.rs:1874-1877` — and domain chips `:1576-1585`), and a live
settings update pushes process bypass that then does nothing
(`server.rs` settings handler → `engine.rs:884-888`).
Status: Confirmed.
User impact: A user who bypasses a banking/game app or domain expecting it
to go direct (commonly *because* the tunnel breaks it) gets tunnelled
traffic and silent failures with a settings UI implying it worked.
Suggested fix: Either implement Android TUN bypass (per-flow destination
check against resolved bypass IPs → existing protected
`dial_direct_bypass`, `engine.rs:240-306`) or hide/disable both controls
on Android with a "reconnect/proxy-mode only" note. | Effort: M (feature)
/ S (hide) | Risk of fix: Low for hiding; Medium for the feature
(DF/correctness of IP pinning is PLT/SEC territory). | Verify (device):
add a bypass domain for a test host, connect TUN, check route events —
today it shows `tun`, not `direct-bypass`.

ID: REL-A-09 | Platform: Android | Severity: Medium
Evidence: (Lead b.) Every non-2xx CONNECT is `ConnectRejected`
(`masque.rs:1089-1153`); only 401/407 replace the session (`:1095-1106`);
`should_fallback` correctly never goes direct (`engine.rs:589-595`); only
`connection_timeout` bodies count toward rotation (`engine.rs:69-76`) —
a 502 "Destination IP Prohibited on port 5228" therefore retries forever
per-app with no rotation. Android TUN surfacing is log-only at throttled
INFO with an editorial "(edge egress policy refusal — expected)"
(`tun/android.rs:533-540`; throttle is 1 line/60 s/key, `log.rs:445-457`),
the Windows `explain_dial_error` phrasing is `cfg(windows)`-only
(`tun/mod.rs:1685-1700`), and the route event that *is* recorded
(`engine.rs:480-484`) reaches the UI without its reason (`app.js:1188`
renders route·target only). Notification shows "Protected"/country
(`TodnetVpnService.java:75-90,269-276`) regardless. No code treats port
5228 specially (grep-verified; only a test fixture matches).
Status: Confirmed (no retry/rotation/surfacing); Hypothesis that rotating
edges helps — egress policy may be uniform across edges.
User impact: On Android the tunnel looks perfectly healthy while one app
(e.g. a push/messaging service on the refused port) fails on every retry,
invisibly. The user cannot distinguish "this app is blocked by the edge"
from "the VPN is broken".
Suggested fix: Count repeated IP/Port-Prohibited refusals per authority
like egress timeouts and rotate once under the existing 600 s cooldown;
surface the last refusal reason in status (the `reason` field already
exists) and in the notification text; do NOT direct-fallback. First
confirm on the reporting device that a manual location switch changes the
outcome for the same destination. | Effort: M | Risk of fix: rotation
storms if policy is global — mitigated by cooldown. | Verify (user's
device): note the failing destination, switch location, retry the
identical flow; record whether the refusal follows the edge or the
destination (addresses redacted).

ID: REL-A-10 | Platform: Android | Severity: Medium
Evidence: (Lead a.) Two latency fields exist: per-location `latencyMs`
(TCP-connect probe incl. DNS, sequential addresses under one 3 s cap,
`latency.rs:113-186`) shown in lists (`app.js:853,887,1284`), and
`exitLatencyMs` (full HTTPS-via-proxy, `engine.rs:3137-3173`, shown at
`app.js:1053`). In default Android TUN the exit probe is *skipped
cleanly* — no local HTTP proxy is bound (`engine.rs:1376-1394`) and
`spawn_exit_verification` returns without setting `exit_latency_ms`
(`engine.rs:1719-1732`) — so the reported **474ms can only be
`latencyMs`** (unless that device was in proxy mode, where `exitLatencyMs`
is possible). Reliability slice: probes are skipped for the entire
connected-TUN session (`server.rs:2161-2168`) — a guard written for
Windows, where the process is inside the TUN; on Android the process is
excluded, so probes would measure physical paths safely. Snapshot copies
survive the 300 s cache TTL (`latency.rs:12,44-64`) until refresh/reprobe,
and 5-min-stale lists feed `fastest_location` (requires `ms > 0`,
`latency.rs:307-343`) at connect (`server.rs:1408,1432,1438`) and order
32 alternates (`server.rs:1312-1326`).
Status: Likely (474ms classification follows from the skip, assuming
default TUN mode on that device — unconfirmed which mode/field the user
saw); stale-pick Confirmed in code.
User impact: A 474ms-class stale/wrong ranking (e.g. one slow-DNS probe on
mobile data) picks a congested edge at connect and orders rebuild
alternates badly; nothing refreshes it during a long TUN session, so
reconnects keep trusting yesterday's numbers. Rebuild fallback (2 fails
per host, `engine.rs:2173-2189`) eventually recovers, at budget cost.
Suggested fix: Allow latency probes while connected-TUN on Android
(physical paths, thanks to self-exclusion), re-apply TTL-aware cache at
connect time, and probe with the same staggered race as the dial path.
Effort: S–M | Risk of fix: Low. | Verify (device): capture `latencyMs`
and (proxy mode) `exitLatencyMs` side by side; unit test — expired cache
entry must not influence fastest-pick.

ID: REL-A-11 | Platform: Android | Severity: Medium
Evidence: No overall connect deadline (shared with REL-W-09), Android
additions on top: edge DNS in `normalize_proxy_url` is awaited unguarded
(`masque.rs:136-145` at `engine.rs:1278-1280`, and again per rebuild
attempt at `engine.rs:2291`); pass fetch is up to 3 tries over a 30 s
client (`engine.rs:2907-2943`; `tod-auth/src/lib.rs:30-36`), each
rebuild attempt can add 15 s refresh + 20 s dial checked only *after*
the attempt (`engine.rs:2226-2247,2308-2317,2192-2196`); `start_tun` is
not raced against cancel (`engine.rs:1445-1452` — cancel selects only
pass/dial at `:1324-1347`) and Android's acquire inside it waits up to 6 s
cancel-blind (`tun/android.rs:72-97`), with the session already published
to the dialer (`engine.rs:1439-1440`). The UI aborts its POST at 120 s
(`api.js:66`) but the server-side attempt keeps running.
Status: Confirmed components; Likely user-visible stuck-`Connecting` on a
dead resolver/service.
User impact: On a blackholed-DNS captive network or a missing service,
Connect (and tile taps, REL-A-02) sit in `Connecting` well past any sane
budget; Cancel during the TUN-acquire window lets routes come up for
seconds *after* the user cancelled (packets blackhole until the
publication gate cleans up, `engine.rs:1532-1591`) before teardown.
Suggested fix: Overall `connect_inner` budget with named phase errors;
~5 s cap on edge DNS; `select!` `start_tun`/acquire against the cancel
watch; cap each rebuild dial by remaining budget; jitter the backoff.
Effort: M | Risk of fix: over-tight caps fail slow-but-working phones.
| Verify (device/fault-injection): point DNS at a blackhole (user-changed
network), connect — expect a named-phase error before the UI timeout and
prompt Cancel.

ID: REL-A-12 | Platform: Android | Severity: Low
Evidence: Consent continuation lives in volatile JS/WebView state:
`pendingConnectAfterPerm` (`app.js:428-438,469-473`), fulfilled only by
`MainActivity.onActivityResult` evaluating
`window.__todnetOnVpnPermission(true)` (`MainActivity.java:339-364`). If
the WebView/Activity is recreated while the system consent dialog is up,
the JS flag is gone and the granted consent connects nothing. Wedge
sub-case: after consent, `onActivityResult` calls `startService`
catch-and-log (`:343-347`) and still reports success to JS; the
re-entered `ensureVpnPermission` then fails at its own `startService`
(`:90-95`) returning `false` with `prepare()==null`, re-arming
`pendingConnectAfterPerm` with no future callback to fire it.
Status: Confirmed code path; trigger Likely rare.
User impact: Two confusing shapes: grant consent, return to a fresh UI
that does nothing (user must tap Connect again — harmless but
mysterious), or a permanently pending connect that looks dead until
tapped again.
Suggested fix: Persist the pending-connect intent in Rust `AppState`
(or re-check `prepare()` on WebView load and auto-fire a stored intent);
report `startService` failure from `onActivityResult` to JS as denial.
| Effort: S | Risk of fix: Low. | Verify (device): tap Connect on a
fresh install, background/recreate the Activity during the consent
dialog, grant — expect exactly one connect attempt.

ID: REL-A-13 | Platform: Android | Severity: Low
Evidence: (Lead c.) Sinkhole install itself is atomic on Android
(`TodnetVpnService.java:140-144`; `ipv6_unprotected` is unconditionally
false off-Windows, `tun/mod.rs:175-180`, `engine.rs:1625-1626`), so there
is no install window and no stale warning — REL-W-14's ordering concern
does not transfer. The refusal asymmetry does: UDP/IPv6 gets an explicit
ICMPv6 address-unreachable (`tun/android.rs:597-620`), TCP/IPv6 gets a
silent stream drop with only a counter bump (`tun/android.rs:474-481`);
whether the drop becomes an immediate RST/FIN (fast Happy-Eyeballs
fallback) or a timeout depends on `ipstack` drop semantics and the
Android client stack — **unmeasurable without a device**, and not
attempted here. Edge IPv6 during rebuild *is* usable on Android
(protected socket, forced re-resolve `engine.rs:2275-2291`), unlike the
Windows sinkhole-capture case.
Status: Confirmed (asymmetry, atomic install); fallback-time Hypothesis.
User impact: Dual-stack apps may pay a TCP-timeout-scale delay before
IPv4 fallback when their IPv6 attempt is sinkholed, or none at all — code
alone cannot say which.
Suggested fix: Emit the same ICMPv6 unreachable for refused TCP/IPv6
SYNs if the stack discourages it; measure first. | Effort: S–M |
Risk of fix: Low. | Verify (needs user's dual-stack device): time a
v6-preferring app's first connection with the tunnel up vs down; capture
whether refusal is RST or silence.

ID: REL-A-14 | Platform: Android | Severity: Low
Evidence: User-facing state surfaces freeze or under-report independently
of Rust truth: the notification has no disconnect/cancel action
(`TodnetVpnService.java:75-90`, content-intent only); its poller swallows
all HTTP errors and keeps the last text (`:290-292`), so a wedged 2-worker
runtime (workers `lib.rs:517-519`) leaves "Protected" on screen; the QS
tile refreshes only on `onStartListening` plus one immediate post-tap
update that races the async toggle (`TodnetTileService.java:27-42,51-65`)
and maps `connecting` to `STATE_UNAVAILABLE` (`:38-39`); tile/notification
also cannot represent `Error` (tile maps it to inactive,
`lib.rs:375-380`).
Status: Confirmed (code); staleness duration device-dependent.
User impact: After a silent failure the three surfaces (UI, tile,
notification) can disagree for minutes; a tile tap made on a stale
"inactive" tile disconnects a live tunnel (toggle re-reads Rust state,
`lib.rs:396-401` — correct decision, surprising outcome). No one-tap
disconnect from the notification.
Suggested fix: Add a Disconnect action to the notification; have the
poller demote/clear after N consecutive HTTP failures; post a delayed
second `updateTile()` (~1 s) after toggle. | Effort: S | Risk of fix:
Low. | Verify (device): kill the runtime's server task (or airplane mode
hard-drop), watch surfaces converge to disconnected/Error.

---

## Checked and OK (verified sound — do not re-investigate)

- **Guardian never needs pinning on Android (normal path):** self-exclusion
  (`TodnetVpnService.java:149`) + `no_proxy` client (`tod-auth/src/lib.rs:30-36`)
  + cached-pass reuse in rebuild (`engine.rs:2029-2038`) + renewal into the
  live session (`engine.rs:2375-2429`, `masque.rs:913-917`). Caveat
  REL-A-05. Renewal lead (120 s, 30 s floor, `engine.rs:2880-2887`) and
  late-wake refresh past expiry (`engine.rs:2355-2368`, comment explicitly
  cites Android Doze) verified in code; renewal is wall-clock based and
  sleep-slice bounded (`:2343-2351`).
- **Edge-socket protection:** protect-or-fail at dial when a service is
  registered (`masque.rs:331-339`), re-protect after TUN-up
  (`engine.rs:1455-1458`) and after rebuild (`engine.rs:2156`), with a
  dead-session fd-recycle guard (`masque.rs:866-880`).
- **401/407 (shared, works on Android):** marks `pass_rejected` and wakes
  the watcher (`masque.rs:1095-1106`); death handler drops the cached pass
  (`engine.rs:1821-1832`); in-flight flow still errors by design.
- **No direct fallback on explicit refusals** (`engine.rs:589-595`) and
  TUN flows never fall back/direct-dial (`engine.rs:456-499`) — correct
  fail-closed on both modes.
- **Rebuild pause on genuine default-network loss:** budget extends by
  paused time (`engine.rs:2044-2054`); return-of-network forces a probe
  that bypasses the 5 s debounce with one 2 s-grace retry
  (`engine.rs:2530-2534`; `masque.rs:700-804,943-946`). Caveats REL-A-03/04.
- **Pump-death hook exists** (the fix REL-W-03 requests for Windows):
  EOF/error in both normal and drain loops notifies the engine
  (`tun/android.rs:406-415,446-455` → `tun/mod.rs:956-973`). Caveat REL-A-07.
- **Lifecycle serialization:** `nativeStart`/`nativeStop` under one
  `LIFECYCLE` lock with PORT idempotence (`lib.rs:461-466,636-657`);
  `nativeStop` re-checks keep-alive under the lock so a racing Connect is
  not torn down. Activity recreation is mostly designed away:
  `configChanges` in the manifest (`AndroidManifest.xml:28`) and
  keep-alive-on-destroy (`lib.rs:412-437`; `MainActivity.java:410-415`)
  keep runtime+service across swipe-away while connecting/blocked.
- **Generation guards (shared):** publication, rebuild, watcher, exit
  probe all check generation/pointer identity (`engine.rs:1532-1591,
  1807-1819,2069-2147`); stale sessions cannot overwrite newer state.
  Rapid-death give-up after 4th death <15 s (`engine.rs:1837-1858`).
- **Consent denial path:** toast + JS `false` clears the pending connect
  (`MainActivity.java:353-362`; `app.js:431-438`) — no phantom connect.
- **Builder atomicity:** address/routes/DNS/MTU install in one
  `establish()` (`TodnetVpnService.java:140-156`); IPv6 sinkhole has no
  sequential-install window (contrast REL-W-14).
- **UDP/DNS behaviour (shared design):** non-DNS UDP refused with ICMP
  port-unreachable (`tun/android.rs:627-641`), DNS relay bounded at 6 s
  lookup / 4 s per phase (`tun/dns.rs:42,51`).
- **Exit verification skip is clean** in Android TUN (no spurious
  "proxy not available" error, `engine.rs:1720-1732`) — but see REL-A-10
  for the latency-classification consequence.
- **Tile toggle decision reads fresh Rust state** every tap
  (`lib.rs:390-401`), never a cached Java flag; the staleness problem is
  display-only (REL-A-14).

## Cross-references for later experts (one line each)

- **Security (07):** REL-A-01/05 are kill-switch fail-open shapes on
  Android (process-liveness block; exclusion failure establishes anyway);
  REL-A-07's retained `last_config` keeps an access token in memory after
  tunnel loss (`engine.rs:2564-2618` never clears it).
- **Speed/perf (03/05):** REL-A-10 (474ms = `latencyMs` in default TUN;
  probe-vs-dial mismatch), REL-A-13 (TCP-v6 fallback time), REL-W-15
  jitter/budget overrun apply unchanged.
- **Resource/battery (06):** REL-A-06's stuck-active poller (HTTP every
  5 s + `nativeEnsureStarted` JNI per iteration, `TodnetVpnService.java:245`),
  renewal retries every 30 s while paused-offline (`engine.rs:2431-2444`),
  no `network_available` gate on renewal.
- **Platform (09):** Doze/App-Standby deferral of the network callback,
  `Thread.sleep` poller, and Tokio timers (impact only noted in REL-A-04);
  `setUnderlyingNetworks` null-window semantics (`TodnetVpnService.java:362-369`);
  OEM process-kill behaviour behind REL-A-01; second-`establish()` Builder
  semantics behind the old-fd handling in `establishTunnel` (`:115-165`).
- **UX (08):** REL-A-02 (tile subtitle/error), REL-A-09 (refusal reason not
  rendered), REL-A-12 (consent continuation), REL-A-14 (surface
  convergence, no notification action); REL-W-07/12/17 apply with the
  Android caveats in the table above.

## Open questions needing the user's device

1. **474ms:** was the device in TUN (default) or proxy mode, and which
   screen showed 474 — a location row (`latencyMs`) or the connected exit
   line (`exitLatencyMs`, impossible in TUN per REL-A-10)? Capture both
   fields plus local DNS time in one screenshot.
2. **Tile cold start:** does the QS tile work on the user's device after
   force-stop (REL-A-02 predicts no)? OEM QS-tile `startActivity`
   restrictions may also block the proposed consent launch — needs a try.
3. **Handover ordering:** repeated Wi-Fi→mobile handovers mid-session —
   does `Connecting` ever stick (REL-A-03), and does the referral log show
   rebuilds starting *after* `onAvailable`?
4. **Captive portal:** which portal AP, and does the tunnel recover
   unaided after late authentication (REL-A-04 predicts no)?
5. **502/5228:** does a manual location switch change the outcome for the
   same destination on Android (REL-A-09), and is the failing app's traffic
   arriving via TUN (default) — a redacted log excerpt would settle
   rotation vs uniform policy.
6. **IPv6:** dual-stack network? Time a v6-preferring app's first-connect
   fallback with the tunnel up; is the TCP-v6 refusal RST or silence
   (REL-A-13)?
7. **Kill switch reality check:** with the kill switch on, force-stop the
   app mid-session — does the user's OEM restart the service (Always-On
   enabled in system settings?) and how long is the physical-only window
   (REL-A-01)?
8. **Process bypass intent:** is the per-app bypass UI meant to exist on
   Android at all (REL-A-08)? If yes, it needs a real implementation, not
   just UI removal.
