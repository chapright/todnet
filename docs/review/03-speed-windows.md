# Todnet — Speed / Throughput Review 03 (Windows lens)

**Scope:** shared Rust core (`tod-net` latency/MASQUE/engine/proxies/TUN,
`tod-api` connect/locations scheduling) and the Windows shell, judged from the
Windows user's perspective. Speed/throughput/latency only — reliability is
01/02's, resource cost is 05's, security is 07's; cross-refs are one line each.
Built on `00-architecture-map.md`, `01-reliability-windows.md` (REL-W) and
`02-reliability-android.md` (REL-A); prior claims were re-verified against the
working tree, not inherited. Review-only; the only write is this report. No
tunnel was connected and no network settings were changed.

**Files reviewed (full or targeted reads as noted):**
`crates/tod-net/src/latency.rs` (full), `addressing.rs` (full),
`stats.rs` (full), `masque.rs` (`normalize_proxy_url`, `client_builder`,
dial/Happy-Eyeballs, keepalive, `open_tunnel`, `TunnelConn`),
`engine.rs` (`Dialer`/`direct_dial`, `connect_inner`, exit verification,
pass fetch, control-plane warming), `tun/mod.rs` (adapter start,
`configure_network`, `forward_loop`, `handle_tcp`/`splice`/`handle_udp`),
`tun/netcfg.rs` (MTU/constants, route helpers, `pin_bypass_hosts`,
`run_hidden`), `tun/dns.rs` (constants, lease/coalesce/cache paths),
`socks5.rs` (full), `httpproxy.rs` (CONNECT/plain relay paths),
`crates/tod-api/src/server.rs` (connect/locations/probe scheduling),
`ui/js/app.js` (latency/exit display greps), `README.md` (resolver notes).

**Skipped + reason:** Android-only hosts except the shared-probe cross-check;
`ui/app.css` and bulk of `app.js` (UX); `ipstack` crate internals (external
dependency — ceiling assessed from its config/call sites only); binaries,
flags, fonts, `Cargo.lock`.

**Measured (read-only, this review):**
- `%APPDATA%\Todnet\app.log` (2,281,239 bytes) parsed by grep: `edge TCP
  connected … connect_ms=` n=10, min 182 ms, median 238 ms, max 1724 ms
  (this counter spans TCP connect **plus** TLS handshake — the timer starts
  at race-spawn in `masque.rs:513` and stops on `connect_tls_attempt`
  return); `loaded N locations in … ms` n=26, min 257 ms, max 5125 ms.
  Debug-level lines (`latency probe … elapsed_ms`, `edge DNS … resolve_ms`,
  TLS/H2 handshake durations, edge-selection) have **0 hits** — verbose
  logging was off, so no historical probe/exit-latency distribution exists
  in this log. `Prohibited`: 0 hits (consistent with REL-W).
- `cargo test -p tod-net latency::tests` (in `foxy-rust/`): 2 passed, 0.00 s
  test time. No other live measurement was substituted for a number.

**Explicitly not measurable here (marked "not measured — requires user's
machine" wherever relevant):** end-to-end throughput in either mode, live
per-RTT costs, the true distribution of `latencyMs`/`exitLatencyMs`, peer
`MAX_CONCURRENT_STREAMS` advertised by Mozilla edges, and TUN packet-loop
CPU per packet. Nothing below invents those numbers; cost classes in the
budget table are code-derived RTT/allocation counts, labelled as such.

---

## Lead analysis: the 1485 ms (Windows) and 474 ms (Android) numbers

Two different quantities are displayed, and they are not interchangeable:

| Field | What is timed | Where shown | Cap |
|---|---|---|---|
| `latencyMs` (`latency.rs:113-186`) | DNS lookup **plus** sequential bare-TCP connects to the edge port, single sample | Location rows/meta (`app.js:853,887,1100,1269-1284`) | 3 s total (`PROBE_TIMEOUT`, `latency.rs:13`) |
| `exitLatencyMs` (`engine.rs:3137-3173`) | Full HTTPS GET to `www.cloudflare.com/cdn-cgi/trace` through the live tunnel (or, Windows TUN, direct via OS routing) | Connected-exit line only (`app.js:1053`) | 12 s client timeout (`engine.rs:3097`) |

**Android 474 ms — REL-A-10 confirmed from the Windows side.** The probe code
is shared, and in Android TUN the exit probe is skipped cleanly
(`engine.rs:1719-1732`: `use_direct` requires `cfg!(windows)`, and no local
proxy is bound), so an `exitLatencyMs` cannot exist in the default Android
mode. 474 ms must be `latencyMs` (unless that device was in proxy mode).
REL-A-10's classification stands; I agree with it.

**Windows 1485 ms — most likely `latencyMs`, unprovable from code alone.**
Reasoning: `latencyMs` is the field rendered at every location-list mention
with slow/mid colouring (`app.js:1269` thresholds 90/180 ms), i.e. the number
a user comparing servers would quote; `exitLatencyMs` appears once, appended
to the connected line. Mechanisms in code that inflate `latencyMs` to the
1485 ms class, in likely order: (1) **DNS is inside the timed section**
(`latency.rs:127-130` starts the clock, then `lookup_host` at `:163`) —
README documents first-resolution stalls of seconds on this class of machine
(`README.md:116-118`), so ~1 s of resolver stall + ~0.2–0.5 s TCP lands
exactly in this range; measured edge TCP+TLS on this host is typically
~200 ms (log median above), so a pure-network 1485 ms TCP connect is the
less likely decomposition. (2) **Sequential per-address tries with no
per-address deadline** (`latency.rs:172-180`): a dead first A record burns
its full OS connect timeout inside the shared 3 s cap. (3) **No global-IP
filter in probes**: `probe_target` applies only `ipv4_first`
(`latency.rs:166`), while the real dial applies `is_global` ordering first
(`masque.rs:151,484-486`) — fake-IP (198.18/15) or otherwise unroutable
answers are attempted and stall. (4) Single sample, no min-of-N, so one
transient stall becomes the displayed/picked value for the whole 300 s TTL.
`exitLatencyMs` **can** also reach 1485 ms easily on Windows TUN (cold DoH
warm-up + TCP + TLS + HTTPS, see SPD-W-06/08), so classification needs a
side-by-side capture — see Open questions. REL-W-13 left this unconfirmed;
the decomposition above is Likely, not Confirmed.

---

## Findings (by severity)

ID: SPD-W-01 | Platform: both (Windows impact) | Severity: High
Evidence: `latency.rs:113-186` (DNS inside the 3 s cap, sequential
`TcpStream::connect` per address, `ipv4_first` only); batch concurrency 6
(`latency.rs:266`) over ~33 edges, background-only scheduling
(`server.rs:2161-2198`, `probe_lock` try-lock at `:2184`); snapshot copies
outlive the 300 s cache TTL and persist across restarts in
`locations.json` (`server.rs:2014-2045` serialises `Location` incl.
`latency_ms`); connect reads snapshot values, never re-reads the TTL cache
(`server.rs:1269,1345-1353`); pick requires `ms > 0` else first candidate
(`latency.rs:307-343`). Measured: locations fetch 257–5125 ms (log, n=26);
probe elapsed lines absent at default log level (0 hits).
Status: Confirmed (code); 1485 ms decomposition Likely (see Lead).
User impact: Displayed latency conflates resolver health, dead-address
stalls and true edge RTT; a ~1.5 s reading can mean "this edge is 200 ms
away and DNS hiccuped once". Edge choice (auto/fastest and the 32-entry
alternate ordering, `server.rs:1312-1326`) then trusts stale, inflated or
absent numbers — worst case picks the first listed edge regardless of path.
Reconnects during a TUN session never re-probe at all
(`server.rs:2166-2168`, REL-W-13/REL-A-10), so the ranking freezes for the
session's life.
Suggested fix: (a) Time DNS separately and exclude it from `latencyMs`
(or show `dnsMs` alongside); (b) race the top-3 addresses with the dial
path's 250 ms stagger (`masque.rs:505-560`) instead of sequential tries,
and apply `global_first` filtering as the dial does; (c) take min-of-2
samples; (d) at connect time re-apply `cache.get()` (TTL-aware) onto the
snapshot instead of trusting persisted copies, and strip `latency_ms` when
saving `locations.json`. Effort: M | Risk of fix: Low (all within
probe/selection code). | Verify (user's machine): verbose log capture of
one Locations open + one auto-connect showing `elapsed_ms` breakdowns
(after fix, DNS vs TCP split), plus a side-by-side `latencyMs` /
`exitLatencyMs` screenshot to classify the 1485 ms report. Not measurable
here — needs the user's resolver/edge paths.

ID: SPD-W-02 | Platform: Windows | Severity: High
Evidence: `connect_inner` (`engine.rs:1251-1696`) is a strict sequence:
optional 45 s-capped server-list fetch (`server.rs:2128-2131`, only if
cache empty) → unguarded edge DNS (`masque.rs:136-145`, awaited at
`engine.rs:1278`, no application timeout — also REL-W-09) →
**`warm_control_plane_cache()` on every Windows connect**
(`engine.rs:1287-1288`): up to 3 hostnames resolved sequentially, 3 s each
(`engine.rs:2773-2797`; hosts from `engine.rs:2752-2767`) → Guardian pass
fetch (`fetch_pass_with_retry`, `engine.rs:2907-2943`; shared client 30 s
timeout, `tod-auth/src/lib.rs:36`) → `dial_h2` (Happy-Eyeballs race is
parallel, `masque.rs:501-561`) → sequential SOCKS then HTTP bind
(`engine.rs:1382,1393`) → TUN setup (sequential, SPD-W-05) → publish.
Measured: `locations` fetch alone took up to 5125 ms in this host's log.
Status: Confirmed.
User impact: Connect latency is the **sum** of every phase; a slow resolver
pays it three times over (server list, edge DNS, control-plane warm) where
one cached resolution would do. The warm loop's only consumer is the
kill-switch-blocked reconnect path (REL-W-01) — on a normal connect it is
pure added latency (sub-second when DNS is healthy, up to ~9 s when it is
not), paid even in proxy mode where pins are never used.
Suggested fix: Run `warm_control_plane_cache` concurrently with the pass
fetch (or only when `blocked_tun`/`blocked_routes` is present, mirroring
the pin condition at `engine.rs:1313-1319`), and reuse the edge DNS result
across phases instead of re-resolving. Give `normalize_proxy_url` a ~5 s
cap (REL-W-09). Effort: S–M | Risk of fix: Low — warming is a cache
optimisation, not on the critical path of a blocked reconnect if started
at blocked-state entry. | Verify: user's machine, verbose log timestamps
across two connects (normal vs blocked-reconnect): warm step should no
longer serialise the normal path.

ID: SPD-W-03 | Platform: Windows (TUN) | Severity: High
Evidence: `ipstack` configured with 256 KiB read/unacked buffers
(`tun/mod.rs:627-641`) — but the code's own comment states the advertised
window "saturates at 64KB (u16, no scaling in ipstack)" (`tun/mod.rs:631-634`).
Per-flow in-flight data toward the OS is therefore window/RTT-bound
regardless of buffer size. MTU 1500 (`netcfg.rs:25`, applied at
`tun/mod.rs:493,628`); Wintun ring 4 MiB (`tun/mod.rs:495`).
Status: Confirmed (64 KiB window ceiling, in-code); user-visible throughput
cap undefined without an RTT — not measured.
User impact: A single bulk download/download-heavy page in TUN mode cannot
exceed roughly 64 KiB per round-trip to the origin through the userspace
stack (e.g. ~5 Mbit/s at 100 ms RTT — code-derived arithmetic, not a
measurement). Parallel flows help (each gets its own window), but one
large transfer is structurally capped far below what the H2 windows
(4 MiB/32 MiB, SPD-W-04) would allow. This is the TUN path's hard ceiling;
proxy mode does not have it.
Suggested fix: Long term, raise the ipstack window (window-scaling-capable
stack) or splice at the packet level; short term, document the per-flow
ceiling honestly. No config knob in the current `ipstack` version fixes
the u16 window. Effort: L (stack swap) / S (docs) | Risk of fix: stack
replacement is a large behavioural change — needs its own reliability
pass. | Verify (requires user's machine + a real tunnel): timed download
of a known-size file in TUN vs proxy mode on the same edge; if TUN peaks
near window/RTT, confirmed.

ID: SPD-W-04 | Platform: both | Severity: Medium
Evidence: Client windows are generous on desktop — 4 MiB stream / 32 MiB
connection (`masque.rs:295-310`, `max_frame_size` 64 KiB) — but the peer's
`MAX_CONCURRENT_STREAMS` is **never read** (grep: no handling in
`tod-net`); the local cap is a fixed 128-permit semaphore
(`masque.rs:829`). `open_tunnel` waits for a local permit under one shared
deadline (`masque.rs:962-980`) and logs queued streams only above 48
in-flight (`masque.rs:986-995`). `TunnelConn::poll_write` copies every
chunk via `Bytes::copy_from_slice` (`masque.rs:1316`); `poll_read` releases
connection capacity per read (`masque.rs:1205-1218`).
Status: Confirmed (no peer-limit handling; copy per write); edge limit
value Hypothesis — Mozilla edge settings not observable from code.
User impact: If the edge advertises fewer concurrent streams than 128,
excess CONNECTs queue inside the h2 layer until the 20 s session timeout
instead of failing at a known limit — page loads needing many parallel
connections stall invisibly. The single TCP connection also couples
streams: the 32 MiB connection window is shared, so one slow-reading
stream's queued DATA holds capacity hostage for all others (the in-code
rationale at `masque.rs:287-294` acknowledges the mechanism while sizing
around it). The per-write `copy_from_slice` adds a memcpy of every
payload chunk on top of the H2/TLS framing copies.
Suggested fix: Read the peer's `MAX_CONCURRENT_STREAMS` from the h2
connection settings and size/clamp the local semaphore to it (fail fast
with a retryable error instead of queueing to timeout); consider
`send_data` of borrowed buffers where the `Bytes` API allows, avoiding
the copy. Effort: M | Risk of fix: Low–Medium (h2 crate settings API;
must keep the permit-per-live-tunnel invariant). | Verify (needs user's
machine): verbose log of edge SETTINGS at connect + a many-connection
page load (browser devtools waterfall) — look for CONNECT queueing delay
unexplained by local permits.

ID: SPD-W-05 | Platform: Windows (TUN) | Severity: Medium
Evidence: `configure_network` (`tun/mod.rs:698-862`) runs sequentially
before `Connected` is published: per-edge-IP host routes
(`tun/mod.rs:739-754`, native fast path, `route.exe` fallback at
50–150 ms each per `tun/mod.rs:1199-1201`) → `pin_bypass_hosts`
(`netcfg.rs:1399-1457`: per-domain DNS with 2 s timeout **sequentially**,
then `route.exe` per resolved address — note this helper uses the
subprocess directly, not the native `add_host_route`) → address/resolver
→ default route → DNS flush → 7 local-prefix routes (`netcfg.rs:1009+`)
→ IPv6 sinkhole → NRPT. Each `run_hidden` subprocess is capped at 3 s
(`netcfg.rs:394`). Adapter wait up to 8 s (`tun/mod.rs:508`).
Status: Confirmed (structure); per-machine cost Likely under AV scanning
subprocess creation.
User impact: TUN connect adds a route-installation tail that grows with
edge-IP count and bypass-domain count; on a machine where each
`route.exe` spawn costs 50–150 ms (code comment), a handful of bypass
domains adds seconds before traffic flows — after the edge dial already
succeeded. Proxy mode pays none of this.
Suggested fix: Resolve bypass domains in parallel (bounded fan-out like
the latency probes) and pin via the native `add_host_route` helper;
install edge/local routes without per-route logging round-trips.
Effort: M | Risk of fix: Low (ordering constraint — pins before default
route — must be preserved). | Verify (user's machine): connect-time log
timestamps with 0 vs 5 bypass domains configured.

ID: SPD-W-06 | Platform: Windows (TUN) | Severity: Medium
Evidence: Every uncached name in TUN mode pays: MASQUE CONNECT to the DoH
host (`tun/dns.rs:776-780`) + TLS handshake (`:781`) + H2 handshake
(`:796-804`) on a cold pooled connection, then the query round-trip,
inside a 6 s lookup budget with 4 s per phase (`tun/dns.rs:42,51`).
Connection setup is singleflight under the endpoint lock with a 2-setup
limit (`tun/dns.rs:68-70,695-755`); the background warm-up
(`dns.rs:357-376`, spawned at `tun/mod.rs:1280`) races the first real
query. Cache: 512 entries, TTL-honouring to 300 s (`tun/dns.rs:35-36,954-978`);
identical concurrent questions coalesce (`:510-553`); AAAA gets an instant
synthetic NODATA (`:473-495`). DNS-over-TCP retry path exists (`:1031+`).
Status: Confirmed (cold-path structure); warm-up race outcome Likely
depends on timing — not measured.
User impact: First page load after every TUN connect serialises
DNS-through-tunnel (multiple sequential RTTs) ahead of the application's
own TCP+SYN+CONNECT chain; a query that loses the warm-up race additionally
queues behind another lookup's setup. Repeat names are fast (cache), and
proxy mode avoids this cost entirely (the app resolves locally / CONNECTs
by name). A stalled first setup can also burn the lookup budget that
Windows would have used to retry (see budget rationale `dns.rs:38-41`).
Suggested fix: Block publication of `Connected` (or at least first
traffic) on warm-up completion with a short cap (~2 s), warm both
endpoints, and consider a small always-on negative/positive prefetch for
the resolver hostnames themselves. Effort: S–M | Risk of fix: delays
`Connected` by the warm-up cap on slow edges (REL-W interplay: keep the
cap inside the overall connect budget). | Verify (user's machine): time
first-lookup after connect, TUN on, cold vs warm (log `duration_ms` per
query already emitted at `tun/dns.rs:444-452` at debug level).

ID: SPD-W-07 | Platform: both (proxy mode) | Severity: Medium
Evidence: Per-connection cost: accept-task `JoinSet` spawn
(`socks5.rs:71-75`, `httpproxy.rs:85-89`), two 64 KiB copy buffers per
flow (`stats.rs:276-281`, `copy_bidirectional_with_sizes`), counted-writer
atomic per write (`stats.rs:125-150`), plus the `TunnelConn` copy
(SPD-W-04). Plain-HTTP path forwards exactly one request with
`Connection: close` and a manual 64 KiB relay loop
(`httpproxy.rs:381-428`), so each plain-HTTP request pays a fresh MASQUE
CONNECT; CONNECT-tunneled traffic reuses the client socket normally
(`httpproxy.rs:317-322`).
Status: Confirmed (structure); throughput impact at typical desktop
connection rates Likely small — not measured.
User impact: Proxy mode adds a userspace hop (socket → buffers → H2 →
TLS → edge socket) versus TUN's equivalent splice; at desktop rates this
shows up as latency per new connection (CONNECT RTT to edge, SPD-W-09)
more than raw bandwidth. The one-request-per-tunnel plain-HTTP behaviour
multiplies CONNECT setups for HTTP (non-TLS) browsing.
Suggested fix: None urgent for CONNECT traffic; if plain-HTTP latency
matters to users, reuse the tunnel for sequential requests on the same
client connection (requires careful response-boundary handling already
present for framing). Lower priority than SPD-W-03/04. Effort: M |
Risk of fix: Medium (framing bugs would corrupt responses). | Verify
(user's machine): browser timing for an HTTP (port 80) page vs HTTPS page
through the system proxy.

ID: SPD-W-08 | Platform: both | Severity: Low
Evidence: Exit verification sleeps 500 ms then runs a full HTTPS probe
(`engine.rs:1734-1740,3137-3173`) — through the local HTTP proxy, or
direct on Windows TUN (`engine.rs:1713-1719`). It runs in background and
never gates `Connected` (`engine.rs:1692-1696`). Probe client is cached
(`engine.rs:3073-3113`). In this host's log, "exit verified" lines land
~2–3 s after edge-TCP-connected lines (500 ms sleep + probe RTTs; the
probe ms value itself is not logged, only the IP at `engine.rs:1753-1756`).
Status: Confirmed (background, cached client); bandwidth contention
Hypothesis (one short TLS+GET, negligible unless edge is saturated).
User impact: Minimal delay risk; the real cost is **measurement
credibility**: `exitLatencyMs` includes cold DoH (Windows TUN), TCP, TLS
and HTTPS round-trips, so it systematically overstates edge RTT and can
hit the 1485 ms class on a healthy ~200 ms edge (see Lead). Users
comparing it against `latencyMs` rows are comparing different quantities.
Suggested fix: Label the UI field distinctly ("exit check") or exclude
the 500 ms-class warm-up effects by timing from first byte; log the probe
ms at INFO alongside the IP for supportability. Effort: S | Risk of fix:
Low. | Verify: user's machine, both fields captured at the same moment
(shared with SPD-W-01's verify).

ID: SPD-W-09 | Platform: both | Severity: Low
Evidence: A 502 CONNECT refusal costs one full CONNECT round-trip per
attempt (`masque.rs:1065-1153`); the error body is drained under the same
20 s deadline (`masque.rs:1124`) but normally EOFs immediately. No retry
or negative caching: proxy mode returns 502 to the client
(`httpproxy.rs:301-306`), TUN mode drops the flow
(`tun/mod.rs:1497-1530`). Reliability handling (no rotation, no fallback)
is REL-W-06/REL-A-09 — this finding is time-cost only.
Status: Confirmed (per-attempt RTT cost); aggregate user cost Likely
small.
User impact: Apps retry refused destinations (e.g. port 5228-class push
traffic) indefinitely, each attempt paying a CONNECT RTT and failing
identically; the user-visible symptom is slow-failing connections, not
slower successful ones.
Suggested fix: Short negative cache per (authority) for explicit
`ConnectRejected` refusals (e.g. fail fast for 30–60 s before re-trying
the edge), independent of the rotation question in REL-W-06.
Effort: S | Risk of fix: Low (fail-fast window bounded; manual location
switch clears it). | Verify (user's machine): timed repeated attempts to
a refused destination with/without the cache.

ID: SPD-W-10 | Platform: both | Severity: Low
Evidence: TUN: non-DNS UDP is refused with ICMP port-unreachable, rate-
limited to one refusal per 200 ms per flow (`tun/mod.rs:1640-1671`);
DNS/53 is relayed (SPD-W-06). Proxy mode: SOCKS5 rejects UDP ASSOCIATE
(`socks5.rs:138-143`), HTTP proxy carries TCP only. UDP timeout in the
stack is 30 s (`tun/mod.rs:629`).
Status: Confirmed.
User impact: QUIC/WebRTC/voice over UDP either fails fast to TCP (TUN —
one wasted attempt, then TCP happy-eyeballs) or bypasses the proxy
entirely (proxy mode — outside tunnel; security aspect is 07's). Speed
cost is bounded to the first failed attempt in TUN mode; no user-selectable
UDP relay exists to fall back on.
Suggested fix: None for speed (fail-fast ICMP is already the fast path);
document that UDP apps fall back to TCP in TUN mode. Effort: S (docs) |
Risk of fix: n/a. | Verify (user's machine): QUIC-capable browser timing
with TUN on — confirm immediate TCP fallback vs multi-second QUIC timeout
(the ICMP refusal, `tun/mod.rs:1667-1670`, is what makes this fast).

---

## Connect-time budget (code-derived, NOT measured unless noted)

Cost classes are RTT-counts/allocation counts derived from code paths.
"Measured anchors" are the two log aggregates from this host (see header);
everything else requires the user's machine.

| # | Step | Code location | Seq/Par | Cost class |
|---|---|---|---|---|
| 1 | Sign-in validity (`ensure_valid_auth`) | `server.rs:1265` | Seq | 0 RTT if token fresh; else FxA round-trip(s) |
| 2 | Server-list fetch if cache empty | `server.rs:1274` → `2128` | Seq | **Measured: 257–5125 ms** (log n=26); skipped when `locations.json`/cache warm |
| 3 | Edge choice (fastest pick) + 32 alternates | `server.rs:1306-1326,1408` | Seq (in-memory) | Negligible; quality depends on SPD-W-01 data |
| 4 | Edge DNS (`normalize_proxy_url`) | `masque.rs:136` | Seq | 1 resolver RTT typical; **no timeout cap** (REL-W-09) |
| 5 | Control-plane cache warm (Windows) | `engine.rs:1287,2773` | Seq | Up to 3 sequential DNS lookups — pure overhead on normal path (SPD-W-02) |
| 6 | Guardian pass fetch (+activate/retry) | `engine.rs:2907-2943` | Seq | 1+ HTTPS RTTs; transient retries add 500 ms/1 s sleeps |
| 7 | Edge TCP + TLS (Happy Eyeballs top-3 race, 250 ms stagger) | `masque.rs:501-561` | **Par (top-3)** | **Measured: TCP+TLS median 238 ms, max 1724 ms** (log n=10) |
| 8 | H2 handshake + settings | `masque.rs:626-638` | Seq | ~1 RTT after TLS |
| 9 | SOCKS5 + HTTP bind (proxy mode) | `engine.rs:1382,1393` | Seq | Local socket binds, ~ms |
| 10 | TUN adapter + routes + resolver verify (TUN mode) | `tun/mod.rs:483-694` | Seq | Adapter wait ≤8 s + sequential route subprocesses (SPD-W-05); 2 s resolver poll (`tun/mod.rs:550`) |
| 11 | Publish `Connected`; exit probe starts in background | `engine.rs:1532-1602,1696,1735` | — | Probe does not gate traffic (SPD-W-08) |
| 12 | First DNS via DoH (TUN only) | `tun/dns.rs:776-804` | Seq on first use | CONNECT + TLS + H2 + query RTTs if cold (SPD-W-06) |
| 13 | First app CONNECT per destination | `masque.rs:949-999` | Par across flows | 1 edge RTT each; semaphore-capped at 128 (SPD-W-04) |

Typical healthy-path total (warm cache, proxy mode) is dominated by steps
6–8 (three sequential edge RTT-class operations). Cold-cache or TUN
connects additionally pay steps 2, 5 and 10 serially — the only structural
parallelism on the path is the top-3 dial race (step 7) and the background
exit probe (step 11).

## Checked and OK (verified sound — do not re-investigate)

- **Warm paint without network:** `locations.json` snapshot serving means
  launch/paint and a warm-cache connect skip the server-list fetch
  entirely (`server.rs:2014-2048,2123-2125`; README corroborates the
  ~0.3–0.5 s fetch claim class). The staleness half of this is SPD-W-01.
- **Dial race:** top-3 Happy-Eyeballs with 250 ms stagger, per-address 5 s
  cap, abort-on-first-success (`masque.rs:494-561`) — the connect path's
  one genuinely parallel step; measured median 238 ms TCP+TLS on this host.
- **H2 window sizing (desktop):** 4 MiB/32 MiB with an in-code rationale
  tied to RTT/BDP (`masque.rs:287-310`) and 1 MiB edge socket buffers
  (`masque.rs:424-430`) — the client side is not the bottleneck; the peer
  stream limit (SPD-W-04) and the TUN stack window (SPD-W-03) are.
- **Keepalive PING cost:** one H2 PING per 30 s, 5 s debounce on probes
  (`masque.rs:680-820`) — negligible bandwidth; forced-probe retry grace
  (2 s) prevents wake-up false kills. No speed finding.
- **Probe dedupe:** in-flight host claiming + batch semaphore prevent the
  probe storms that repeated Locations visits would otherwise cause
  (`latency.rs:98-110,250-299`; `server.rs:2184`). The problem is probe
  *fidelity* (SPD-W-01), not probe volume.
- **DNS fast paths:** instant synthetic AAAA NODATA (`tun/dns.rs:473-495`),
  identical-question coalescing (`:510-553`), TTL-honouring cache with
  quarter-eviction instead of flush (`:964-976`) — repeat-name latency in
  TUN mode is fine once warm.
- **ICMP fast-fail for UDP:** first datagram is refused immediately
  (`tun/mod.rs:1655-1671`), so QUIC-to-TCP fallback costs one attempt,
  not a handshake timeout.

## Cross-references (one line each, outside this lens)

- REL-W-13 / REL-A-10: stale latency snapshots — SPD-W-01 is the speed
  half; the reliability half (wrong edge picked) stays with 01/02.
- REL-W-06 / REL-A-09: 502 refusal rotation/surfacing — SPD-W-09 covers
  only the per-attempt time cost and negative-cache option.
- REL-W-09 / REL-A-11: no overall connect deadline — SPD-W-02's warm-loop
  and DNS-cap items are the speed-visible part of the same phases.
- REL-W-15: rebuild budget overrun/no jitter — same loop bounds reconnect
  latency; fix there bounds time-to-recover.
- REL-A-13: TCP-v6 sinkhole refusal timing (Android) — Windows equivalent
  is the ICMPv6 path at `tun/mod.rs:1366-1373,1600-1625`, already fast-fail.
- Security (07): proxy-mode UDP bypass (SPD-W-10) and `direct_dial`
  private-IP refusal costs are correctness there, latency here.

## Open questions (need user/machine input)

1. **1485 ms classification:** on the reporting Windows machine, capture
   `latencyMs` (location row) and `exitLatencyMs` (connected line) at the
   same moment, plus verbose-log probe lines. Which field showed 1485 ms,
   and what was local DNS time in that probe?
2. **474 ms classification:** confirm the Android device was in default TUN
   mode (REL-A-10 predicts `latencyMs` necessarily) — proxy mode would
   reopen the question.
3. **TUN throughput:** same-edge timed download, TUN vs proxy, single flow
   vs parallel flows — does TUN single-flow peak near the 64 KiB/RTT
   ceiling of SPD-W-03?
4. **Edge H2 settings:** what `MAX_CONCURRENT_STREAMS` do Mozilla edges
   advertise (verbose log / h2 settings dump)? Determines whether
   SPD-W-04's local 128 cap ever binds against the peer.
5. **First-DNS after TUN connect:** cold first-lookup `duration_ms` from
   the debug query log on the user's machine — does the warm-up race
   (SPD-W-06) usually win?
6. **Probe fidelity in the field:** with verbose logging on the reporting
   machine, what fraction of `latencyMs` samples are DNS-dominated vs
   TCP-dominated? Decides SPD-W-01 fix (a) vs (b) priority.

*End of report 03. All line references verified against the working tree
this review; HEAD-only reading will miss dirty-tree changes (see 00 §Scope).*
