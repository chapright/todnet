# Todnet — Reliability Review 01 (Windows lens)

**Scope:** shared Rust core (`tod-net` engine/MASQUE/latency, `tod-api`, `tod-core`,
`tod-auth` control-plane timeouts) and the Windows shell (tao/wry, tray, `win32.rs`,
Wintun TUN, WinINET system proxy), judged from the Windows user's perspective.
Reliability only; speed, security and UX deep-dives are cross-referenced, not repeated.
Builds on `00-architecture-map.md`; line references below were verified against the
working tree, not copied blindly from the map.

**Tree inspected:** HEAD `895f6d0`, workspace version 1.3.17, dirty tree
(52 `git status --porcelain` entries measured at review start). No source was changed;
the only write is this report. No system network settings were touched, and the real
tunnel was not connected (ask-first rule).

**Files reviewed (REL/W routing from the map §5, plus shared core):**
`crates/tod-net/src/engine.rs` (full), `masque.rs` (dial/keepalive/CONNECT paths),
`latency.rs` (full), `addressing.rs` (full), `sysproxy.rs` (full), `tun/mod.rs` (full),
`tun/netcfg.rs` (route/sinkhole/NRPT/recovery sections + greps), `tun/dns.rs` (constants
and timeout paths by grep), `crates/tod-api/src/server.rs` (connect/cancel/disconnect,
auth refresh, locations/latency scheduling, settings-live-update sections),
`crates/tod-core/src/types.rs` (full) and `settings.rs` (kill-switch/fallback validation),
`crates/tod-auth/src/lib.rs` (shared client timeout) and `guardian.rs` (429/quota mapping),
`apps/windows/src/main.rs` (full), `apps/windows/src/win32.rs` (lifecycle, single-instance,
quit, event-loop sections; window-geometry/DPI skimmed), `apps/windows/src/tray.rs` (full),
`ui/js/api.js` (timeouts), `ui/js/app.js` (greps for `disconnecting`/latency only),
`tools/smoke-test.ps1` (full).

**Skipped + reason:** Android-only hosts (`TodnetVpnService.java`, `lib.rs` JNI,
`tun/android.rs`) except where shared-code contrast proves a Windows gap; `ui/app.css`
and bulk of `ui/js/app.js` (UX expert owns); `tun/icmp.rs` internals (reviewed via its
call sites in `tun/mod.rs`); binaries/icons/fonts/flags; `Cargo.lock`.

**Measured (read-only):**
- Targeted unit tests pass (4/4): `renewal_schedule_renews_before_expiry_and_never_spins`,
  `only_edge_timeouts_count_toward_rotation`, latency probe-target parse and fastest-pick.
- Code greps: `ConnState::Disconnecting` is never assigned in Rust engine/server code;
  `set_network_available` callers exist only on Android.
- This host: 0 global-IPv6 address candidates (`Get-NetIPAddress` filter, read-only);
  local `app.log` (17,242 lines) contains 0 hits for `Prohibited` and 0 for
  `IP stack stopped`. The reported 502/5228 line is therefore **not corroborated in the
  present local log** (it may be in a rotated log or another machine's log).

**Could not measure (explicitly):** real connect/rebuild timing, IPv6 sinkhole fallback
time (no global IPv6 here), captive-portal behaviour, S3/S4 resume timing, cross-edge
behaviour for the 5228 refusal, and which of the two latency fields showed 1485ms.
Anything below that depends on those is marked Hypothesis/Likely, never invented numbers.

---

## Findings (ordered by severity)

ID: REL-W-01 | Platform: Windows | Severity: High
Evidence: Control-plane pinning exists only for the *blocked* reconnect at initial
connect — `engine.rs:1313-1319` calls `pin_control_plane_hosts()` only when
`blocked_tun`/`blocked_routes` is set. Rebuild pass refresh (`engine.rs:2219-2247`,
15s fetch when <60s of pass life remains) and pass renewal (`engine.rs:2369-2373`)
fetch from Guardian with no pinning; rebuild drops a cached pass with ≤20s life
(`engine.rs:2035-2038`). The shared client only disables proxies, not TUN capture
(`tod-auth/src/lib.rs:30-36`), and in TUN mode a Guardian fetch is captured by the
default route into the adapter, whose forwarder fails it while no session is live
(`engine.rs:485-497` via `tun/mod.rs:1487-1493`). Sub-case: `ensure_valid_auth`
(server.rs:1265) runs *before* `Engine::connect` (server.rs:1357), so a blocked
reconnect with an expired FxA token never reaches the pinning code either.
Status: Confirmed (code loop); trigger timing Likely.
User impact: In Windows TUN mode, if the session dies in the last minute of pass life,
after renewal has been failing, or after a long sleep past pass expiry, rebuild needs a
fresh pass it can only fetch through the dead tunnel — it can never succeed. Manual
disconnect/reconnect is the only recovery. The UI sits in `Connecting` for the full
rebuild budget, then fails.
Suggested fix: Hold a `HostPins` guard (reuse `pin_control_plane_hosts`, which already
has the warmed cache from `engine.rs:1287-1288`) across the whole `rebuild_session`
loop and around renewal fetches whenever `cfg.tun_mode` on Windows — not only when
blocked — and pin before `ensure_valid_auth` when a blocked TUN is present.
Effort: M | Risk of fix: Pin routes briefly overlap the new adapter's own pins;
removal-on-drop already handles ordering. | Verify: Windows VM, TUN on, force pass
expiry <60s (test clock/fake Guardian), kill the edge session, expect rebuild to fetch
a fresh pass and publish `Connected` without manual disconnect.

ID: REL-W-02 | Platform: Windows | Severity: High
Evidence: Rebuild pauses only while `network_available == false`
(`engine.rs:2044-2054`), but that flag is only ever set by Android
(`apps/android/src/lib.rs:272,285`; grep-verified no Windows caller). The Windows
watcher (`engine.rs:2641-2697`) and `on_network_changed` (`engine.rs:736-755`) only
refresh routes and force a probe; they never clear/set the flag, and after teardown
`request_probe` is a no-op with no session (`engine.rs:2537-2541`). Budget is a fixed
60s (`engine.rs:700`). No captive-portal detection exists anywhere in the crates
(grep: no hits). The 1s debounce also swaps the timestamp before returning
(`engine.rs:743-746`), so a steady stream of events can suppress the final one.
Status: Confirmed.
User impact: Wi-Fi roaming, cable/VPN-handover gaps, or a captive portal lasting >60s
burns the whole rebuild budget; the engine tears down to `Error` (or kill-switch
blocked, machine offline) and **never retries when the network returns** — the user
must notice and reconnect manually. Hotel/airport portal auth routinely takes longer
than 60s.
Suggested fix: In `on_network_changed` (and inside the rebuild pause loop) derive
physical-default-route presence via `netcfg::physical_gateway` excluding the TUN
adapter and call `set_network_available(gateway.is_some())`; retain `last_config`
through edge-failure teardown (or store an "intended config") so a network-return
event can restart `rebuild_session`/auto-connect instead of only probing.
Effort: L | Risk of fix: Auto-restart loops on flapping networks — bound with the
existing rapid-death counter and a cooldown. | Verify: Field/VM test — disable Wi-Fi
for 70s mid-session, re-enable, expect one automatic recovery and a log line, no
manual reconnect; repeat with a portal page that takes >60s to authenticate.

ID: REL-W-03 | Platform: Windows | Severity: High
Evidence: The Windows forwarder breaks its loop on stack error with no engine
notification (`tun/mod.rs:1374-1380`); `TunHandle.task` is only awaited in `close()`
(`tun/mod.rs:343-368`), engine status stays `Connected`, and H2 keepalive keeps
passing because it does not depend on the TUN stack (`masque.rs:680-820`). Android
has the missing hook (`tun/mod.rs:956-973`, `notify_tunnel_lost`); Windows does not.
Status: Confirmed (missing notification); trigger rate unmeasured — local log has
0 `IP stack stopped` hits, so this is conditional, not frequent.
User impact: If the ipstack/device read ever dies, the adapter and routes stay up,
packets blackhole, the UI claims `Connected`, and only a manual disconnect/reconnect
recovers. Silent total traffic loss is the worst reliability failure shape.
Suggested fix: Reuse the Android pattern on Windows: in `forward_loop`, on unexpected
exit (when `closing`/`drain` are false) invoke a tunnel-lost hook that calls
`Engine::tunnel_lost`, mirroring `tun/android.rs` pump-EOF handling.
Effort: S | Risk of fix: Spurious transition during deliberate close — guard with the
existing `closing` flag checked at `tun/mod.rs:1289`. | Verify: Fault-inject the stack
(or close the device externally in a VM) while connected; expect `Error`/`blocked`
transition within seconds instead of eternal `Connected`.

ID: REL-W-04 | Platform: Windows | Severity: High
Evidence: `--headless` returns before the single-instance mutex
(`apps/windows/src/main.rs:71-73` vs the mutex at `:78-101`), then unconditionally
runs recovery (`main.rs:258-264`): `recover_block_rules()` removes the IPv6 sinkhole
and NRPT rule and restores suppressed routes (`netcfg.rs:1366-1392`), and
`SystemProxy::recover()` restores the proxy snapshot (`sysproxy.rs:40-88`). The smoke
script is explicitly designed to run alongside a live instance
(`tools/smoke-test.ps1:10-13`) but backs up only port/token files (`:30-33`).
Status: Confirmed.
User impact: Starting a headless copy (smoke test, diagnostics, or a second service
instance) while the GUI tunnel is up strips its NRPT/sinkhole protection and, if the
kill switch is blocked, restores competing physical routes under it — a silent leak
under a UI that still reports a protected tunnel. Two headless instances also race
the same recovery files and port file.
Suggested fix: Acquire the same single-instance mutex (zero-wait) at the top of
`run_headless` *before* any recovery; if held, exit with a clear log/message. Headless
then self-heals only when it is provably the sole instance.
Effort: S | Risk of fix: A legitimate second headless diagnostics copy now refuses to
start — acceptable, and it already cannot co-own the port/token files. | Verify:
Start GUI in TUN+kill-switch (blocked state), then launch `--headless`; expect refusal
and unchanged routes/NRPT (`route print`, `netsh namespace show` reads by the user).

ID: REL-W-05 | Platform: Windows | Severity: High
Evidence: In proxy mode the system proxy is applied *after* `Connected` is published
(`engine.rs:1549`, apply at `:1653-1690`). On apply failure with the kill switch on,
the only reaction is a `status.error` string (`engine.rs:1679-1686`); state stays
`Connected`, `blocked` stays false, although WinINET apps now bypass the tunnel
entirely. Contrast TUN mode, which refuses the connect in the equivalent situation
(`tun/mod.rs:581-615`). No validation links `kill_switch` to `set_system_proxy`
(`settings.rs:300-301` only forces `direct_fallback` off), so kill-switch-on +
system-proxy-off is likewise hollow for WinINET apps.
Status: Confirmed.
User impact: Kill switch appears on, UI says Connected, proxy-aware apps leak direct
whenever the registry write fails (permissions, AV, group policy). This is also a
security-expert item (cross-ref below); reliability angle is UI/engine divergence.
Suggested fix: Treat kill-switch + `set_system_proxy` apply failure as a failed
connect: tear down to `Error`/`blocked` (dialer blocked, listeners stopped) instead of
publishing `Connected` with an error string — or apply before publication.
Effort: M | Risk of fix: Transient registry errors become hard connect failures;
that is the intended fail-closed semantics. | Verify: VM with the Internet Settings
key made read-only for the user, proxy mode + kill switch: expect `Error`+blocked,
not `Connected`.

ID: REL-W-06 | Platform: Windows | Severity: Medium
Evidence: Every non-2xx CONNECT becomes `ConnectRejected` (`masque.rs:1089-1153`);
only 401/407 get session replacement (`masque.rs:1095-1106`). `Destination IP/Port
Prohibited` never counts toward rotation — only `connection_timeout` bodies do
(`engine.rs:69-76,164-168`) — and never falls back direct (`engine.rs:589-595`,
correctly). In TUN mode the flow is dropped with a throttled log line only
(`tun/mod.rs:1500-1518`, phrasing at `:1686-1700`); the app sees a reset and the UI
stays `Connected`. Proxy mode at least returns 502 to the client
(`httpproxy.rs:292-303`).
Status: Confirmed (no retry/rotation/surfacing); Hypothesis that rotating edges would
help — egress policy may be uniform across edges.
User impact: (Lead a) The reported `502 … Prohibited … port 5228`: the tunnel looks
healthy, one destination/app fails on every retry with no user-visible reason in TUN
mode. No code treats port 5228 specially (grep-verified; only a test fixture matches).
Suggested fix: Count repeated IP/Port-Prohibited refusals per authority like egress
timeouts; rotate the edge once after a threshold under the existing 600s cooldown,
and surface the last refusal in status (the phrasing already exists in
`explain_dial_error`). Do not direct-fallback. First confirm on the user's machine
that a manual location switch changes the outcome for the same destination.
Effort: M | Risk of fix: Rotation storms if policy is global — mitigated by cooldown
and one rotation per authority per window. | Verify: On the reporting machine, note
the destination failing in TUN mode, switch location manually, retry the identical
flow, record whether the refusal follows the edge or the destination (user-supplied
log excerpt, addresses redacted).

ID: REL-W-07 | Platform: Windows | Severity: Medium
Evidence: `Disconnecting` is declared (`types.rs:11,21`) and handled by tray/UI
(`tray.rs:46`, `ui/js/app.js:1018,1071-1076`) but never assigned by engine/server
(grep-verified). `disconnect()` flips status only at the very end
(`engine.rs:2513-2518`) after TUN close (2s task timeout, `tun/mod.rs:354-368`) and
route removals (each `route.exe` fallback bounded at 3s, `netcfg.rs:394`). During
that window a new connect is rejected as "already connected" (`engine.rs:1039-1040`).
Status: Confirmed.
User impact: Long disconnects (slow AV scanning `route.exe`) show the tunnel as still
`Connected` in UI/tray/API polls; connect clicks during teardown fail confusingly.
The UI's local `disconnectInFlight` flag masks this only for its own button.
Suggested fix: Set `Disconnecting` (preserving `blocked`) at `disconnect()` entry
under the generation lock, keep the connect gate rejecting with the accurate state,
and replace it with `Disconnected` at the end under the same generation guard.
Effort: S | Risk of fix: UI busy-state handling already expects this state. | Verify:
Slow TUN disconnect while polling `/api/state` — expect `disconnecting` then
`disconnected`, tray label "Disconnecting…".

ID: REL-W-08 | Platform: Windows | Severity: Medium
Evidence: Cancel is only raced against the pass fetch and dial
(`engine.rs:1324-1327,1345-1347`), not against `start_tun` (`engine.rs:1445-1452`),
whose netsh/route sequence has no overall deadline. `cancel()` publishes
`Disconnected` early (`engine.rs:1133-1146`) and only then tears down shared slots
(`engine.rs:1179-1215`); `teardown_listeners` takes whatever currently occupies the
slots with no generation check (`engine.rs:2620-2632`). The connect gate checks only
status (`engine.rs:1039`), so a fresh connect can publish while a cancel teardown is
still running. (`disconnect()` is safer here because status stays `Connected` until
teardown ends — see REL-W-07.)
Status: Likely (race window is real; needs a slow TUN start + immediate reconnect).
User impact: Cancel during TUN start, or cancel-then-instant-reconnect during a
rebuild, can close the *new* generation's listeners/proxy or leave a half-started
adapter blackholing traffic until the next publication check.
Suggested fix: Pass the owning generation into listener teardown (only take slots
belonging to that generation), keep status `Connecting` until cancel teardown
finishes, and `select!` `start_tun` against the cancel watch (its failure path
already cleans routes, `tun/mod.rs:529-540`).
Effort: M | Risk of fix: Lock-order changes can deadlock — keep the existing
generation→session→listeners order. | Verify: Instrumented slow TUN start (VM with
delayed netsh), cancel mid-start, immediately reconnect; check final state and that
no close log for the new generation's ports appears.

ID: REL-W-09 | Platform: Windows | Severity: Medium
Evidence: No overall connect deadline. Worst-case phases sum past the UI's 120s
client abort (`ui/js/api.js:66`): shared control client 30s/request
(`tod-auth/src/lib.rs:36`), server-list refresh 45s (`server.rs:2128-2131`, awaited
from connect when cache is empty, `server.rs:1270-1276`), pass fetch retries
(3×30s + backoff, `engine.rs:2907-2943`), dial 30s outer (`engine.rs:1341-1344`).
Two awaits have no application timeout at all: edge DNS in `normalize_proxy_url`
(`masque.rs:136-145`, awaited unguarded at `engine.rs:1278`) and the `start_tun`
sequence (8s adapter wait `tun/mod.rs:508` plus many sequential 3s-capped
subprocesses, `netcfg.rs:394`).
Status: Confirmed components; Likely user-visible stuck-`Connecting` under a dead
resolver or heavy AV.
User impact: On a machine with a blackholed/slow resolver, Connect can sit in
`Connecting` past the UI timeout while the server keeps trying; Cancel may not
interrupt the DNS/TUN phases (see REL-W-08).
Suggested fix: Give `connect_inner` an overall budget (e.g. 90s) with phase-specific
errors, timeout `normalize_proxy_url`'s lookup (~5s), and race TUN start against
cancel. Keep per-phase caps generous to avoid cutting legitimate slow connects.
Effort: M | Risk of fix: Over-tight caps fail slow-but-working machines. | Verify:
VM pointed at a blackhole resolver (user-changed), connect must error with a named
phase before the UI timeout, and Cancel must land promptly.

ID: REL-W-10 | Platform: Windows | Severity: Medium
Evidence: Renewal failure is log-only and retries every 30s regardless of
`Retry-After` (`engine.rs:2431-2454`; the value is parsed at `guardian.rs:248-253`
and mapped at `engine.rs:2951-2955` but never honoured as a delay). Pass-expiry
warning is log-only; status keeps the old `expires_at`. When rebuild also fails, the
user-visible error is the hard-coded `"the VPN edge connection closed"`
(`engine.rs:1896`); the real Guardian reason (quota/rate-limit/token) is only in a
warn log (`engine.rs:2167-2172`), and rebuild keeps cycling alternate *edges* for a
pass/entitlement problem (`engine.rs:2173-2189`).
Status: Confirmed.
User impact: Quota exhaustion or rate limiting mid-session surfaces minutes later as
a generic edge failure after ~60s of futile edge cycling; a 429 `Retry-After` of
minutes/hours is retried every 30s (extra Guardian load, possibly extending the
limit).
Suggested fix: Record the last rebuild/renewal error in status (like `exitError`, a
separate session-error field); honour `Retry-After` (capped) in the renewal sleep;
fail rebuild fast when the error is quota/rate-limit/auth instead of cycling edges,
and pass that message to `teardown_after_edge_failure`.
Effort: M | Risk of fix: Low; strings are already sanitised by `map_guardian_err`.
| Verify: Test harness with a fake Guardian returning 429/quota; expect the status
to show the quota message and no edge cycling in logs.

ID: REL-W-11 | Platform: Windows | Severity: Medium
Evidence: `request_edge_rotation` stamps the 600s cooldown *before* resolving the
alternate (`engine.rs:783-790`), then aborts if no global IPv4 resolved
(`engine.rs:817-832`) — the cooldown is burned although nothing rotated. The trigger
counter is per-authority-string (`engine.rs:136-162`, threshold 4/600s at
`:63-64`); in TUN mode authority is a destination IP:port (`engine.rs:480-484`), so
distinct destinations timing out through one broken PoP egress never aggregate.
Status: Confirmed code; Likely effectiveness loss.
User impact: Rotation can be suppressed for 10 minutes by one unresolvable alternate,
and a PoP whose egress is broken for *new* destinations may never rotate because no
single destination repeats 4 times.
Suggested fix: Stamp the cooldown only when the live session is actually closed for
rotation; add a second session-scoped counter (e.g. 8 egress timeouts to any
authority) feeding the same hook.
Effort: S | Risk of fix: Slightly more rotations — bounded by the existing cooldown.
| Verify: Unit tests for both counters/cooldown timing; field log shows at most one
rotation per cooldown.

ID: REL-W-12 | Platform: Both (Windows impact) | Severity: Medium
Evidence: Kill-switch, direct-fallback, domain bypass, ports, DoH endpoint and TUN
mode are snapshotted into `ConnectConfig` at connect (`server.rs:1328-1354`,
applied at `engine.rs:1064-1067`) and never re-read live; the settings handler only
pushes process-bypass live (`server.rs:1688-1693`). Teardown decides blocking from
`last_config`, not current settings (`engine.rs:1928-1932`).
Status: Confirmed.
User impact: Enabling the kill switch while connected, then having the edge die,
tears down *unblocked* (proxy restored, `engine.rs:1963-1970`) despite the setting
being on. Added domain bypasses do nothing until reconnect. Users reasonably expect
toggles to apply when flipped.
Suggested fix: Apply the safe subset live (dialer fallback respecting kill-switch,
domain bypass rebuild) and return a `requireReconnect` flag for kill-switch/TUN/port
changes so the UI can prompt; at minimum make teardown consult current settings for
the kill-switch decision when no reconnect intervened.
Effort: M | Risk of fix: Live kill-switch tightening mid-session must also set
`blocked` consistently. | Verify: Connect without kill switch, enable it, kill the
edge session; expect blocked teardown, not proxy restore.

ID: REL-W-13 | Platform: Both (Windows impact) | Severity: Low
Evidence: (Lead c, reliability slice only.) `Location.latencyMs` snapshot copies are
applied only at list refresh/probe completion (`server.rs:2136,2195`); the 300s cache
TTL (`latency.rs:12`, eviction at `:44-64`) does not expire the snapshot copies, list
refresh is 15-min-stale and only on login/locations/connect-if-empty
(`server.rs:2123`), and probes are skipped while connected in TUN mode
(`server.rs:2166-2168`). Connect picks edges and alternates from these possibly
hours-old values (`server.rs:1408,1432,1438,1317-1326`). Probe≠dial: probes try
addresses sequentially under one 3s cap (`latency.rs:130,162-186`) while dial races
top-3 with a 250ms stagger (`masque.rs:505-560`), so a v6-only-working edge can
probe-fail and be excluded by `fastest_location`'s `ms > 0` rule (`latency.rs:307-319`).
Status: Likely. Which field showed 1485ms is **unconfirmed** — `latencyMs` (TCP+DNS)
vs `exitLatencyMs` (full HTTPS trace, `engine.rs:3137-3173`) need a side-by-side
capture on the user's machine; pure-speed analysis belongs to the speed expert.
User impact: Stale/wrong ranking picks a congested or dead edge at connect and
orders rebuild alternates badly; rebuild fallback (2 failures per host,
`engine.rs:2173-2189`) eventually recovers, at the cost of the first budget slice.
Suggested fix: Re-apply the TTL-aware cache onto the snapshot at connect time
(cache reads only, no blocking probes), and probe with the same staggered race as
the dial path. Effort: S–M | Risk of fix: Low. | Verify: Unit test — expired cache
entry must not influence fastest-pick at connect; field capture of both latency
fields at once to classify the 1485ms report.

ID: REL-W-14 | Platform: Windows | Severity: Low
Evidence: (Lead b — code path only; fallback time unmeasurable here.) The sinkhole
is installed *after* the IPv4 default route (`tun/mod.rs:788-796` vs `:832-847`);
normally a native-call window, but netsh fallbacks are 3s-capped each
(`netcfg.rs:394`). `ipv6_unprotected` is computed once at publication
(`engine.rs:1617-1627` → `tun/mod.rs:170-174`) and never recomputed when the network
changes (`engine.rs:736-755` doesn't touch it). Edge IPv6 addresses are resolved and
kept (`masque.rs:151`) but only IPv4 gets physical pins (`tun/mod.rs:740-741`,
`engine.rs:808-814`), so during a TUN rebuild the sinkhole `::/0` captures v6 edge
attempts (`netcfg.rs:1105-1123`, refused at `tun/mod.rs:1408-1415`).
Status: Hypothesis for leak-window timing; Confirmed for stale-flag and v4-only pins.
Measured: this host has 0 global-IPv6 candidates, so neither install success nor
Happy-Eyeballs fallback latency can be proven here.
User impact: On a dual-stack Windows host: a brief v6-physical window at TUN start
if fallbacks run; a stale "protected" warning state if the sinkhole failed and v6
arrives later; rebuilds that could have used a v6 edge path are forced onto v4.
Suggested fix: Install the sinkhole before the IPv4 default route (adapter/index
already known; rollback paths already remove it), recompute `ipv6_unprotected` in
`on_network_changed`, and filter rebuild edge addresses to pinned-v4 while a
Windows sinkhole is active. Effort: M | Risk of fix: Reordering interacts with
configure rollback — existing cleanup removes sinkhole on errors. | Verify: On a
user dual-stack machine: Happy-Eyeballs app fallback timing and `route print`
snapshots at connect (user-supplied), plus sinkhole-failure injection expecting the
warning to appear.

ID: REL-W-15 | Platform: Both (Windows impact) | Severity: Low
Evidence: Budget is only checked after each attempt (`engine.rs:2192-2196`); one
attempt can take the 15s pass refresh (`engine.rs:2226-2230`) plus a 20s dial
(`engine.rs:2308-2311`). Backoff is deterministic doubling with no jitter
(`engine.rs:705-708,2196`), and the inter-attempt sleep is not cancel-selective
(`engine.rs:2058-2061`).
Status: Confirmed (arithmetic).
User impact: "60s budget" can overrun by ~35s with UI stuck in `Connecting`; all
clients retrying a sick edge do so in lockstep.
Suggested fix: Cap each dial by remaining budget and check the deadline before
dialling; add ±20% jitter to the delay. Effort: S | Risk of fix: Low. | Verify:
Log timestamps of rebuild attempts in a field failure; last attempt ends ≤ budget +
small epsilon.

ID: REL-W-16 | Platform: Windows | Severity: Low
Evidence: Quit disconnects with an 8s timeout, then exits regardless
(`win32.rs:131-139,150`); tao's Exit path is `process::exit`, skipping destructors
(acknowledged at `win32.rs:107-111,1176-1181`). Slow route removal (2s TUN task
timeout `tun/mod.rs:360` + per-route 3s subprocess caps `netcfg.rs:394`) can exceed
it. Synchronous recovery exists only for WM_ENDSESSION (`win32.rs:38-45`);
otherwise recovery waits for next launch (`main.rs:135-146`). Mitigation already
present: disconnect lifts the kill-switch block first (`engine.rs:2474`), so
suppressed routes are restored early.
Status: Likely (needs slow teardown).
User impact: After a normal Quit that timed out, NRPT still points DNS at the dead
tunnel resolver and the system proxy at dead listeners until Todnet is relaunched —
"internet is broken after I quit the VPN app" until next launch.
Suggested fix: On quit timeout, run `SystemProxy::recover()` +
`recover_block_rules()` synchronously before setting `QUIT_READY` (same idempotent
calls as WM_ENDSESSION), after aborting the pending disconnect future.
Effort: S | Risk of fix: Racing the still-running disconnect task — abort it first;
both paths aim at the same restored state. | Verify: VM with artificially slow
teardown, quit, confirm DNS/proxy are sane *without* relaunching.

ID: REL-W-17 | Platform: Both (Windows impact) | Severity: Low
Evidence: Session death sets only state/error (`engine.rs:1874-1877`); rebuild
publication sets `verifying` but not `exit_*` (`engine.rs:2121-2134`); stale
`exitIp/exitCountry` persist until the new probe (500ms delay + 12s client timeout,
`engine.rs:1735,3097`) overwrites or clears them (`engine.rs:1744-1771`).
Status: Confirmed.
User impact: While `Connecting` in a rebuild (up to a minute) and briefly after,
the UI can show the previous edge's exit IP/country as if current.
Suggested fix: Clear `exit_ip/exit_country/exit_latency_ms/exit_error` at the death
transition and at rebuild publication. Effort: S | Risk of fix: None material.
| Verify: Kill a session, poll `/api/state` during rebuild — exit fields empty.

ID: REL-W-18 | Platform: Windows | Severity: Low
Evidence: `recover_block_rules` deletes `killswitch-restore.json` whenever the file
was readable, even if parsing failed or a restore failed (`netcfg.rs:1370-1392`);
`DefaultRoute::restore` returns `()` and swallows both native and `route.exe`
errors (`netcfg.rs:302-324`). Saving-before-suppressing is correct
(`tun/mod.rs:304-320`).
Status: Confirmed.
User impact: A corrupt snapshot or one failed restore at launch permanently loses
the only record of a suppressed physical default route; the machine can be left
with no default route until DHCP re-adds one.
Suggested fix: Make `restore` return success; delete the file only when parse and
all restores succeeded, otherwise keep it and log an error for the next launch
(restore is idempotent — already-exists is treated as success upstream).
Effort: S | Risk of fix: Low. | Verify: Fixture with a corrupt restore file in a VM
appdir; launch must preserve the file and log, not silently delete.

ID: REL-W-19 | Platform: Windows | Severity: Low
Evidence: Elevation relaunches, sleeps a fixed 2s, then quits the old copy
(`win32.rs:1141-1150`); the new copy waits up to 8s for the single-instance mutex
(`main.rs:79-83`) and on failure shows "already running but unreachable"
(`main.rs:85-99`). Old-copy disconnect itself allows 8s (`win32.rs:131`).
Status: Likely on slow/AV-loaded machines.
User impact: Elevate-to-TUN can end with: old copy gone, new copy bounced off the
mutex, tunnel down, user must relaunch manually.
Suggested fix: Old copy waits until the port file/token changes owner (new instance
published its server) with a bounded poll, instead of a fixed 2s sleep.
Effort: M | Risk of fix: Poll must still quit-setup if the elevated copy never
appears (UAC cancelled — already handled by `relaunch_elevated` error path).
| Verify: Slow machine/VM, trigger elevation, expect exactly one instance and a
live TUN without manual relaunch.

ID: REL-W-20 | Platform: Windows | Severity: Low
Evidence: Wake-probe handling is installed only by the GUI window subclass
(`win32.rs:964-974`, handler at `:46-54`); `run_headless` registers nothing
(`main.rs:245-308`). Headless relies on the 30s periodic ping with a 25s timeout
(`masque.rs:684-689`), so post-resume blackholing can last ~a minute vs the GUI's
forced probe (8s + one 2s-grace retry, `masque.rs:790-804`).
Status: Confirmed code difference; user impact Likely but bounded.
User impact: Headless service is slower to notice a dead session after sleep/wake
or network change; renewal itself is wall-clock based and catches up
(`engine.rs:2343-2368`, verified OK below).
Suggested fix: Register a message-only window for `WM_POWERBROADCAST` in headless
mode, or document the detection bound. Effort: M | Risk of fix: Extra hidden window
in service mode. | Verify: Headless instance, suspend/resume the VM/host, compare
time-to-rebuild log timestamps against GUI mode.

---

## Checked and OK (verified sound — do not re-investigate)

- **Pass renewal lead (2 min) is real:** `next_renewal_at` renews 120s before `exp`
  with a 30s floor (`engine.rs:2880-2887`); unit test passes (measured). Renewal
  loops for session life, retries every 30s on failure, handles late wake past
  expiry by fetching fresh (`engine.rs:2355-2368`), and pushes the token into the
  live session (`engine.rs:2399-2421`; `masque.rs:913-917`). Caveat: REL-W-01/10.
- **401/407 handling:** marks `pass_rejected`, wakes the watcher immediately
  (`masque.rs:1095-1106`); death handler drops the cached pass so rebuild fetches a
  new one (`engine.rs:1824-1832`). The in-flight flow still errors (by design).
- **No direct fallback on explicit refusals:** `should_fallback` excludes all
  `ConnectRejected` (`engine.rs:589-595`) — correct fail-closed policy.
- **Kill-switch TUN drain:** adapter kept alive by a writer handle for its Drop
  side-effect (`tun/mod.rs:138-148`), forwarder drains without exiting
  (`tun/mod.rs:1285-1318`), competing routes saved *before* suppression and
  persisted (`tun/mod.rs:304-320`).
- **Blocked-adapter swap on reconnect:** suppressed-route records transfer to the
  engine before the old adapter closes, so no physical default route reopens during
  replacement TUN start (`engine.rs:1422-1438`).
- **System-proxy crash snapshot:** persisted atomically *before* the registry write
  (`sysproxy.rs:129-149`); restore removes the file only on success
  (`sysproxy.rs:74-86,187-210`); GUI startup recovery runs after the single-instance
  lock is held (`main.rs:78-146`). Caveat: headless path (REL-W-04).
- **Generation guards:** publication, rebuild, watcher and exit-probe all check
  generation/pointer identity (`engine.rs:1532-1591,2069-2147,1807-1819,1744-1752`);
  stale sessions cannot overwrite newer state. Rapid-death give-up exists
  (4th death <15s, `engine.rs:1837-1858`; reset on >15s life and on manual connect).
- **Listener/TUN teardown:** publication closes replaced generations
  (`engine.rs:1592-1602`); SOCKS/HTTP `Drop` aborts accept tasks and client sets
  (`socks5.rs:97-112`, `httpproxy.rs` same pattern); TUN close aborts a stuck
  forwarder after 2s (`tun/mod.rs:354-368`) with a threaded `Drop` fallback
  (`tun/mod.rs:394-454`).
- **Dial bounds:** Happy-Eyeballs race aborted on first success, per-address 5s cap,
  overall 20s inner/30s outer (`masque.rs:493-560`, `engine.rs:1341-1344`);
  CONNECT open bounded by session timeout including capacity wait
  (`masque.rs:949-998`).
- **Keepalive/wake probes:** forced probes bypass the 5s debounce and retry once
  after 2s (`masque.rs:700-804`); GUI wake and OS network-change both trigger them
  (`win32.rs:46-54`, `engine.rs:736-755`).
- **Exit verification** never flips connection state; failure lands in the separate
  `exitError` (`engine.rs:1744-1771`, asserted by `types.rs:195-207` tests).
- **TUN hard refusals (kill switch):** wrong resolver or missing IPv6 sinkhole
  refuses the connect with full route cleanup (`tun/mod.rs:549-615`) — the pattern
  REL-W-05 asks proxy mode to follow.
- **Single-instance (GUI):** 8s wait for elevated restart, second copy validates
  `/api/state` before claiming a live instance (`win32.rs:192-313`).
- **IPv6 sinkhole crash-safety:** address/route are adapter-scoped and die with the
  process (`netcfg.rs:26-33,1235-1236`); explicit removal + startup recovery exist
  for clean paths (NRPT is the non-scoped exception, recovered at launch).

## Cross-references for later experts (one line each, no deep-dive)

- **Security:** REL-W-05 is a fail-open kill switch in proxy mode; REL-W-04 lets a
  second process strip a live tunnel's DNS protections — both need SEC review.
- **Security/Platform:** REL-W-18's restore file and `proxy-restore.json` handling on
  corrupt/tampered content.
- **Speed (03):** REL-W-13's probe-vs-dial mismatch and the unclassified 1485ms
  (two different latency fields); REL-W-15's lack of jitter.
- **UX:** REL-W-07 (engine never emits `disconnecting`), REL-W-12 (toggles silently
  require reconnect), REL-W-06 (TUN refusals are log-only), REL-W-17 (stale exit
  info); tray connect failures are log-only (`tray.rs:131-136`).
- **Platform:** REL-W-19 (elevated relaunch race), REL-W-16 (quit-timeout recovery),
  REL-W-20 (headless windows hooks); WM_ENDSESSION runs several 3s-capped netsh
  calls synchronously on the UI thread (`win32.rs:38-45`) — session-end time budget
  is worth a PLT look.
- **Resource:** REL-W-10 (30s Guardian retries under rate limiting); latency probe
  batches (6 concurrent, `latency.rs:266`) after every locations refresh.
- **Android expert:** Windows lacks three things Android has — network-available
  rebuild pause (REL-W-02), TUN-loss engine hook (REL-W-03), and its control plane
  never needs pinning because the app process is excluded from the TUN (REL-W-01
  is Windows-shaped).

## Open questions needing user/device/network input

1. **502/5228:** On the reporting machine in TUN mode, does the same destination
   succeed after a manual location (edge) switch? Is the mode TUN or proxy?
   (Present local log: 0 `Prohibited` hits in 17,242 lines — need the rotated log
   or a fresh capture with addresses redacted.)
2. **1485ms:** Capture `latencyMs` and `exitLatencyMs` side by side on Windows at
   the same moment; which one was reported, and what is local DNS time?
3. **IPv6:** On a dual-stack Windows host — sinkhole install success, app fallback
   timing (unknown here; this host has no global IPv6), `ipv6Unprotected` accuracy
   after a network change.
4. **Sleep/wake:** S3/S4/Modern-Standby resume with Wi-Fi re-association >18s —
   does the forced-probe retry window suffice, GUI vs headless?
5. **Offline/roaming:** How long do the user's real network gaps last (dock/undock,
   Wi-Fi roaming, portal auth)? Determines whether REL-W-02's fix needs a longer
   budget or a true pause/auto-reconnect.
6. **Headless intent:** Is `--headless` meant to be service-exclusive, or may it run
   alongside the GUI (as `smoke-test.ps1` assumes)? Decides REL-W-04's fix shape.
7. **Forwarder deaths:** Any `IP stack stopped` lines in field logs (0 locally)?
   A single occurrence would raise REL-W-03 from conditional to observed.
8. **Settings semantics:** Are kill-switch/domain-bypass toggles intended to apply
   live or to require reconnect (REL-W-12)? Needs a product decision, then UI copy.
