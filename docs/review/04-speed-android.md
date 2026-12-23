# Todnet — Speed / Throughput Review 04 (Android lens)

**Scope:** shared Rust core (`tod-net` latency/MASQUE/engine/TUN/DNS,
`tod-api` connect/locations scheduling) and the Android shell (Java host,
`TodnetVpnService`, JNI `lib.rs`, `tun/android.rs`), judged from the Android
user's perspective. Speed/throughput/latency only — reliability mechanics are
02's, CPU/battery is 06's, security is 08's; cross-refs are one line each.
Built on `00-architecture-map.md`, `01-reliability-windows.md` (REL-W),
`02-reliability-android.md` (REL-A) and `03-speed-windows.md` (SPD-W); prior
claims were re-verified against the working tree, not inherited. Review-only;
the only write is this report. No device/emulator was used, no tunnel was
connected, and no network settings were changed.

**Tree inspected:** HEAD `895f6d0`, workspace 1.3.17, dirty tree (52
`git status --porcelain` entries at review start) — findings apply to the
working tree, as in 00–03.

**Files reviewed (full or targeted reads as noted):**
`crates/tod-net/src/latency.rs` (full), `addressing.rs` (full), `stats.rs`
(full), `masque.rs` (`normalize_proxy_url`, `client_builder`, Android
`connect_edge_tcp`, dial/Happy-Eyeballs, keepalive, `open_tunnel`,
`TunnelConn`), `engine.rs` (`Dialer`/`dial_tunnel_flow`, `connect_inner`,
exit verification, rebuild/`dial_edge`, `warm_control_plane_cache`,
`set_network_available`), `tun/android.rs` (full), `tun/mod.rs` (Android
wrapper, stack config, Windows UDP refusal for contrast), `tun/dns.rs`
(constants, warm/lease/connect/cache paths), `sysproxy.rs` (non-Windows stub),
`socks5.rs` (UDP ASSOCIATE rejection, targeted),
`crates/tod-core/src/settings.rs` (defaults), `crates/tod-auth/src/lib.rs`
(shared client timeout), `crates/tod-api/src/server.rs` (connect/locations/
probe scheduling, auto-connect), `apps/android/src/lib.rs` (full),
`MainActivity.java` (full), `TodnetVpnService.java` (full),
`TodnetTileService.java` (full), `ui/js/app.js` (connect/latency display,
targeted).

**Skipped + reason:** `ui/app.css` and bulk of `app.js` (UX expert);
`ipstack` crate internals (external dependency — assessed from its config/
call sites only, as in SPD-W); Windows `netcfg.rs`/route setup except
contrast greps; res/values, icons, flags, fonts; `Cargo.lock`; Keystore
internals (SEC).

**Measured (read-only, this review):**
- `cargo test -p tod-net latency::` on this host: **2 passed** (parse-target,
  fastest-pick) — shared pure functions only; the `cfg(target_os="android")`
  paths were **not** compiled or run by this host build.
- Host log search: `%APPDATA%\Todnet\app.log` on this machine is the
  **Windows desktop** log. Greps for `tun(android)`/Android-device markers
  found no Android-device lines (hits were Windows probe timeouts and
  `android.clients.google.com` DNS names in the Windows TUN log). **No
  Android logcat or device `app.log` exists on this host** — there is no
  historical Android probe/connect distribution to mine.
- Window/RTT arithmetic below was computed from the literal constants in
  code (via a scratch calculation, values reproduced in SPD-A-02/03). These
  are labelled arithmetic, not measurements.

**Explicitly not measurable here (marked "not measured — requires user's
device" wherever relevant):** end-to-end Android connect time, per-phase
Android timings, achieved throughput on any link, radio promotion/wake-up
cost inside the first probe, peer `MAX_CONCURRENT_STREAMS`, `Builder.
establish()` latency on the user's handset, DNS adoption time by netd, and
QUIC-to-TCP fallback time. Nothing below invents those numbers.

---

## Lead: the 474 ms — REL-A-10 verified from shared + Android code

**Verdict: REL-A-10 (and SPD-W's agreement with it) is correct. In default
Android TUN mode `474ms` can only be `latencyMs` — refute the alternative
(`exitLatencyMs`) for that configuration.**

Chain, all verified this review:

1. `latencyMs` is the per-location field, timed as DNS + sequential bare-TCP
   connect (`latency.rs:113-186`, clock starts at `:127` before
   `lookup_host` at `:163`), shown in location rows/meta
   (`ui/js/app.js:853,887,1100,1264-1284`, slow/mid thresholds 90/180 ms at
   `:1269`).
2. `exitLatencyMs` is set only by the exit probe
   (`engine.rs:1745-1756` writes `st.exit_latency_ms = ms` from
   `probe_exit_via_client`, `engine.rs:3137-3173`), shown once on the
   connected line (`app.js:1053`).
3. In Android TUN that probe never runs: no local HTTP proxy is bound
   (`engine.rs:1378-1394`, `skip_local_proxies = cfg!(android) && tun_mode`),
   `use_direct` requires `cfg!(windows)` (`engine.rs:1719`), so
   `spawn_exit_verification` hits the clean-skip branch
   (`engine.rs:1720-1732`) and `exit_latency_ms` is never assigned.
   `tun_mode` defaults to true on Android (`settings.rs:75`).

The one reopening condition (shared with REL-A-10/SPD-W): if that device was
in **proxy mode**, a local HTTP proxy is bound and `exitLatencyMs` is
possible. Confirming the mode/field is a device question (see Open
questions) — the code conclusion itself is Confirmed.

What 474 ms most likely contains on Android is SPD-A-01; the decomposition
of the specific sample is Likely/Hypothesis, not Confirmed.

---

## Agreement / challenge vs SPD-W (03-speed-windows.md)

| SPD-W | Android verdict | One-line why |
|---|---|---|
| 01 Probe fidelity | **Agree, amplified** | Same code; mobile adds first-DNS-in-timed-section, radio-idle first sample, 3 s cap shared over sequential tries, and probes frozen for a whole TUN session (SPD-A-01). |
| 02 Sequential connect | **Agree core; challenge warm loop** | `warm_control_plane_cache` is `#[cfg(windows)]` (`engine.rs:1287-1288`) — Android never pays it. Android substitutes: VPN-consent bridge, 6 s TUN-fd acquire, per-attempt re-resolve in rebuild (SPD-A-04). |
| 03 ipstack 64 KiB ceiling | **Agree, Android worse** | Identical stack config (`tun/android.rs:340-343`); the ceiling is `window/RTT`, and mobile RTTs make the same window worth less. Windows' "proxy mode escapes it" does not transfer — Android proxy mode routes nothing (SPD-A-02/05). |
| 04 MAX_CONCURRENT / copies | **Agree; challenge "client not the bottleneck"** | No peer-limit handling (grep: 0 hits); Android windows are 1 MiB/8 MiB vs 4/32 MiB desktop (`masque.rs:298-299`) — at high mobile RTT the *stream* window binds before the connection window (SPD-A-03). |
| 05 TUN route-install tail | **Disagree / N-A** | No netsh/route sequence on Android: one atomic `Builder.establish()` (`TodnetVpnService.java:140-156`) via the `start_tun` wrapper that discards edge IPs/kill-switch (`tun/mod.rs:923-932`). Cost becomes the 6 s acquire wait (SPD-A-04). |
| 06 Cold DoH first lookup | **Agree, mixed delta** | Same relay/warm-up race; Android adds 90 s idle-expiry against phone idle periods and no resolver-adoption poll either way. DoH goes through the (protected) edge socket, so self-exclusion failure does not hit it (SPD-A-06). |
| 07 Proxy-mode per-connection cost | **Agree structure; mostly moot** | On Android the loopback listeners serve no system traffic (SPD-A-05), so this cost is paid only by manually-configured/own traffic and the exit probe. |
| 08 Exit probe credibility | **Agree transformed** | In Android TUN the probe is skipped, so there is no inflated `exitLatencyMs` — instead the field is absent, which is exactly what classifies 474 ms above. Proxy mode keeps the Windows behaviour. |
| 09 502 per-attempt RTT | **Agree** | Same CONNECT cost; Android TUN surfaces it as a throttled INFO log only (`tun/android.rs:533-540`, REL-A-09). |
| 10 UDP fast-fail (Checked OK) | **Agree intent; challenge completeness** | First refusal is fast on Android too, but there is **no 200 ms rate limit** (Windows has one, `tun/mod.rs:1649-1671`) and TCP/IPv6 refusal is silent (SPD-A-08, REL-A-13). |

---

## Findings (by severity)

ID: SPD-A-01 | Platform: Android/both | Severity: High
Evidence: `latency.rs:127-130` (clock starts before DNS; one 3 s cap,
`PROBE_TIMEOUT` `:13`, covers DNS + all attempts), `:162-186` (sequential
`TcpStream::connect` per address, `ipv4_first` only at `:166`, **no
per-address deadline, no `is_global` ordering** — the dial applies both,
`masque.rs:484-486`), single sample (no min-of-N anywhere in
`measure_edge_latency`); batch semaphore 6 (`latency.rs:266-282`, permit
acquired before the clock starts, so queueing inflates batch wall-time but
not the recorded value). Selection side: snapshot copies in `locations.json`
persist `latency_ms` (`server.rs:2047-2048` save, `:2014-2015` path) and
outlive the 300 s cache TTL (`latency.rs:12,44-64`); connect reads the
snapshot, never re-reads `cache.get()` (`server.rs:1269,1312-1326` alternate
ordering, `:1345-1353` latency map, `:1408,1432,1438` fastest-pick requiring
`ms > 0`, `latency.rs:307-343`); probes are skipped for the entire
connected-TUN session (`server.rs:2166-2168`) and scheduled only after
locations refresh (`server.rs:2157,2181-2197`). Android: probe sockets are
bare `TcpStream::connect` (`latency.rs:173`, no `protect()` — relies on
self-exclusion, REL-A-05); runtime has **2 workers** (`apps/android/src/
lib.rs:517-519`) shared by server, TUN pump, DNS warm-up and probes.
Status: Confirmed (code); decomposition of the specific 474 ms Likely —
DNS-in-timed-section and sequential dead-address tries are Confirmed
mechanisms, their share of that one sample is not measured.
User impact: On mobile the displayed/picked number conflates carrier/Wi-Fi
resolver latency (first lookup, possibly on an idle radio — mechanism
present in code as "single first sample", cost not measured), dead-address
stalls and true edge RTT in one value. A healthy edge can read 474 ms-class
or fail the 3 s cap entirely (→ excluded by the `ms > 0` rule, or the pick
falls back to the first listed candidate, `latency.rs:332-343`). The value
then freezes: persisted across restarts, stale across the 300 s TTL, and
never refreshed during a TUN session — even though on Android the process
is excluded from its own TUN, so re-probing while connected would measure
the physical path safely (the skip guard at `server.rs:2166-2168` is written
for Windows, where the process is inside the TUN). Network changes
(Wi-Fi→LTE) keep ranking edges by the previous network's numbers, which
also orders the 32 rebuild alternates.
Suggested fix: SPD-W-01 (a)–(d) plus Android deltas: (e) allow probes while
connected-TUN on Android (guard the skip with `cfg!(windows)` or check
self-exclusion/protect the probe socket); (f) discard or separately label a
first sample taken immediately after radio idle (min-of-2 already mitigates
most of this).
Effort: M | Risk of fix: Low (probe/selection code; (e) must not regress
into probing through the tunnel if exclusion failed — protect-or-fail the
probe socket, cf. REL-A-05). | Verify (not measured — requires user's
device): verbose logs on; open Locations on Wi-Fi and on LTE; capture
per-host `elapsed_ms` (`latency.rs:134-137`) plus a side screen of both
`latencyMs`/`exitLatencyMs` fields (proxy mode) to classify 474 ms; repeat
the first probe after ≥30 s of phone idle (radio slept) vs immediately
after browsing — a first-sample penalty shows up as a systematic gap.
Unit tests re-run this review: `latency::` 2/2 pass (host build).

ID: SPD-A-02 | Platform: Android (shared stack) | Severity: High
Evidence: Android `ipstack` config is byte-identical in intent to Windows:
256 KiB read/unacked buffers (`tun/android.rs:340-343` vs `tun/mod.rs:
635-640`), whose own comment states the advertised window "saturates at
64KB (u16, no scaling in ipstack)" (`tun/mod.rs:630-634`). MTU 1500 both
sides (`tun/android.rs:337`, `TodnetVpnService.java:145`). Arithmetic from
code constants (window ÷ RTT, labelled, **not measured**): 64 KiB/round-trip
≈ 5.24 Mbit/s at 100 ms RTT, 2.62 at 200 ms, **1.75 at 300 ms, 1.05 at
500 ms** (per flow; parallel flows each get their own window).
Status: Confirmed (64 KiB ceiling, in-code comment + identical config);
user-visible cap Likely at mobile RTTs.
User impact: In default Android TUN mode a single bulk transfer cannot
exceed roughly window/RTT **toward the OS** — on a 300–500 ms mobile path
that is a ~1–2 Mbit/s structural ceiling per flow (arithmetic above), far
below what the Android H2 stream window would allow (SPD-A-03: 1 MiB →
28.0 Mbit/s at 300 ms). Unlike Windows, there is no proxy-mode escape hatch
on Android (SPD-A-05), so this ceiling applies to *all* TUN traffic.
Suggested fix: Long term L (window-scaling stack, as SPD-W-03); short term
document the per-flow ceiling. Effort: L/S (docs) | Risk of fix: stack swap
is a large behavioural change. | Verify (not measured — requires user's
device): same edge, TUN on, timed single-connection download of a known-size
file vs multi-connection; compare against `window/RTT` using the H2 ping
`rtt_ms` the keepalive already logs (`masque.rs:762-771`) as the RTT input.

ID: SPD-A-03 | Platform: Android/both | Severity: Medium
Evidence: Android client windows 1 MiB stream / 8 MiB connection vs desktop
4 MiB/32 MiB (`masque.rs:298-306`, rationale at `:296-297`); edge socket
buffers 1 MiB both platforms (`masque.rs:424-430`). Peer's
`MAX_CONCURRENT_STREAMS` is never read (grep over `tod-net/src`: 0 hits);
local cap is a fixed 128-permit semaphore (`masque.rs:829`); `open_tunnel`
waits for a permit inside one shared deadline (`masque.rs:961-980`) and only
warns above 48 in-flight (`masque.rs:986-995`). `TunnelConn::poll_write`
copies every chunk (`Bytes::copy_from_slice`, `masque.rs:1316`);
`poll_read` releases connection capacity per read (`masque.rs:1205-1218`).
Arithmetic from constants (labelled, not measured): 1 MiB stream window =
83.9 Mbit/s at 100 ms RTT, 41.9 at 200 ms, **28.0 at 300 ms, 16.8 at
500 ms**; 8 MiB connection window = 223.7 Mbit/s at 300 ms shared across all
streams — so per-stream binds first for single flows, connection window
binds in aggregate. Filling 100 Mbit/s at 300 ms needs a 3.75 MB window
(`rate × RTT ÷ 8`), i.e. ~4× the Android stream window.
Status: Confirmed (constants, no peer-limit handling, per-write copy);
edge's advertised limits Hypothesis (unobservable from code).
User impact: Challenge to SPD-W-04's "desktop client side is not the
bottleneck": on Android at mobile RTTs the 1 MiB stream window is a real
ceiling for proxy-mode/own traffic and the second ceiling (after ipstack,
SPD-A-02) in TUN mode. All streams share one edge TCP connection, so one
lost segment on a lossy mobile link stalls every stream behind it
(head-of-line blocking inherent to MASQUE-over-TCP; H3 is rejected at
`engine.rs:1241-1246`). If the edge advertises <128 streams, excess
CONNECTs queue inside h2 until the 20 s session timeout instead of failing
fast at a known limit.
Suggested fix: SPD-W-04's fix (read peer `MAX_CONCURRENT_STREAMS`, clamp the
semaphore, fail fast) and re-derive the Android window from a target
rate×RTT with an explicit memory budget, rather than a fixed 1 MiB.
Effort: M | Risk of fix: Low–Medium (h2 settings API; raising windows costs
phone RAM — the original reason for the smaller Android values).
Verify (not measured — requires user's device): log edge SETTINGS at
connect (needs an instrumented build or h2 debug), then a
many-connection page load; look for CONNECT queueing unexplained by local
permits, and single-flow throughput near 1 MiB/RTT in proxy mode.

ID: SPD-A-04 | Platform: Android | Severity: Medium
Evidence: Connect sequence (`server.rs:1265` `ensure_valid_auth` → `:1274`
locations refresh if cache empty, 45 s cap `server.rs:2128` → `engine.rs:
1278` unguarded edge DNS `masque.rs:136-145` → `:1324-1327` pass fetch →
`:1341-1344` dial, Happy-Eyeballs race `masque.rs:505-561` → `:1445-1452`
`start_tun` → publish `:1549`). Android deltas, each verified: (a) consent
bridge precedes the POST (`ui/js/app.js:469-473` synchronous
`ensureVpnPermission`, `MainActivity.java:68-97`; continuation via JS
callback `:339-352`); (b) TUN-fd acquire waits up to 6 s for a parked fd or
the establish hook (`tun/android.rs:72-97`), the hook being a synchronous
JNI `Builder.establish()` (`TodnetVpnService.java:115-165`, via
`spawn_blocking` at `tun/android.rs:82`) — cold QS-tile taps with no service
never register the hook and burn the full 6 s (REL-A-02); (c)
`protect_edge_socket()` JNI call serially after TUN-up (`engine.rs:1455-
1457`); (d) rebuild **re-resolves the edge DNS on every attempt**
(`engine.rs:2282-2291`, `cached_ips = None` under `cfg(android)`) with the
same unguarded lookup; (e) 2 Tokio workers (`lib.rs:517-519`) carry server,
connect, TUN pump, DoH warm-up and TLS crypto concurrently. Conversely
Android does **not** pay Windows' `warm_control_plane_cache` (3 sequential
DNS lookups, `#[cfg(windows)]` at `engine.rs:1287-1288`) nor the
route-install sequence (SPD-W-05), and TUN mode skips both proxy binds
(`engine.rs:1378-1394`).
Status: Confirmed (structure); per-phase Android costs not measured.
User impact: Connect latency is still the sum of serial phases, but the
Android sum differs from SPD-W-02's: minus warm-cache/routes, plus consent
round-trip (first connect only), up to 6 s fd-acquire, and a fresh DNS
lookup per rebuild attempt. On a slow carrier resolver the unguarded edge
DNS is paid at connect *and* again inside every rebuild attempt.
Suggested fix: overall connect budget + ~5 s edge-DNS cap (REL-A-11);
overlapping the pass fetch with edge DNS (independent inputs) is possible
but lower-value than capping the unguarded lookup; fail the fd-acquire fast
when no hook is registered instead of waiting 6 s (tile path, REL-A-02).
Effort: M | Risk of fix: over-tight caps fail slow-but-working phones.
Verify (not measured — requires user's device): verbose-log phase deltas
from existing lines — edge selected (`engine.rs:1289-1300`), pass obtained
(`:1331-1339`), edge transport ready (`:1367-1373`), connected (`:1629-
1640`), plus `resolve_ms` (`masque.rs:152-159`) and TLS `duration_ms`
(`masque.rs:446-457`) at debug level — on Wi-Fi vs LTE, cold vs warm cache.

ID: SPD-A-05 | Platform: Android | Severity: Medium
Evidence: `tun_mode` defaults true on Android (`settings.rs:75`). In proxy
mode the engine binds loopback SOCKS5/HTTP (`engine.rs:1382,1393`; bind
helpers at `:3038,3059` → `127.0.0.1:{port}`, `socks5.rs:24`,
`httpproxy.rs:38`), but: the system-proxy apply is a non-Windows no-op
(`sysproxy.rs:104-111`) and is additionally gated `cfg!(windows)` in the
engine (`engine.rs:1653`); grep over `apps/android` finds **no proxy
configuration anywhere** — `MainActivity` never sets a WebView proxy (full
read), external links leave via `ACTION_VIEW` (`MainActivity.java:167-176`),
and the only `openConnection` is the service's loopback `/api/status` poll
(`TodnetVpnService.java:250-251`). SOCKS5 rejects UDP ASSOCIATE
(`socks5.rs:138-143`).
Status: Confirmed.
User impact: Android "proxy mode" routes no system traffic: other apps
cannot use the loopback listeners unless each is manually configured for
`127.0.0.1:1080/8080` (and Todnet's own WebView isn't configured either).
Speed consequence: there is no lighter-weight alternative path — every
Android user pays the full TUN costs above (ipstack ceiling, DoH relay,
userspace splice) or nothing. It also means SPD-W-03's "proxy mode has no
ceiling" observation must not be quoted to Android users.
Suggested fix: hide/disable proxy mode on Android (or label it
"manual-proxy only, this device's configured apps") so the mode switch
doesn't imply system routing. Effort: S | Risk of fix: Low.
Verify (not measured — requires user's device): proxy mode connected; check
a second app's exit IP (expect physical), and Todnet's external-browser
link exit IP (expect physical).

ID: SPD-A-06 | Platform: Android/both | Severity: Medium
Evidence: Relay constants: lookups 6 s (`tun/dns.rs:42`), per-phase 4 s
(`:51`), min-attempt 800 ms (`:62`), warm-up budget 20 s (`:65`), ≤12
in-flight / ≤2 setups (`:68-70`), 512-entry TTL-honouring cache (`:35-36,
954-978`), coalescing (`:510-553`), instant synthetic AAAA NODATA
(`:473-495`), pooled-connection idle timeout 90 s (`:56`), TC-bit →
DNS-over-TCP retry for >1472 B answers (`:34,1012-1016,1031+`). Cold setup:
MASQUE CONNECT + TLS + H2 handshake as separate phases (`tun/dns.rs:
764-804`), Android DoH windows 64 KiB/256 KiB (`:791-795`, irrelevant at DNS
sizes). Android: warm-up spawned at forward-loop start (`tun/android.rs:
388-389`, same as Windows `tun/mod.rs:1280`) but **not gated** — `start_tun`
returns after spawning (`tun/android.rs:350-372`) and `Connected` publishes
without waiting (`engine.rs:1549`). Setup is singleflight under the endpoint
lock held across dial+TLS+H2 (`tun/dns.rs:649-655,703-755`); the setup and
exchange phases carry separate budgets (`:641-653`), so a query losing the
warm-up race pays the setup duration once, not a duplicate handshake.
Self-exclusion: DoH rides `dial_tunnel_flow` (`tun/dns.rs:776-780` →
`engine.rs:458-499`, ignores bypass/fallback) over the protect-or-fail edge
socket (`masque.rs:331-339`) — unlike Guardian/probe traffic (REL-A-05),
DoH-through-tunnel survives an `addDisallowedApplication` failure.
Resolver path: apps query `198.18.0.2` (`TodnetVpnService.java:144`, DNS
server on the Builder); port-53 TCP/UDP is served locally
(`tun/android.rs:494-497,621-626`), other ports to `198.18.0.0/15` are
refused (`:482-493`). Nothing special-cases port 853 (grep-verified
absence in `tun/android.rs`): a Private-DNS/DoT app pays a full CONNECT+TLS
to its resolver with no local cache.
Status: Confirmed (structure/constants); cold-first-lookup cost on mobile
Hypothesis (formula below, no device numbers).
User impact: First uncached lookup after connect serialises ~4–5 RTT-class
steps (CONNECT to edge, TLS to resolver via edge, H2 handshake, query —
arithmetic from the code path; at an *assumed* 300 ms end-to-end RTT-class
that is ~1.2–1.5 s, illustrative only) ahead of the app's own TCP chain.
Two Android amplifiers vs Windows: the 90 s idle expiry makes the cold path
recur after ordinary phone idle/Doze gaps, and the first query after resume
may also pay radio promotion (mechanism only — not measured). The 800 ms
minimum-attempt budget (`dns.rs:62`) is below one cold setup at mobile RTTs
(setup ≈ 3 RTTs ⇒ <800 ms requires RTT ≲ 270 ms, arithmetic), so late
retries inside the 6 s lookup can be classified contended instead of
attempted.
Suggested fix: SPD-W-06's publication gate (short cap) and/or warm the relay
on `nativeNetworkChanged` (`lib.rs:267-274` currently only flips the flag/
forces a probe); scale `DNS_MIN_ATTEMPT_BUDGET` discussion with the RTT
arithmetic above before raising it blindly. Effort: S–M | Risk of fix:
gating delays `Connected` by the warm-up cap; keep inside the connect
budget. | Verify (not measured — requires user's device): verbose log —
first query's `duration_ms` per query (`tun/dns.rs:444-452`) and
`DoH tunnel connection ready … duration_ms` (`:782-788`) after connect,
after 2 min idle, and on repeat names (cache).

ID: SPD-A-07 | Platform: Android | Severity: Low
Evidence: Good news first: `AndroidDevice::poll_read` reads straight into
the caller's buffer, "no per-packet heap copy" (`tun/android.rs:132-164`);
`poll_write` is properly non-blocking via AsyncFd (`:167-211`). Costs:
`copy_counted` uses a **16 KiB buffer on Android vs 64 KiB desktop**
(`stats.rs:173-179`, also `copy_bidirectional_counted` `:276-281`) — per MiB
that is 64 read/write/count cycles per direction vs 16 (arithmetic from
constants), each `TunnelConn` write additionally copying via
`Bytes::copy_from_slice` (`masque.rs:1316`, shared with SPD-W-04) and each
read releasing H2 capacity individually (`masque.rs:1205-1218`, so
16 KiB reads ⇒ ~4× the window-update cadence, h2 batching unknown).
`AndroidEmitter::emit` (ICMP path only) does a **blocking `libc::poll`
(20 ms, up to 5 tries) inline** (`tun/android.rs:226-257`) from async tasks
(`:442-444,615-616,639`) — up to ~100 ms of a Tokio worker per packet under
WouldBlock (arithmetic: 5×20 ms). Windows' emitter is a single synchronous
write attempt, no poll loop (`tun/mod.rs:1077-1085`). Only **2 workers**
exist to stall (`lib.rs:517-519`).
Status: Confirmed (structure/constants); stall incidence Likely rare
(requires TUN-fd backpressure), throughput effect Hypothesis.
User impact: Main data path is sound; the copy-size choice trades a little
CPU/scheduling overhead for phone RAM (the stated intent, `stats.rs:173`).
The emitter is the sharper item: under backpressure, ICMP refusals can park
one of two workers for ~100 ms, delaying unrelated flows scheduled there.
Suggested fix: rate-limit first (SPD-A-08), then make `emit` non-blocking
(queue-and-drop or `spawn_blocking`); consider 32–64 KiB copy buffers if
throughput measurements ever blame cadence. Effort: S–M | Risk of fix: Low.
Verify (not measured — requires user's device): bulk download while a
UDP-speaking app floods a non-DNS port; look for download stalls correlated
with refusal bursts in verbose logs.

ID: SPD-A-08 | Platform: Android/both | Severity: Low
Evidence: Non-DNS UDP is refused with ICMP port-unreachable **per datagram,
with no throttle**: `handle_udp_android` loops read→emit
(`tun/android.rs:627-641`). Windows explicitly rate-limits to one refusal
per 200 ms per flow because "heavy QUIC/WebRTC/P2P traffic would otherwise
emit an ICMP packet (and contend on the raw writer lock) per datagram"
(`tun/mod.rs:1649-1671`) — the Android handler never got that guard, and
each emit also takes the blocking-poll path (SPD-A-07) and contends on the
shared writer mutex (`tun/android.rs:119,224-227`). Sinkholed-IPv6 UDP does
get an explicit ICMPv6 (`tun/android.rs:597-620`), but TCP/IPv6 is silently
dropped (`:474-481`) — REL-A-13 (fallback timing unmeasured). Proxy-mode
UDP: SOCKS rejects ASSOCIATE (`socks5.rs:138-143`), moot on Android per
SPD-A-05.
Status: Confirmed (missing throttle, silent TCP-v6 drop); fallback-time
impact Hypothesis.
User impact: The *first* refusal is still immediate, so QUIC→TCP fallback
costs one attempt (agree SPD-W-10 intent). The cost is everything after:
a WebRTC/media flow or QUIC retry loop generates an unbounded stream of
ICMP writes, each a blocking-poll attempt. Worst case the refusal packet
itself is dropped after retries (SPD-A-07) and the app pays its own timeout
instead — device-dependent.
Suggested fix: port the Windows 200 ms rate limit (`tun/mod.rs:1654-1666`)
into `handle_udp_android`. Effort: S | Risk of fix: None material.
Verify (not measured — requires user's device): QUIC-capable app (e.g.
Chrome/YouTube) first-load timing with TUN on vs off; count refusal log
lines during a WebRTC call.

ID: SPD-A-09 | Platform: Android | Severity: Low
Evidence: Keepalive/probe timeouts are shared with Windows: periodic ping
25 s, probe ping 8 s, forced probe retries **once after 2 s** then tears the
session down (`masque.rs:684-689,790-817`). Rebuild: first delay 1.2 s,
doubling to 8 s, 60 s budget checked only after each attempt
(`engine.rs:700-708,2192-2196`); 2 failures per host before cycling
alternates (`:2173-2189`), each attempt up to 15 s pass-refresh + 20 s dial
(`:2226-2247,2308-2311`) plus Android's per-attempt re-resolve
(`:2282-2291`, SPD-A-04). Android handover enters via `nativeNetworkChanged`
(`lib.rs:267-274`, `TodnetVpnService.java:317-341`) → forced probe
(`engine.rs:2530-2534`); if the flag latches false, the pause loop polls
every 250 ms with no timeout (`engine.rs:2048-2054`, REL-A-03).
Status: Confirmed (constants/paths); "8 s + 2 s too short for a radio
handover" is Hypothesis — no handover timing was measured.
User impact (distinct from REL-A-03/04's correctness bugs): even the healthy
handover path pays probe detection (up to 8 s) → session death → 1.2 s
first rebuild delay → DNS + dial. If the forced probe fires during
re-association and times out, recovery takes the slower rebuild path than
the probe-success path by seconds. Alternates are also ranked by the
pre-handover network's stale latencies (SPD-A-01), so the first host tried
after a Wi-Fi→LTE move may be the wrong network's winner, costing up to two
failed attempts before cycling.
Suggested fix: retry the forced probe on a small ladder (e.g. 2 s, 5 s)
before killing the session; re-probe/re-rank alternates on network change
(folds into SPD-A-01(e)); cap each rebuild dial by remaining budget
(REL-A-11). Effort: S–M | Risk of fix: Low (longer probe grace delays
genuine-death detection by seconds). | Verify (not measured — requires
user's device): repeated Wi-Fi↔LTE handovers mid-session; log timestamps
for probe start/timeout, rebuild attempts, `Connected` — compare
probe-success vs rebuild recovery times.

---

## Android connect-time step budget (code-derived, labelled)

Cost classes are RTT/allocation counts derived from code paths. Nothing in
this table was measured on Android; "measured anchors" are the Windows-host
log aggregates from SPD-W, shown only where the code path is literally
shared. RTT = one round trip on the relevant leg (state your own device
value; do not quote these as timings).

| # | Step | Code location | Seq/Par | Cost class |
|---|---|---|---|---|
| 0 | VPN consent (first TUN connect only) | `app.js:469-473`, `MainActivity.java:85-97,341-352` | Seq (user time) | System dialog; 0 thereafter |
| 1 | Sign-in validity (`ensure_valid_auth`) | `server.rs:1265` | Seq | 0 RTT if token fresh; else FxA round-trip(s) |
| 2 | Server-list fetch if cache empty | `server.rs:1274` → `:2128` | Seq | 45 s cap; SPD-W measured 257–5125 ms **on Windows host**; Android value not measured |
| 3 | Edge choice + 32 alternates | `server.rs:1306-1326,1408` | Seq (in-memory) | Negligible; quality = SPD-A-01 data |
| 4 | Edge DNS (`normalize_proxy_url`) | `masque.rs:136-145` @ `engine.rs:1278` | Seq | 1 resolver RTT typical; **no timeout cap** (REL-A-11) |
| 5 | Guardian pass fetch (+activate/retry) | `engine.rs:1324-1327,2907-2943` | Seq | 1+ HTTPS RTTs; shared client 30 s timeout (`tod-auth/src/lib.rs:36`) |
| 6 | Edge TCP+TLS (Happy-Eyeballs top-3, 250 ms stagger) | `masque.rs:505-561`, Android protected socket `:316-372` | **Par (top-3)** | Windows-log median 238 ms, max 1724 ms (SPD-W, shared code); Android not measured |
| 7 | H2 handshake + settings | `masque.rs:626-638` | Seq | ~1 RTT after TLS |
| 8 | SOCKS/HTTP binds | — | — | **Skipped in Android TUN** (`engine.rs:1378-1394`); local binds in proxy mode |
| 9 | TUN fd acquire + `Builder.establish()` | `tun/android.rs:72-97`, `TodnetVpnService.java:140-165` | Seq | JNI-local; **6 s worst-case wait** if hook unregistered (REL-A-02) |
| 10 | Publish `Connected`; exit probe | `engine.rs:1549,1696,1719-1732` | — | **Skipped in Android TUN** (no traffic gated, no field set) |
| 11 | First DNS via DoH (TUN only) | `tun/dns.rs:764-804` | Races warm-up | Cold: CONNECT+TLS+H2+query serial RTTs (SPD-A-06); warm: 1 query RTT |
| 12 | First app CONNECT per destination | `masque.rs:949-999` | Par across flows | 1 edge RTT each; 128-permit semaphore (SPD-A-03) |

Notably absent vs the Windows budget (SPD-W steps 5/10): no
`warm_control_plane_cache`, no adapter wait, no per-route subprocess
sequence, no 2 s resolver-adoption poll — the Builder installs
address/routes/DNS/MTU atomically at `establish()` (`TodnetVpnService.java:
140-156`). The structural parallelism remains the top-3 dial race (step 6)
and background tasks (DoH warm-up, exit probe in proxy mode).

## Checked and OK (verified sound — do not re-investigate)

- **474 ms classification:** `latencyMs`, necessarily, in default Android
  TUN (Lead above; REL-A-10 confirmed from shared + Android code).
- **Dial race:** top-3 Happy-Eyeballs, 250 ms stagger, 5 s per-address cap,
  abort-on-first-success (`masque.rs:494-561`); on Android each attempt
  connects on a socket protected *before* `connect()` (`masque.rs:316-372`),
  so the SYN egresses physically. Edge socket gets `TCP_NODELAY` + 1 MiB
  buffers + keepalive 30 s/10 s (`masque.rs:417-431`).
- **No Windows-only serial taxes:** `warm_control_plane_cache`
  (`engine.rs:1287-1288`, `#[cfg(windows)]`), route-install sequence
  (SPD-W-05), resolver poll — none run on Android.
- **TUN device path:** read straight into the caller's buffer, no per-packet
  heap copy; non-blocking AsyncFd write (`tun/android.rs:132-211`). Packet
  loop cost is the ipstack window (SPD-A-02), not copies at the fd layer.
- **MTU 1500 is not a mobile-fragmentation problem at the TUN layer:**
  packets terminate in `ipstack` and are re-originated as a TCP stream over
  the edge socket, whose kernel segments to the physical MTU. The inner
  1500 (`TodnetVpnService.java:145`, `tun/android.rs:337`) only bounds inner
  packet size; DNS answers are capped to fit it (`tun/dns.rs:34,1012-1016`).
- **DNS fast paths:** instant AAAA NODATA, coalescing, TTL cache
  (`tun/dns.rs:473-495,510-553,954-978`) — repeat-name latency is fine once
  warm, on Android as on Windows.
- **Probe volume control:** in-flight claiming + 6-permit semaphore
  (`latency.rs:98-110,266-282`) and the batch `try_lock`
  (`server.rs:2184`) prevent probe storms; the recorded value excludes
  semaphore queue time (permit before clock start, `latency.rs:272-273`).
  The problem is probe *fidelity* (SPD-A-01), not volume.
- **Boot path:** `nativeStart` runs on a worker thread (`MainActivity.java:
  201`), auto-connect is a detached spawn (`server.rs:2624-2639`) — the
  WebView/port are not held by a connect handshake. The service poller is
  loopback HTTP every 5 s (`TodnetVpnService.java:234-299`) and
  `nativeEnsureStarted` early-returns once PORT is set (`lib.rs:464-466`) —
  negligible speed cost (its stuck-active flag is REL-A-06/06-expert
  territory, not throughput).
- **Handover plumbing:** `setUnderlyingNetworks` on network callbacks
  (`TodnetVpnService.java:317-369`) keeps protected sockets on the physical
  network across moves; caveats are REL-A-03/04.

## Cross-references (one line each, outside this lens)

- REL-A-10 / REL-W-13: stale latency snapshots — SPD-A-01 is the speed half.
- REL-A-11 / REL-W-09: no overall connect deadline; unguarded edge DNS —
  SPD-A-04's phases are the speed-visible part.
- REL-A-02: tile cold-start 6 s acquire failure — the speed face is in
  SPD-A-04(b).
- REL-A-03/04: `network_available` latching/captive portals — SPD-A-09
  covers only the recovery-time consequence.
- REL-A-05: self-exclusion failure also corrupts probe values (bare sockets,
  `latency.rs:173`) — SPD-A-01(e) must protect-or-fail probes.
- REL-A-13: TCP/IPv6 sinkhole refusal timing — SPD-A-08 concurs, no new
  timing claim.
- REL-W-15: rebuild budget overrun/no jitter — same loop bounds Android
  recovery time (SPD-A-09).

## Open questions (need user's device)

1. **474 ms:** was the device in TUN (default) or proxy mode, and which
   screen showed 474 — a location row (`latencyMs`, predicted) or the
   connected line (`exitLatencyMs`, only possible in proxy mode)? Capture
   both fields, mode, network (Wi-Fi/LTE), and verbose `elapsed_ms` probe
   lines in one session.
2. **First-sample penalty:** after ≥30 s phone idle on LTE, is the first
   probe/lookup systematically slower than an immediate second sample?
   (Decides SPD-A-01(f) and SPD-A-06's radio component — code shows the
   mechanism, not the size.)
3. **Connect phases on device:** per-phase deltas from the existing log
   lines (SPD-A-04 Verify) on Wi-Fi vs LTE, cold vs warm cache — which
   serial step actually dominates?
4. **TUN throughput:** same-edge timed download, single vs parallel flows,
   TUN on — does single-flow peak track 64 KiB/RTT (SPD-A-02) using the
   logged H2 `rtt_ms` as input?
5. **Edge H2 settings:** what `MAX_CONCURRENT_STREAMS`/windows do Mozilla
   edges advertise on the Android dial (needs an instrumented build)?
   Decides whether SPD-A-03's queueing risk is real.
6. **First DNS:** cold first-query `duration_ms` after connect and after
   2 min idle — does the warm-up race (SPD-A-06) usually win, and does the
   90 s idle expiry re-cold it between app uses?
7. **UDP/QUIC experience:** time a QUIC-capable app's first load and a
   WebRTC call with TUN on — immediate TCP fallback, or multi-second stall
   (SPD-A-08)? Is the TCP/IPv6 refusal RST or silence (REL-A-13)?
8. **Handovers:** repeated Wi-Fi↔LTE moves mid-session — probe-success vs
   rebuild recovery times, and does `Connecting` ever stick (SPD-A-09,
   REL-A-03)?

*End of report 04. All line references verified against the working tree
this review; HEAD-only reading will miss dirty-tree changes (see 00 §Scope).*
