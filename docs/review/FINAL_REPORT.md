# Todnet — Final Review Report (Lead Reviewer, subagent 15)

**Scope:** full-codebase review of Todnet (Windows + Android) in
`C:\Users\Expertbook\Desktop\projects\foxy` (codebase root `foxy-rust/`).
HEAD `895f6d0` (`fix(security): wintun SHA-256 check, blocked edge pin,
cert-store signing (v1.3.14)`), workspace version **1.3.17**, dirty tree
(52 `git status --porcelain` entries re-confirmed at writing; all findings
apply to the working tree, incl. untracked Android files). **Review only —
no source was changed.** The only write of this pass is this file. Synthesis
of reports `00`–`14` (`foxy-rust/docs/review/`), with every Critical/High
re-verified against the code itself by the lead reviewer (evidence in the
Adjudication Log).

**Method:** read 00–14 in full; merged duplicates to canonical findings;
verified each Critical/High at its cited `file:line` regions; resolved
inter-expert disagreements from code; closed the three leads (474/1485 ms,
502 port 5228, IPv6 sinkhole). No tunnel was connected, no device/emulator
used, no numbers invented — reused numbers cite their measuring report.

**Count check (executed):** raw findings **192** (REL 34, SPD 19, RES 21,
SEC 23, PLT 29, UX 36, CQ 30) → merged **120** canonical findings
(Critical 2, High 26, Medium 51, Low 41; raw severities were C2/H41/M81/L68).
The brief's "~165" estimate was wrong; the executed count is 192→120.

---

## Executive summary

Todnet's core design is sound where it was hardened (fail-closed TUN
refusals, no direct fallback on explicit CONNECT refusals, generation
guards, DPAPI/Keystore plumbing, signed releases), and every expert's
Checked-OK sections agree on that. The risks concentrate not in cryptography
but in **liveness and truth-telling**: the engine and its surfaces repeatedly
report "Protected/Connected" while traffic is blackholed or egressing
direct, on both platforms, through several independent mechanisms.

Top risks by priority area (reliability > consistency > speed > performance
> security > UX > maintainability; severity outranks area — see tension note):

- **Reliability:** session death while offline (Windows) and callback death
  (Android) burn the 60 s rebuild budget with no auto-recovery; a Guardian
  pass fetch can be routed into the dead tunnel it is trying to replace
  (Windows); the intended-connected state does not survive process death or
  Android system (Always-on) starts; the Windows TUN forwarder can die
  silently with the UI still "Connected".
- **Consistency:** settings toggles (kill switch, bypass) apply at connect
  time but the UI says "Saved"; the three state surfaces (UI, shade/tile,
  tray) routinely disagree; Android's network callback — the basis of
  handover recovery — never registers on the shipped build.
- **Speed:** the latency probe conflates DNS failure with edge distance and
  feeds a stale snapshot ranking; connect phases are largely serial
  (Windows pays a control-plane DNS warm loop that only blocked reconnects
  use); the userspace TCP stack has a hard 64 KiB window ceiling.
- **Performance (resources):** a 30 fps flag canvas + backdrop blur while
  visible-and-connected; a 1 s state poll shipping all locations; an Android
  service poller that rebuilds the foreground notification every 5 s;
  per-record log flush+metadata. None measured on device — all code-derived
  with recipes.
- **Security:** one **Critical** — on Windows the API token is fetchable by
  any local process (incl. another user's) via `GET /`, and published to a
  plaintext file; the same token authorises an elevated instance. Android
  mitigates this well (boot header) but has its own fail-open kill-switch
  lifetimes and a commonly-plaintext secret store. *Tension, stated
  explicitly:* security ranks fifth in the priority order, yet SEC-W-01 is
  Critical, so by severity it ranks **first overall** in the table below and
  in the Top 10. Priority order breaks ties within a severity, never across
  severities.
- **UX:** raw English engine strings reach Persian users verbatim; connecting
  shows no phase/elapsed for up to two minutes; Android surface text
  ("Todnet connected") is wrong for every non-connected state.
- **Maintainability:** no tests exercise connect/rebuild/renewal/TUN
  lifecycle on either platform (91 host lib tests + 19 JS source-pattern
  guards certify pure functions); errors are stringly-typed end to end,
  which blocks the UX error-code fix at the type level.

Overall state: **shippable core, untrustworthy edges.** Nothing found
requires redesign; the Top 10 are targeted fixes, mostly S–M effort.

---

## The three leads — final verdicts

### (a) 474 ms (Android) / 1485 ms (Windows) latency

Two different quantities exist and must never be compared: `latencyMs`
(per-location probe: DNS + sequential bare-TCP connects, one 3 s cap,
`latency.rs:113-186`) and `exitLatencyMs` (full HTTPS trace through the live
tunnel, `engine.rs:3137-3173`, 12 s timeout).

- **Android 474 ms = `latencyMs` — Confirmed for default TUN mode.**
  In Android TUN the exit probe is skipped cleanly (no local HTTP proxy is
  bound; `use_direct` requires Windows — lead-verified
  `engine.rs:1719-1732`), so `exitLatencyMs` cannot exist there. Confidence
  is high *conditional on mode*: if that device was in proxy mode, the
  classification reopens. The number most likely contains carrier-resolver
  DNS time inside the timed section (clock starts before `lookup_host`,
  `latency.rs:127-130` — read) plus sequential dead-address tries
  (`latency.rs:172-180` — read), not edge RTT. Decomposition of the specific
  sample: Likely, not measured.
- **Windows 1485 ms — Likely `latencyMs`, unprovable from code alone.**
  SPD-W's decomposition stands: DNS inside the timed probe, no per-address
  deadline, no global-IP filter, single sample frozen for the 300 s TTL and
  persisted in `locations.json`. Measured anchors on the dev host (report
  03): edge TCP+TLS median **238 ms** (n=10, min 182, max 1724) and
  locations fetch **257–5125 ms** (n=26) — so a ~1 s resolver stall + ~0.2–0.5 s
  TCP lands exactly in the 1485 class, while a pure-network 1485 ms TCP
  connect is the less likely reading. `exitLatencyMs` can also reach 1485 ms
  on cold Windows TUN (cold DoH + TLS + HTTPS). **What settles Windows:**
  a side-by-side capture on the reporting machine of both fields at the same
  moment (location row vs connected exit pill, `app.js:1053`), plus mode
  (TUN/proxy) and verbose-log probe `elapsed_ms` lines. Until then:
  classification confidence **Low–Medium (Likely)**, mechanisms Confirmed.

Canonical finding: **SPD-W-01** (aliases SPD-A-01, REL-W-13, REL-A-10, UX-W-06).

### (b) 502 "Destination IP Prohibited on port 5228"

**Verdict: edge egress-policy refusal, handled fail-closed, surfaced
nowhere.** Every non-2xx CONNECT becomes `ConnectRejected`
(`masque.rs:1089-1153` — lead-read; body capped 2048 B, flattened);
only 401/407 replace the session (`masque.rs:1095-1106`); explicit refusals
never fall back direct (`engine.rs:589-595`). No code treats port 5228
specially (grep-verified by REL-W/REL-A/SEC-W; the only hit is a test
fixture). The reason text comes only from the TLS-authenticated Mozilla
edge — no spoofing path and no credential leak (SEC-W lead verdict, agreed).
The refusal is **not corroborated in the dev-host log** (0 `Prohibited` hits
in ~17.3k lines, reports 01/03). It is also **not proven** that rotating
edges helps: egress policy may be uniform across edges (Hypothesis, both
REL experts).

**Recommended handling** (canonical **REL-W-06**, Medium): count repeated
IP/Port-Prohibited refusals per authority like `connection_timeout`
rotations (`engine.rs:69-76`), rotate once under the existing 600 s
cooldown, surface the last refusal reason in status/notification (the
phrasing already exists in `explain_dial_error`), and add a short
negative-cache fail-fast per authority (SPD-W-09) so retrying apps stop
paying a CONNECT RTT per attempt. **Never direct-fallback.** Deciding test:
on the reporting device, note the failing destination, switch location
manually, retry identically — refusal following the *edge* means rotation
helps; following the *destination/port* means uniform policy and the fix is
honest surfacing only.

### (c) IPv6 sinkhole

**Proven from code:** both platforms capture IPv6 into the TUN and refuse it
locally. Windows: ULA `::/0` sinkhole installed by `netcfg.rs`, TCP-v6
refused (`tun/mod.rs:1405-1415` — lead-read) and unknown-network packets
answered ICMPv6 unreachable (`tun/mod.rs:1366-1372` — lead-read); with the
kill switch on, a missing sinkhole **refuses the connect**
(`tun/mod.rs:581-615`, report 01/07). Android: `::/0` + ULA + DNS install
atomically in one `Builder.establish()` (`TodnetVpnService.java:140-144` —
lead-read); UDP-v6 gets ICMPv6, TCP-v6 is silently dropped
(`tun/android.rs:474-481`, report 02/04). `ipv6Unprotected` is computed
once at Windows-TUN publication and hard-coded `false` off-Windows — it
proves almost nothing (SEC-W-11).

**Not proven:** that the sinkhole route *wins* metric selection on an
arbitrary dual-stack host (no read-back verification exists); the install
window while netsh fallbacks run (3 s caps, after the IPv4 default route on
Windows); Happy-Eyeballs fallback time (silent TCP drop → RST or timeout is
ipstack/client-stack dependent); flag accuracy after network change or late
DHCPv6 addresses; Android OEM netd behaviour for secondary users/work
profiles. **Proxy mode has no IPv6 protection at all** (part of REL-W-05/
SEC-W-03). The dev host has **0 global-IPv6 candidates** (measured, report
01), so none of the above could be observed here.

**Dual-stack test recipe (summary):** on a host/device with global IPv6 —
`route print -6` / `ip -6 route` + `dumpsys connectivity` before and during
TUN (confirm `::/0` via the tunnel adapter is best-metric); visit an
IPv6-preference test page and capture the *physical* NIC for v6 SYNs/DNS
(expect none); time a v6-preferring app's first connection tunnel-up vs
down (RST vs silence); toggle networks and deliver a late DHCPv6 address
(flag staleness); force-fail the sinkhole with kill switch on (expect
refused connect). Android: repeat from a second user/work profile.

Canonical: **REL-W-14** (aliases SEC-W-11, REL-A-13), Low.

---

## Top 10 improvements

Ranked by severity, then priority order (reliability > consistency >
speed > performance > security > UX > maintainability). #1 is a Critical
security hole included regardless of security's fifth-place priority — said
explicitly per brief. Value = severity × reach ÷ risk; the largest structural
speed item (ipstack ceiling) is sequenced to Phase 3 because its fix is a
stack swap, despite High severity.

| # | Fix | Why (user impact) | Effort/Risk | Closes |
|---|---|---|---|---|
| 1 | **Stop serving the API token over HTTP on Windows** — boot header / native injection like Android's, token-less HTML shell, stop writing `api-token`, split elevated IPC from HTTP API | Any local/cross-user process takes full control incl. of the elevated instance (SEC-W-01, Critical) | L / M (startup plumbing, both shells; Android pattern exists) | SEC-W-01 (+hardens SEC-A-06) |
| 2 | **Make silent breakage loud** — Windows forwarder-death → engine notification; UI renders `st.error` while Connected as degraded; Android shade/tile state-specific truth | "Protected" while blackholed or leaking is the worst failure shape on both platforms | S UI + S engine / Low | UX-W-01, REL-W-03, UX-A-01, PLT-A-08, REL-A-14 |
| 3 | **Kill switch must fail closed in proxy mode** — apply failure ⇒ Error/blocked, never Connected+error-string; Android: kill requires TUN, proxy mode labelled unprotected | The switch silently does nothing exactly when it is needed (registry/AV/GPO failure; Android proxy mode routes nothing) | M / Low (intended hard failures) | REL-W-05, SEC-W-03, SEC-A-02, SPD-A-05 |
| 4 | **Persist intended-connected on Android** — marker at publication, reconnect on sticky/Always-on restart regardless of `auto_connect`, prompt FGS on system start, dedup revoke transitions | OEM kill / reboot / another VPN silently reopens physical routing under kill switch | M / Low–M (metered reconnect bounded by rapid-death rules) | REL-A-01, SEC-A-01, REL-A-07, PLT-A-02 |
| 5 | **Fix the network-available signal end to end** — add `ACCESS_NETWORK_STATE`; guard `onLost` by tracked network; VALIDATED gates budget only; Windows derives flag from physical gateway and auto-retries on return | Handovers/portals currently burn the rebuild budget and never recover without manual reconnect; Android callback is dead code today | S (permission) + M/L (Windows retain-config) / Low | PLT-A-01, REL-A-03, REL-A-04, PLT-A-12, RES-A-09, REL-W-02 |
| 6 | **Pin control plane across rebuild/renewal (Windows); fail closed on Android self-exclusion failure** | Session dying near pass expiry can never rebuild — manual disconnect is the only recovery | M (W) / S (A) / Low | REL-W-01, REL-A-05, PLT-A-05 |
| 7 | **Single-instance-guard `--headless` before any recovery** | A second headless copy (incl. the shipped smoke script) strips a live tunnel's NRPT/sinkhole/routes silently | S / Low | REL-W-04, SEC-W-02 |
| 8 | **Make the QS tile work cold** — start service + consent path from tile, honest state/subtitle mapping, delayed second refresh | The no-open connect surface cannot make a first connection and fails silently after 6 s | S–M / Low–M (boot race) | REL-A-02, UX-A-03, PLT-A-10 |
| 9 | **Fix latency probe fidelity + labelling** — split DNS timing, race top-3 like dial, global-IP filter, min-of-2, TTL re-apply/strip persisted `latency_ms`, label both quantities with age, allow Android probes in TUN | Edge choice and rebuild alternates trust resolver stalls and hours-old snapshots; users quote meaningless numbers (474/1485 ms) | M / Low | SPD-W-01, SPD-A-01, REL-W-13, REL-A-10, UX-W-06 |
| 10 | **De-serialise connect** — drop/parallelise the Windows control-plane warm loop on the normal path, cap edge DNS ~5 s, overall connect budget with named phase errors | Connect latency is the sum of serial phases; a sick resolver is paid 3× (measured locations fetch up to 5125 ms on dev host) | S–M / Low | SPD-W-02, SPD-A-04 (+REL-W-09 phases) |

First Phase-3 item (not Top 10 by value/risk): **SPD-W-03** ipstack 64 KiB
window ceiling — structural for every TUN user, but the fix is a
window-scaling stack (L, large behavioural change) and needs the user's
machine measurement first. **CQ-W-01** (discarded token saves, S effort) is
a Phase-0 quick win below despite High severity, because maintainability
ranks last by the agreed priority order.

---

## Ranked table of all findings (merged, 120)

Sorted by severity, then priority order (REL reliability > PLT consistency/
platform > SPD speed > RES performance > SEC security > UX > CQ
maintainability). **FinalID** = canonical (clearest original ID); all source
IDs listed. Status: **C** Confirmed in code · **C/D** Confirmed code,
magnitude/trigger needs device · **L** Likely · **H** Hypothesis.

### Critical

| FinalID | Sev | Plat | Short title | Source IDs | Status |
|---|---|---|---|---|---|
| SEC-W-01 | Critical | W | API token served via `GET /` (any local/cross-user process) + plaintext `api-token` file; same token authorises elevated instance | SEC-W-01 | C |
| UX-W-01 | Critical | Both | Silent broken tunnel: `st.error` invisible while Connected; Windows forwarder death unnotified; Android shade says "connected" for every state | UX-W-01, REL-W-03, UX-A-01, PLT-A-08, REL-A-14 | C (display/hook); trigger C/D |

### High

| FinalID | Sev | Plat | Short title | Source IDs | Status |
|---|---|---|---|---|---|
| REL-W-01 | High | Both | Guardian pass fetch through dead TUN in rebuild/renewal (Windows pins only initial blocked connect; Android variant if self-exclusion fails) | REL-W-01, REL-A-05, PLT-A-05 | C |
| REL-W-02 | High | W | `network_available` never set on Windows; >60 s outage/captive portal burns rebuild budget, no auto-retry | REL-W-02 | C |
| REL-W-04 | High | W | Second `--headless` runs recovery before single-instance mutex, strips live tunnel's protections | REL-W-04, SEC-W-02 | C |
| REL-W-05 | High | Both | Kill-switch fail-open in proxy mode (apply failure stays Connected; Android proxy mode protects/routes nothing) | REL-W-05, SEC-W-03, SEC-A-02, SPD-A-05 | C |
| REL-W-12 | High | Both | Settings snapshot at connect; kill-switch/bypass/etc. inert until reconnect while UI says "Saved" | REL-W-12, UX-W-03, UX-W-14 | C |
| REL-A-01 | High | A | Intended-connected not persisted: process death / system Always-on start never reconnects; revoke can false-publish blocked | REL-A-01, SEC-A-01, REL-A-07, PLT-A-02 | C; OEM timing C/D |
| REL-A-02 | High | A | QS tile cold-start cannot connect (never starts service/requests consent), silent 6 s failure; tile state mapping wrong | REL-A-02, UX-A-03, PLT-A-10 | C |
| PLT-A-01 | High | A | `ACCESS_NETWORK_STATE` absent → network callback never registers (swallowed); `onLost` latch + no VALIDATED handling dormant behind it | PLT-A-01, REL-A-03, REL-A-04, PLT-A-12, RES-A-09 | C (dead callback); latent C/D |
| PLT-W-01 | High | W | Uninstall strands system proxy / NRPT / suppressed routes; no uninstall-time cleanup | PLT-W-01 | C absence; consequence L |
| PLT-W-02 | High | W | Different-admin elevation lands in wrong profile (signed-out app, wrong HKCU hive) | PLT-W-02 | C path; outcome C/D |
| PLT-A-03 | High | A | Android lockdown ("Block connections without VPN") blocks unprotected control-plane/probe sockets | PLT-A-03 | L |
| PLT-A-07 | High | A | First-connect dialogs stacked (notifications + VPN consent) with no priming; denial has no recovery path | PLT-A-07, UX-A-02, UX-A-07 | C |
| SPD-W-01 | High | Both | Latency probe fidelity: DNS inside timed sequential probe, stale persisted snapshots, no dial-style race/filter/min-of-N | SPD-W-01, SPD-A-01, REL-W-13, REL-A-10, UX-W-06 | C |
| SPD-W-02 | High | Both | Serial connect phases; Windows warm-cache loop every connect is pure overhead normally; unguarded edge DNS | SPD-W-02, SPD-A-04 | C |
| SPD-W-03 | High | Both | ipstack 64 KiB window ceiling (u16, no scaling) caps single-flow TUN throughput at ~window/RTT | SPD-W-03, SPD-A-02 | C ceiling; cap C/D |
| RES-W-01 | High | Both | Flag background: 30 fps canvas + backdrop blur continuously while visible and connected | RES-W-01, RES-A-01, UX-W-13, UX-A-12 | C mechanism; CPU% C/D |
| RES-A-02 | High | A | Service poller does JNI + HTTP + unconditional `promoteForeground` rebuild every 5 s while connected | RES-A-02 | C; mAh C/D |
| SEC-W-04 | High | W | Elevation via `runas` from a writable path with no path/signer verification | SEC-W-04 | C |
| UX-W-02 | High | Both | Raw English engine/FxA strings reach toasts/UI (incl. FA); no stable error codes (stringly Rust→API→JNI→Java) | UX-W-02, CQ-W-05, CQ-A-06 | C |
| UX-W-04 | High | Both | Connecting shows no phase/elapsed; rebuild indistinguishable from first connect; possible 120 s hang | UX-W-04 | C |
| UX-A-04 | High | A | Host disables pinch zoom; font-scale change recreates Activity and loses UI state (Windows half remains Hypothesis) | UX-A-04, UX-W-18 | C (A) |
| UX-A-05 | High | A | Touch targets <48 dp; landscape/tablet widths fall back to 26 dp desktop sizes | UX-A-05 | C (CSS) |
| CQ-W-01 | High | Both | `accounts.save()` discarded after FxA token rotation (login/refresh) → silent permanent sign-out; Android encrypt-failure silently plaintext | CQ-W-01, CQ-A-02 | C |
| CQ-W-02 | High | Both | No tests for connect/rebuild/renewal/TUN lifecycle, Android cfg, JS DOM, or smoke depth | CQ-W-02, CQ-A-09, CQ-W-08, CQ-W-14 | C inventory |
| CQ-A-01 | High | Both | `panic="abort"` + log-mutex poison unwraps + JNI unwrap before panic hook → process (and TUN fd) death | CQ-A-01, CQ-W-03, CQ-W-10 | C; trigger rare |
| CQ-A-03 | High | A | `ndk-context` `Once` + GlobalRef replacement → dangling context after stop/start; Activity-fallback leak | CQ-A-03 | C logic; shape C/D |

### Medium

| FinalID | Sev | Plat | Short title | Source IDs | Status |
|---|---|---|---|---|---|
| REL-W-06 | Medium | Both | 502 Destination-IP/Port-Prohibited: no rotation counting, no surfacing, no negative cache | REL-W-06, REL-A-09, SPD-W-09 | C; rotation benefit L |
| REL-W-07 | Medium | Both | `Disconnecting` declared/handled but engine never assigns it; teardown shows Connected | REL-W-07 | C |
| REL-W-09 | Medium | Both | No overall connect deadline; cancel not raced vs TUN-start/DNS; cancel-teardown generation race | REL-W-09, REL-W-08, REL-A-11 | C components; race L |
| REL-W-10 | Medium | Both | Renewal ignores `Retry-After`, no offline gate; quota/429 surfaces later as generic edge error | REL-W-10, RES-A-10 | C |
| REL-W-11 | Medium | Both | Edge-rotation cooldown stamped before resolve (burned on abort); per-authority counter fragments in TUN | REL-W-11 | C |
| REL-A-06 | Medium | A | Java `tunnelActive` never cleared by Rust disconnect → zombie sticky service, poller resurrects runtime | REL-A-06, PLT-A-04 | C; race L |
| REL-A-08 | Medium | A | Android TUN bypass inert (process + domain); no platform split tunnelling (its UI-offers claim is outdated — see Adjudication) | REL-A-08, PLT-A-06 | C |
| PLT-W-03 | Medium | W | Autostart: installer Run value, in-app setting, headless hook three writers disagree | PLT-W-03 | C |
| PLT-W-04 | Medium | W | Logon autostart is unelevated; TUN silently downgraded to proxy at auto-connect | PLT-W-04 | C |
| PLT-W-05 | Medium | W | System-proxy apply clobbers PAC/per-protocol/ProxyOverride; restore overwrites mid-session drift | PLT-W-05 | C; GPO loop H |
| PLT-W-06 | Medium | W | Competing default route never checked at TUN start; sinkhole/teardown fallbacks resolve adapter by name | PLT-W-06 | C absence; fight H |
| PLT-W-07 | Medium | W | Tray Connect failures log-only/silent; tray strings English-only | PLT-W-07, UX-W-12 | C |
| PLT-W-09 | Medium | W | Session/power events unhandled (WTS, `TaskbarCreated`, `QUERYENDSESSION`); headless has no wake hook | PLT-W-09, REL-W-20 | C absences |
| PLT-A-09 | Medium | A | No prompt FGS promotion on connect initiation; pre-tunnel window killable by platform/OEM | PLT-A-09 | C structure; OEM C/D |
| SPD-W-04 | Medium | Both | Peer `MAX_CONCURRENT_STREAMS` never read (local 128 queues to timeout); per-write `Bytes` copy | SPD-W-04, SPD-A-03, RES-W-04 | C; peer value H |
| SPD-W-05 | Medium | W | TUN route-install tail sequential (`route.exe` per pin/bypass domain) | SPD-W-05 | C structure |
| SPD-W-06 | Medium | Both | Cold DoH serialises first lookup (CONNECT+TLS+H2+query); 90 s idle expiry re-colds it | SPD-W-06, SPD-A-06 | C structure; cost C/D |
| SPD-W-07 | Medium | Both | Proxy-mode per-connection userspace hop; plain HTTP = one request per tunnel | SPD-W-07 | C structure |
| SPD-A-08 | Medium | Both | Android UDP refusal unthrottled + blocking emitter poll; TCP/IPv6 sinkhole refusal silent (Windows fast-fail OK) | SPD-A-08, SPD-W-10, SPD-A-07, RES-A-05 | C (A) |
| RES-W-02 | Medium | Both | 1 s `/api/state` poll ships all ~33 locations every second; second independent session timer | RES-W-02, RES-A-03 | C |
| RES-W-03 | Medium | Both | Log `push`: `metadata()`+`flush()` per record under global mutex; eager `format!` at debug sites | RES-W-03, RES-A-07 | C |
| RES-A-04 | Medium | Both | 30 s H2 PING = ~120 radio wakeups/hour idle (bytes negligible, radio tail is not) | RES-A-04 | C cadence; magnitude C/D |
| RES-A-06 | Medium | Both | Unbounded per-flow tasks and default Tokio blocking pool; no caps (Android-shaped RES-W-09) | RES-A-06, RES-W-09 | C structure |
| SEC-W-05 | Medium | Both | Direct-fallback during rebuild egresses physical (≤~60 s) with no "unprotected" surfacing | SEC-W-05 | C (opt-in) |
| SEC-W-06 | Medium | Both | Unauthenticated loopback SOCKS5/HTTP listeners (Android: proxy-mode residual) | SEC-W-06, SEC-A-05 | C |
| SEC-W-07 | Medium | Both | Loopback endpoint env overrides inherited across elevation → Bearer token to local listener | SEC-W-07 | C code; inheritance C/D |
| SEC-W-08 | Medium | Both | Destination authorities + exit IP persisted in default-level logs | SEC-W-08, SEC-A-09 | C |
| SEC-W-09 | Medium | W | Bypass pins punch session-long physical holes for shared IPs; stale pins after CDN moves | SEC-W-09 | C (documented) |
| SEC-A-03 | Medium | A | Keystore plaintext fallback + boot-ordering gap → saved tokens commonly at rest in cleartext | SEC-A-03 | C; prevalence C/D |
| SEC-A-04 | Medium | A | Blocked→reconnect handover closes old TUN before new establish (physical window ≤ ~6 s + failure) | SEC-A-04 | C sequence; duration C/D |
| UX-W-05 | Medium | Both | Locations loading rendered as empty; client 20 s timeout vs server 45 s fetch | UX-W-05 | C |
| UX-W-07 | Medium | Both | Error-notice actions offer wrong remedies (quota→Locations; not-signed-in→no Sign-in) | UX-W-07 | C |
| UX-W-08 | Medium | Both | Offline/boot renders signed-out gate or stale fake-Connected from last poll | UX-W-08 | C; race L |
| UX-W-09 | Medium | Both | Contrast: light accent 4.30:1 and hover 3.56:1 fail AA (computed); flag-glass secondary text worst-case ~3.42:1 | UX-W-09 | (a) C arithmetic; (b) L |
| UX-W-10 | Medium | Both | Screen-reader/keyboard: form errors unannounced, danger-button pre-focused, no selected-state semantics, account name collapses (A) | UX-W-10, UX-A-13 | C |
| UX-W-11 | Medium | Both | Quota reset date / as-of time never shown; no low-quota warning | UX-W-11 | C |
| UX-W-17 | Medium | Both | Theme flash at boot; Android OS night flip never re-syncs system bars/background | UX-W-17, UX-A-09 | C |
| UX-A-06 | Medium | A | Back handling desyncs JS view from WebView history → a dead back press | UX-A-06 | C logic; count C/D |
| UX-A-08 | Medium | A | Native surfaces follow OS locale, UI follows in-app language; English literals in Java | UX-A-08, UX-W-21 | C strings |
| UX-A-10 | Medium | A | IME/OTP: no `one-time-code` autocomplete, tab bar can stick hidden, no enterkeyhint | UX-A-10 | C; (i) L |
| UX-A-11 | Medium | Both | Phone captcha: cannot enlarge, IME covers centred modal, wrong-answer copy promises a new image | UX-A-11, UX-W-20 | C structure |
| CQ-W-04 | Medium | Both | Blocking synchronous saves under `inner`/settings locks stall the whole control plane | CQ-W-04 | C |
| CQ-W-06 | Medium | W | Non-hermetic live-OS tests (adapters, gateway, live PID attribution) | CQ-W-06 | C |
| CQ-W-07 | Medium | W | No self-update and no in-app update prompt; manual zip/setup replacement only | CQ-W-07 | C absence |
| CQ-A-04 | Medium | A | 8 empty/no-log Java `catch (ignored)` blocks; shallow log-and-proceed pattern | CQ-A-04 | C inventory |
| CQ-A-05 | Medium | A | JNI return-code conflation: toggle/state/boot failures indistinguishable from success | CQ-A-05 | C |
| CQ-A-07 | Medium | A | Service boot synchronous on main thread; poller thread never joined; unsynchronised `secretKey()` | CQ-A-07 | C; ANR C/D |
| CQ-A-08 | Medium | A | Pending Java exceptions not cleared on secret/appdir/open-url JNI paths | CQ-A-08 | C code; abort H |
| CQ-A-10 | Medium | A | Release job `--clobber` of `SHA256SUMS.txt` silently drops Windows hash entries | CQ-A-10 | L (gh semantics) |
| CQ-A-11 | Medium | Both | `build-apk.ps1` fragilities: prerelease versionCode collision, silent readelf/zipalign fallback, lexical tool sort (+ CQ-W-13 regex) | CQ-A-11, CQ-W-13 | C code; trigger H |
| CQ-A-13 | Medium | A | Tunnel constants duplicated Java↔Rust; dead Java/Rust code; triplicated `loadLibrary` policies | CQ-A-13 | C |

### Low

| FinalID | Sev | Plat | Short title | Source IDs | Status |
|---|---|---|---|---|---|
| REL-W-14 | Low | Both | IPv6 sinkhole: Windows installs after IPv4 route + stale `ipv6Unprotected`; Android TCP-v6 refusal silent | REL-W-14, SEC-W-11, REL-A-13 | C code; leak window H |
| REL-W-15 | Low | Both | Rebuild budget overruns by up to ~35 s (checked after attempt); no jitter; sleep not cancel-selective | REL-W-15, SPD-A-09 | C arithmetic |
| REL-W-16 | Low | W | Quit 8 s timeout exits regardless; proxy/DNS recovery deferred to next launch | REL-W-16 | L |
| REL-W-17 | Low | Both | Stale exit IP/country/latency shown during rebuild verification (copyable) | REL-W-17, UX-W-16 | C |
| REL-W-18 | Low | W | Restore snapshots fail oppositely: killswitch file deleted on failure; proxy file kept forever, no repair UI | REL-W-18, PLT-W-11 | C |
| REL-W-19 | Low | W | Elevation handover fixed 2 s sleep; slow machines can bounce the new copy off the mutex | REL-W-19 | L |
| REL-A-12 | Low | A | Pending-connect-after-consent lives only in JS; recreate loses it; `startService` failure reports success | REL-A-12 | C path; rare L |
| PLT-W-08 | Low | W | Tray icon binary: blocked/connecting/error all show the disconnected fox | PLT-W-08 | C |
| PLT-W-10 | Low | W | Tray 6 s notice expiry never scheduled → tooltip sticks indefinitely | PLT-W-10 | C logic |
| PLT-W-12 | Low | W | Window geometry: maximized state not persisted; off-monitor centre discards saved size | PLT-W-12 | C; minimized-rect H |
| PLT-W-13 | Low | W | Frameless window: no Snap Layouts/Alt+Space; OS Close hides to tray instead of quitting | PLT-W-13 | C behaviour |
| PLT-W-14 | Low | W | Tray icon sized by system DPI only; no `WM_DPICHANGED` refresh | PLT-W-14 | C code; visual H |
| PLT-W-15 | Low | W | WebView2 gate mismatch: installer checks key-exists, app requires `pv` value; offline dead-end | PLT-W-15 | C divergence |
| PLT-W-16 | Low | W | Installer upgrade `Sleep(1000)` vs 8 s quit budget; silent downgrade over newer exe | PLT-W-16 | C code |
| PLT-A-11 | Low | A | `configChanges` gaps (fontScale/locale recreate); no WebView state save/restore | PLT-A-11 | C |
| PLT-A-13 | Low | A | Private DNS (DoT) neither handled nor detected; strict-mode outcome OEM-dependent | PLT-A-13 | H |
| SPD-W-08 | Low | Both | Exit probe systematically overstates RTT (cold DoH+TLS+HTTPS) and is unlabelled | SPD-W-08 | C |
| RES-W-05 | Low | W | Traywatch thread wakes 2×/s forever (status clone) even hidden/disconnected | RES-W-05 | C |
| RES-W-06 | Low | W | Two WebView2 profiles on dev host (~107 MB measured); no size bound or cleanup | RES-W-06 | C (sizes measured) |
| RES-W-07 | Low | W | Per-flow full TCP-table snapshot + `OpenProcess` syscalls when process-bypass configured | RES-W-07 | C |
| RES-W-08 | Low | W | Synchronous pre-window recovery subprocesses can delay first paint on slow/AV machines | RES-W-08 | C ordering; delay H |
| RES-W-10 | Low | W | Binary lean (measured 8.71 MB exe / 4.36 MB zip); current installer size unmeasured | RES-W-10 | C |
| RES-A-08 | Low | A | APK `.so` STORED uncompressed (measured 9.29 MB in 9.11 MiB APK): ~2× download for faster load | RES-A-08 | C (measured) |
| SEC-W-10 | Low | Both | DPAPI decryptable by same-user code by design; logout retains valid secrets on disk, no FxA revoke | SEC-W-10 | C |
| SEC-W-12 | Low | Both | Router has no explicit body limit or login-attempt throttle | SEC-W-12 | C absence |
| SEC-W-13 | Low | Both | Guardian pass JWT signature unverified locally; Hawk construction failure degrades to empty header | SEC-W-13 | C; impact Low |
| SEC-A-06 | Low | A | Android token residuals: boot secret = API token (no rotation), unauthenticated assets fingerprint the port | SEC-A-06 | C |
| SEC-A-07 | Low | A | Foreground notification defaults public on lockscreen (shows connected + exit country) | SEC-A-07 | C code; rendering C/D |
| SEC-A-08 | Low | A | No `FLAG_SECURE` (screenshots/Recents leak UI); bulk logs copy arms clipboard with destinations | SEC-A-08 | C absence |
| SEC-A-10 | Low | A | JS bridge attached unconditionally, incl. data/error pages | SEC-A-10 | C; needs XSS |
| UX-W-15 | Low | Both | Signed-out Settings/Logs tabs silently reroute to VPN view | UX-W-15 | C |
| UX-W-19 | Low | W | 760 px minimum window: topbar overflow arithmetic puts controls at risk | UX-W-19 | H |
| UX-A-14 | Low | A | Overscroll glow disabled; no pull-to-refresh | UX-A-14 | C |
| UX-A-15 | Low | A | Cold start is a blank themed screen with no mark/progress | UX-A-15, RES-A-11 | C ordering; duration C/D |
| CQ-W-09 | Low | Both | Release profile lacks `overflow-checks`; httpproxy length sites not fully audited | CQ-W-09 | H (absence C) |
| CQ-W-11 | Low | Both | Renewal spawns before aborting predecessor; watcher/exit tasks fire-and-forget unstored | CQ-W-11 | C structure |
| CQ-W-12 | Low | Both | `transport="h3"` passes settings validation but can never connect | CQ-W-12 | C |
| CQ-W-15 | Low | W | DPAPI/registry `from_raw_parts` zero-length corners unaudited (discipline sound at audited sites) | CQ-W-15 | L sound; corners H |
| CQ-W-16 | Low | Both | 3.3k-line hotspots (`engine.rs`, `server.rs`); `windows` crate features declared ×4 | CQ-W-16 | C sizes |
| CQ-A-12 | Low | A | Signing passwords accepted on command line/retained in env; `.gitignore` misses `*.p12`/`*.pfx` | CQ-A-12 | C |
| CQ-A-14 | Low | A | Minor JNI/threading notes (per-call attach, volatile check-then-act, inner-class bridge) | CQ-A-14 | C; likely benign |

---

## Adjudication log

### Disagreements resolved (who was right, from code)

| # | Dispute | Verdict | Evidence read by lead |
|---|---|---|---|
| D1 | REL-W-01 pinning vs REL-A self-exclusion | **Both right, per platform.** Windows process sits inside its TUN → pins needed, and they exist only for the initial blocked connect. Android excludes itself → normal path safe; REL-A-05's shape returns only if exclusion throws. PLT-A-05's widened enumeration (probes, DNS lookups also unprotected; edge socket protect-or-fail) is correct. | `engine.rs:1313-1319` pin condition; `TodnetVpnService.java:148-155` catch-logs-and-establishes; `latency.rs:173` bare connect |
| D2 | PLT-A-01 superseding REL-A-03/04 premises | **PLT-A right.** The callback cannot register on the shipped build, so REL-A-03/04 defects are real but dormant until the permission lands. Fix order: permission → `onLost` guard → VALIDATED (budget-hold, not hard gate, per PLT-A-12). | `AndroidManifest.xml:9-12` (no `ACCESS_NETWORK_STATE`); `TodnetVpnService.java:355` register + `:357-359` swallow; `:344-353` unconditional `nativeNetworkLost()`; `:323-332` caps ignored |
| D3 | SPD-A challenging SPD-W-10 (UDP fast-fail) | **SPD-A right on Android completeness; SPD-W right on intent.** First refusal is fast on both; Android lacks Windows' 200 ms/flow throttle and its emitter blocks. Merged as SPD-A-08 (Medium). | Reports 03/04/06 readings of `tun/mod.rs:1649-1671` vs `tun/android.rs:627-641,226-257` |
| D4 | REL-A vs REL-W on REL-W-14 | **Both right per platform.** Android installs `::/0` atomically (no window); Windows installs sequentially after the IPv4 route with a once-computed flag. | `TodnetVpnService.java:140-144`; `tun/mod.rs:1405-1415,1366-1372` |
| D5 | REL-W-16/18/19/20 Android applicability | **REL-A ("N-A/different") right on all four.** Quit-timeout and corrupt-restore-file are Windows-only; elevation race's Android analog is consent continuation (REL-A-12); headless wake has no Android analog — and note D2 makes Android wake detection *weaker* than REL-A assumed (dead callback ⇒ 30 s ping only). | Report 02 table; lead grep: no `set_network_available` caller under `apps/windows` |
| D6 | CQ-A vs CQ-W (06 tests, 03 severity, 01, 10) | **Both right on 06** (Windows: non-hermetic tests exist; Android: none exist — opposite problems, kept separate). **CQ-A right on 03/10 severity for Android** (abort kills process+fd), CQ-W right that release abort makes poisoning moot there — merged canonical CQ-A-01 (High). CQ-A-02's Android amplifiers on CQ-W-01 verified. | `server.rs:1004,2565` discarded vs `:1150` checked; `secrets.rs:168-183` plaintext fallback; `Cargo.toml:64 panic="abort"` |
| D7 | UX-A zoom status vs UX-W-18 | **UX-A right: decisive on Android, still Hypothesis on Windows.** Merged canonical UX-A-04 (High, Android) with the Windows half explicitly marked Hypothesis. | `MainActivity.java:134-135 setSupportZoom(false)` (grep-verified); `AndroidManifest.xml:28` omits `fontScale` |
| D8 | REL-A-08 "UI still offers bypass" vs PLT-A-06/SEC-A | **PLT-A/SEC-A right; REL-A-08's UI claim is outdated/refuted.** Both bypass blocks are hidden on Android now. REL-A-08's mechanism (per-flow bypass inert) stands, and PLT-A-06 is right that the correct Android mechanism is Builder-level lists, not per-flow attribution. | `app.js:1553-1554 bypassDomainsBlock.hidden = isAndroid` (lead-read) |
| D9 | SPD-W-02 warm loop vs SPD-A-04 challenge | **SPD-A right:** warm loop is `#[cfg(windows)]`; Android pays consent + 6 s fd-acquire + per-attempt re-resolve instead. | `engine.rs:1287-1288` (lead-read) |
| D10 | SPD-W-04 "client not bottleneck" vs SPD-A-03 | **SPD-A right for Android** (1 MiB stream window binds at mobile RTTs — code-constant arithmetic, reports 03/04); Windows client windows are generous; peer limit unknown on both. | `masque.rs:295-310` (via reports 03/04) |
| D11 | RES-W-05 traywatch vs RES-A-02 Android analog | **RES-A right that the analog is materially heavier** (unconditional `promoteForeground` rebuild per 5 s poll). RES-W-05 stands as its own Low. | `TodnetVpnService.java:269-276` (lead-read) |
| D12 | RES-A-04 vs SPD-W/RES-W "PING negligible" | **Both right in different units:** negligible bytes (desktop), non-trivial radio wakeups (cellular idle). Keep RES-A-04 Medium, measure before changing cadence. | `masque.rs:687` 30 s PING (via reports) |
| D13 | SEC-W-01 severity transfer to Android | **SEC-A right: mitigated on Android.** Boot gate + JNI-only token + no token file close all three Windows paths; residuals are Low (SEC-A-06). Windows Critical stands. | `server.rs:2393-2410` gate-then-inject; `server.rs:2650-2653` desktop-only token file (lead-read) |

### Critical/High verification (lead, against code — no C/H refuted)

No Critical or High was refuted or downgraded outright. Three status
qualifiers were applied: REL-A-03/04 are dormant behind PLT-A-01 (cluster
keeps High via PLT-A-01); REL-W-03's trigger occurrence is unmeasured
(0 `IP stack stopped` hits in dev log, report 01) though the missing
notification is code-confirmed; SPD-W-03 and RES-W-01 magnitudes are
code-derived arithmetic pending device measurement. One-line evidence each:

| Finding | Verdict | Lead evidence (read) |
|---|---|---|
| SEC-W-01 (Critical) | **Confirmed** | `server.rs:2386-2388` unknown-path→index fallback; `:2393` boot gate Android-only; `:2410` token injection; `:2652-2677` plaintext token file |
| UX-W-01 (Critical) | **Confirmed** | `app.js:1016-1022` degraded = `exitError` only; `:1041` error text only in `error` state; dive: tray `tray.rs:131-136` log-only |
| REL-W-01 | **Confirmed** | `engine.rs:1313-1319` pins only when blocked at initial connect; pin grep shows no rebuild/renewal call site |
| REL-W-02 | **Confirmed** | `engine.rs:2048-2054` pause loop; grep: `set_network_available` callers Android-only, none in `apps/windows` |
| REL-W-03 (in UX-W-01) | **Confirmed code; occurrence C/D** | `tun/mod.rs:1374-1380` stack-error `break` with no engine notification |
| REL-W-04 / SEC-W-02 | **Confirmed** | `main.rs:71-73` headless returns before mutex `:78-101`; `:257-264` recovery unconditional |
| REL-W-05 / SEC-W-03 / SEC-A-02 | **Confirmed** | `engine.rs:1679-1686` kill-switch apply failure sets only `status.error`, stays Connected; `sysproxy.rs:104-111` non-Windows no-op |
| REL-W-12 / UX-W-03 | **Confirmed** | Reports' `server.rs:1328-1354` snapshot + live-push-only-process-bypass; `app.js` save toasts without reconnect caveat (report 11) |
| REL-A-01 / SEC-A-01 / PLT-A-02 | **Confirmed code; OEM C/D** | `TodnetVpnService.java:395` sticky only if `tunnelActive`; `:372-384` system start boots undisambiguated, discards `nativeEnsureStarted` result, never promotes |
| REL-A-02 / UX-A-03 | **Confirmed** | `TodnetTileService.java:51-65` only `nativeEnsureStarted`+toggle, no `startService`; `:38-39` state mapping (connecting→UNAVAILABLE) |
| PLT-A-01 (+REL-A-03/04 dormant) | **Confirmed** | Manifest `:9-12`; `TodnetVpnService.java:355,357-359`; `:352` unconditional lost; `:323-332` caps ignored |
| PLT-A-03 | **Likely** | Grep: 0 hits `isLockdownEnabled`/`isAlwaysOn` in `apps/android`; unprotected paths per `latency.rs:173`, `tod-auth` client (reports) |
| PLT-W-01 | **Confirmed absence; consequence L** | `Todnet.iss` full read: no uninstall code section (only `UninstallDisplayIcon`) |
| PLT-W-02 | **Confirmed path; outcome C/D** | `win32.rs:317-342` `runas` passes no profile/env identity; appdir/HKCU resolve under elevated token (reports) |
| SPD-W-01 (+474 class.) | **Confirmed** | `latency.rs:127-130` clock before DNS, one 3 s cap; `:166-180` sequential `ipv4_first`, bare connects; `engine.rs:1719-1732` Android TUN exit-probe skip |
| SPD-W-02 | **Confirmed** | `engine.rs:1278` unguarded DNS await; `:1287-1288` `#[cfg(windows)]` warm every connect; `:1324-1327` pass fetch after |
| SPD-W-03 | **Confirmed ceiling; cap C/D** | `tun/mod.rs:631-634` "saturates at 64KB (u16, no scaling in ipstack)" |
| RES-W-01 / RES-A-01 | **Confirmed mechanism; CPU C/D** | `flagbg.js:16 FRAME_MS=33`; `app.css:218,1076` blur(22px); reports' dot arithmetic |
| RES-A-02 | **Confirmed code; mAh C/D** | `TodnetVpnService.java:245,249,269-276` per-iteration JNI + unconditional promote on connected |
| SEC-W-04 | **Confirmed** | `win32.rs:333-342` `ShellExecuteW("runas", current_exe)` — no path/signer check |
| UX-W-02 / CQ-W-05 | **Confirmed** | `app.js:570,580,1114,1150` `toast(e.message)` sites (grep); stringly boundary per reports |
| UX-W-04 | **Confirmed** | `app.js:1036,1065-1069` badge/hint/Cancel only — no phase/elapsed rendering |
| UX-A-04 | **Confirmed (A)** | `MainActivity.java:134-135` zoom disabled (grep); manifest `:28` configChanges omits fontScale |
| UX-A-05 | **Confirmed (CSS)** | `app.css:314` `.tab height:26px` base; `:1160` ≤600px override only (grep) |
| PLT-A-07 / UX-A-02 | **Confirmed** | `MainActivity.java:72-88` notification request falls through to consent launch |
| CQ-W-01 / CQ-A-02 | **Confirmed** | `server.rs:1004 .ok()`, `:2565 let _ =` discarded vs `:1150` checked (grep); `secrets.rs:182` plaintext return |
| CQ-W-02 / CQ-A-09 | **Confirmed inventory** | Report 13's 91-test run; `ci.yml:91-96` javac lists 2 of 3 Java files (lead-read); 0 `#[cfg(test)]` in `apps/android/src/lib.rs` (grep) |
| CQ-A-01 | **Confirmed code; trigger rare** | `lib.rs:488` unwrap before `:506` panic hook; `log.rs:328` lock unwrap in `push`; `Cargo.toml:64` abort |
| CQ-A-03 | **Confirmed logic; shape C/D** | `server.rs:1526-1533` `Once` init; `lib.rs:490-492` GlobalRef assignment replaces predecessor |

---

## Phased roadmap

Assumption (stated once): each canonical finding is assigned to its
*primary* phase; sub-actions that are cheaper may be pulled forward (noted).
Phase 0 = S effort, low risk. Phase 1 = reliability & consistency
(+ the Critical security exception, started immediately). Phase 2 = speed
& performance. Phase 3 = larger changes / backlog.

### Phase 0 — quick wins (S, low risk)

- **Headless guard:** REL-W-04 (zero-wait mutex before recovery).
- **Token-save propagation:** CQ-W-01 (surface save errors at login/refresh;
  off-lock save follows in Phase 1, CQ-W-04).
- **Disconnecting state:** REL-W-07. **Clear stale exit fields:** REL-W-17.
  **Quit-timeout recovery:** REL-W-16 (synchronous recover on timeout).
- **Connect de-serialise (cheap part):** SPD-W-02 — only warm control-plane
  cache when blocked, or run it concurrently with the pass fetch.
- **Flag/poll trims:** RES-W-01 (12 fps cap, integer shade keys, DPR
  single-source), RES-W-02 (omit unchanged `locations` by revision).
  *Sub-action of PLT-A-01:* add `ACCESS_NETWORK_STATE` (one manifest line;
  full cluster fix in Phase 1).
- **Android one-liners:** SEC-A-07 (`VISIBILITY_PRIVATE`), CQ-A-03
  (single-assignment context), CQ-A-11 (throw on non-numeric version parts;
  warn on readelf/zipalign fallback).
- **Platform smalls:** PLT-W-10 (schedule tray-notice expiry), UX-W-15
  (explain signed-out tab reroutes), CQ-A-12 (env-only passwords,
  `*.p12/*.pfx` gitignore).

Phase 0 canonicals (14): REL-W-04, REL-W-07, REL-W-16, REL-W-17, SPD-W-02,
RES-W-01, RES-W-02, SEC-A-07, UX-W-15, PLT-W-10, CQ-W-01, CQ-A-03, CQ-A-11, CQ-A-12.

### Phase 1 — reliability & consistency (+ Critical security exception)

- **SEC-W-01 (Critical, exception — start now despite L effort):** boot
  header/native token injection on Windows, token-less shell, remove
  token/port files, separate privileged IPC. Android existence proof +
  separate short-lived boot secret (SEC-A-06 hardening rides along in P3).
- **Truth-telling:** UX-W-01 engine half (Windows forwarder-death hook;
  Android shade/tile state tuples + Disconnect action = PLT-A-08/REL-A-14
  aliases), UX-W-02/CQ-W-05/CQ-A-06 stable error codes (typed
  `ConnectError` at the Rust→API→JNI boundaries first), UX-W-04 phase/
  elapsed while connecting, UX-W-08 booting/offline states.
- **Fail-closed kill switch:** REL-W-05 (proxy apply failure ⇒ blocked;
  Android kill requires TUN + persistent unprotected label), SEC-W-05
  (surface when direct-fallback fires), SEC-W-07 (strip `TODNET_*_URL` on
  elevation).
- **Android persistence:** REL-A-01 (intended-connected marker, prompt FGS,
  dedup revoke via REL-A-06/PLT-A-04 handle checks), PLT-A-09 (promote on
  connect initiation), REL-A-02 (tile starts service + consent),
  PLT-A-07 (sequence/prime permission+consent; persist pending intent —
  with REL-A-12), REL-A-06 (Rust→Java disconnect callback clears
  `tunnelActive`).
- **Network-available:** PLT-A-01 remainder (`onLost` guard, VALIDATED
  budget-hold, surface registration failure), REL-W-02 (derive flag from
  physical gateway in `on_network_changed`; retain intended config for
  auto-reconnect on return).
- **Rebuild correctness:** REL-W-01 (hold control-plane pins across
  rebuild/renewal on Windows; `pin` before `ensure_valid_auth` when blocked;
  Android: fatal self-exclusion failure), REL-W-06 (Prohibited counting +
  one rotation + status surfacing), REL-W-09 (overall connect budget, ~5 s
  edge-DNS cap, race `start_tun`, generation-scoped teardown), REL-W-10
  (honour `Retry-After`, session-error field, fail-fast on quota/auth),
  REL-W-11 (stamp rotation cooldown only on actual rotation; session-scoped
  counter), REL-W-12 (live-apply safe subset + `requireReconnect` surfacing).
- **Secrets at rest:** SEC-A-03 (fail-closed `protect()`, register crypto
  before `AccountStore::load`, re-encrypt legacy plaintext), SEC-A-04
  (establish-before-close handover), CQ-W-04 (clone-then-save off-lock),
  CQ-A-01 cheap parts (panic hook first, JNI unwrap → logged `-1`; full
  wrapper decision in P3), CQ-A-04 (log/surface swallowed catches),
  CQ-A-05 (encode JNI outcomes), CQ-A-07 (boot off main thread, join
  poller), CQ-A-08 (clear pending JNI exceptions everywhere).
- **Platform consistency:** PLT-W-03 (autostart source-of-truth reconcile),
  PLT-W-04 (never silently downgrade TUN→proxy; tray notice), PLT-W-06
  (warn on competing default route; pass `if_index` not name), PLT-W-07
  (tray failure → visible tooltip/window), PLT-W-09 (WTS notifications,
  `TaskbarCreated`, bounded ENDSESSION work).

Phase 1 canonicals (36): SEC-W-01, UX-W-01, REL-W-01, REL-W-02, REL-W-05,
REL-W-06, REL-W-09, REL-W-10, REL-W-11, REL-W-12, REL-A-01, REL-A-02,
REL-A-06, REL-A-08, REL-A-12, PLT-A-01, PLT-A-07, PLT-A-09, PLT-W-03,
PLT-W-04, PLT-W-06, PLT-W-07, PLT-W-09, SEC-W-05, SEC-W-07, SEC-A-03,
SEC-A-04, UX-W-02, UX-W-04, UX-W-08, CQ-W-04, CQ-A-01, CQ-A-04, CQ-A-05,
CQ-A-07, CQ-A-08.

### Phase 2 — speed & performance

- **SPD-W-01** latency fidelity (probe race/filter/min-of-2/DNS split,
  TTL-aware pick, Android probes during TUN with protected sockets).
- **SPD-W-06** cold-DoH: gate `Connected` on warm-up (short cap inside the
  connect budget), warm on network change.
- **SPD-W-04** read peer `MAX_CONCURRENT_STREAMS`, clamp semaphore, fail
  fast; borrowed-buffer `send_data` to drop the per-write copy
  (with RES-W-04 alias). Re-derive Android windows from rate×RTT budget.
- **SPD-W-05** parallel bypass-DNS + native route pins; **SPD-W-07**
  plain-HTTP tunnel reuse only if measured worthwhile; **SPD-W-08** label
  exit probe + log its ms.
- **SPD-A-08** port the 200 ms UDP-refusal throttle to Android; make the
  emitter non-blocking (drop-on-WouldBlock / bounded queue).
- **RES-W-03** lazy debug macros, metadata every N records, buffered INFO.
- **RES-A-02** promote-on-change only, cache token, drop per-iteration
  `nativeEnsureStarted` (composes with REL-A-06), longer connected poll.
- **RES-A-04** measure radio cost first (§ device list), then adaptive ping
  + align TCP keepalive above the H2 period.
- **RES-A-06** explicit `max_blocking_threads`, cap flow tasks.
  **RES-W-05/07/08** cheap tails (watcher interval, bypass cache TTL,
  recovery concurrency gated by a `Notify`). **RES-A-08** document STORED
  rationale in release notes.

Phase 2 canonicals (15): SPD-W-01, SPD-W-04, SPD-W-05, SPD-W-06, SPD-W-07,
SPD-W-08, SPD-A-08, RES-W-03, RES-W-05, RES-W-07, RES-W-08, RES-A-02,
RES-A-04, RES-A-06, RES-A-08.

### Phase 3 — larger changes & backlog

- **SPD-W-03** window-scaling TCP stack (or packet-level splice) — own
  reliability pass; first measure single-flow TUN vs proxy on user's machine.
- **Installer/elevation architecture:** PLT-W-01 uninstall cleanup
  (`--quit` + recovery + `[UninstallDelete]` decisions), PLT-W-02
  different-admin profile detection/refusal, SEC-W-04 path/signer check
  before `runas`, PLT-W-05 PAC-preserving merge + drift-aware restore,
  PLT-W-16 upgrade wait/downgrade warning.
- **PLT-A-03** lockdown: protected control-plane connector (L) +
  detection/surfacing; **REL-A-08 cluster** — Builder-level
  split tunnelling (package lists at establish) if ever implemented.
- **Test seams (CQ-W-02):** `PassFetcher`/`TunBackend` traits, fake-edge
  connect→death→rebuild integration test, CI javac-tile + APK/emulator
  smoke, JS DOM harness. **CQ-W-06** hermetic gating. **CQ-W-07** signed
  update check (L; S docs/link first). **CQ-A-01** unwind+wrapper decision.
- **Security backlog:** SEC-W-06 authenticated loopback proxies, SEC-W-08
  verbose-gate destination logging, SEC-W-09 pin time-boxing, SEC-W-10
  owner-only DACLs + sign-out-and-erase, SEC-W-12 body limit/login backoff,
  SEC-W-13 (none required), SEC-A-06 separate boot secret + token rotation,
  SEC-A-08 `FLAG_SECURE`, SEC-A-10 bridge attach-on-trusted-origin.
- **UX backlog:** UX-W-05 loading/stale states, UX-W-07 remedy actions,
  UX-W-09 contrast tokens, UX-W-10/UX-A-13 SR announcements, UX-W-11 quota
  reset display, UX-W-17 theme injection, UX-W-19 min-window topbar,
  UX-A-04 zoom + `configChanges`, UX-A-05 ≥44 dp targets everywhere,
  UX-A-06 single history model, UX-A-08 locale single-source, UX-A-10
  OTP/IME fixes, UX-A-11 captcha enlarge, UX-A-14 overscroll, UX-A-15
  splash mark.
- **Platform backlog:** PLT-W-08 third tray icon, PLT-W-12 maximized
  geometry, PLT-W-13 Snap/close-quits setting, PLT-W-14 DPI icons,
  PLT-W-15 WebView2 bootstrap/check alignment, PLT-A-11 WebView state
  save, PLT-A-13 Private-DNS documentation if reproduced.
- **Reliability backlog:** REL-W-14 sinkhole-before-route + read-back +
  flag recompute, REL-W-15 budget-capped dials + jitter, REL-W-18/PLT-W-11
  unified restore-repair policy, REL-W-19 port-file-owned elevation handover.
- **Maintainability backlog:** CQ-W-09 overflow audit/`overflow-checks`
  decision, CQ-W-11 abort-before-spawn + stored watcher handles,
  CQ-W-12 reject `h3` at validation, CQ-W-15 DPAPI zero-len guards,
  CQ-W-16 submodule extraction as fixes land, CQ-A-10 `SHA256SUMS` job fix,
  CQ-A-13 constant single-sourcing + dead-code removal, CQ-A-14 minor JNI
  notes, RES-W-06 profile cleanup, RES-W-10 ship current installer for audit.

Phase 3 canonicals (55): REL-W-14, REL-W-15, REL-W-18, REL-W-19, PLT-W-01,
PLT-W-02, PLT-W-05, PLT-W-08, PLT-W-12, PLT-W-13, PLT-W-14, PLT-W-15,
PLT-W-16, PLT-A-03, PLT-A-11, PLT-A-13, SPD-W-03, SEC-W-04, SEC-W-06,
SEC-W-08, SEC-W-09, SEC-W-10, SEC-W-12, SEC-W-13, SEC-A-06, SEC-A-08,
SEC-A-10, UX-W-05, UX-W-07, UX-W-09, UX-W-10, UX-W-11, UX-W-17, UX-W-19,
UX-A-04, UX-A-05, UX-A-06, UX-A-08, UX-A-10, UX-A-11, UX-A-14, UX-A-15,
CQ-W-02, CQ-W-06, CQ-W-07, CQ-W-09, CQ-W-11, CQ-W-12, CQ-W-15, CQ-W-16,
CQ-A-10, CQ-A-13, CQ-A-14, RES-W-06, RES-W-10.

Partition check: 14 + 36 + 15 + 55 = **120** canonicals, each exactly once.

---

## Needs your device/network to verify (numbered test list)

Consolidated from all experts' open questions (deduplicated). Nothing below
was measurable in this review; approve/edit freely — each item notes what it
settles.

### Windows

1. **Latency classification:** same-moment capture of `latencyMs` (location
   row) and `exitLatencyMs` (connected pill) + mode (TUN/proxy) + verbose
   probe `elapsed_ms`; settles 1485 ms (Lead a) and SPD-W-01 fix priority.
2. **502/5228 edge-vs-destination test:** in TUN, note failing destination,
   switch location manually, retry identically (addresses redacted);
   settles rotation vs uniform policy (REL-W-06).
3. **IPv6 dual-stack:** `route print -6` before/during TUN, IPv6-test page +
   physical-NIC capture for v6 SYNs/DNS, network-change + late DHCPv6,
   kill-switch sinkhole-failure injection (REL-W-14, SEC-W-11).
4. **SEC-W-01 regression recipe:** from a second Windows user, scan loopback,
   `GET /` with correct Host — record whether a token meta appears (code
   says yes; recipe is for the fix's test).
5. **Headless strip test:** GUI TUN+kill-switch (blocked), launch
   `--headless` — expect (today) stripped NRPT/sinkhole/routes; after fix,
   refusal (REL-W-04).
6. **Offline/roaming:** disable Wi-Fi 70 s mid-session, re-enable; captive
   portal auth at >60 s — does anything auto-recover? (REL-W-02)
7. **Uninstall/reinstall cleanliness:** install → connect proxy, then TUN +
   kill-switch blocked → uninstall; check `ProxyEnable`, NRPT rule, default
   route, Run value, leftover dirs (PLT-W-01, PLT-W-16).
8. **Different-admin elevation:** standard user + separate admin → Elevate
   for TUN; record profile used, signed-in state, where Run/Internet
   Settings land (PLT-W-02, SEC-W Q6). Also env-inheritance capture
   (SEC-W-07) in the same VM.
9. **Autostart matrix:** installer task on/off × setting on/off, logon
   unelevated with `tunMode+auto_connect` — which mode results, does the
   toggle match reality? (PLT-W-03/04)
10. **Coexistence:** corporate PAC + per-protocol `ProxyServer` + mid-session
    drift (PLT-W-05); second VPN's default route (PLT-W-06); WSL2/Docker
    `172.16.0.0/12` pin reachability.
11. **Sleep/session events:** S3/S4 resume onto a new network (time to
    Connected, routes/NRPT sanity); lock/unlock; Explorer restart → tray
    icon returns? (PLT-W-09, REL-W-20); headless resume comparison.
12. **Flag/poll/startup measurements:** connected+visible idle 60 s CPU/GPU
    (flag on vs reduced-motion); hidden-to-tray `document.hidden` probe;
    cold-start ×5 per-phase log deltas incl. slow `route.exe` shim
    (RES-W-01, RES-W-02, RES-W-08, UX-W-08).
13. **TUN throughput + first DNS:** same-edge timed download TUN vs proxy,
    single vs parallel flows (SPD-W-03 ceiling); edge `MAX_CONCURRENT_STREAMS`
    from verbose settings; cold first-lookup `duration_ms` (SPD-W-04/06).
14. **UX passes:** screenshot matrix (DE/JP/US × light/dark at minimum size),
    zoom/text-scale behaviour, NVDA pass, FA tray, theme-flash repro
    (UX-W-09/10/17/18/19, UX-W-12).

### Android

15. **Callback-death confirmation:** fresh install logcat — expect "could not
    register network callback"; after permission fix, airplane on/off shows
    pause/resume + forced probe (PLT-A-01). This gates tests 16–17.
16. **Handover latch:** repeated Wi-Fi↔LTE handovers mid-session — does
    `Connecting` ever stick indefinitely? (REL-A-03, PLT-A-12, SPD-A-09)
17. **Captive portal:** portal AP, authenticate after >60 s — unaided
    recovery? (REL-A-04; VALIDATED must not hard-gate)
18. **Tile cold start:** force-stop → QS tap with auto-connect ON and OFF;
    locked-device tap; tile state sequence (REL-A-02, PLT-A-10, UX-A-03).
19. **Always-on + lockdown:** Settings Always-on (in-app auto-connect OFF),
    reboot → tunnel within promotion window? Then enable "Block connections
    without VPN", reboot → can Todnet connect at all? (PLT-A-02/03,
    REL-A-01)
20. **Kill-switch reality:** kill switch on, force-stop mid-session (with
    Always-on on/off) — physical-only window length via `dumpsys
    connectivity`; revoke ×5 expecting final `blocked=false` (REL-A-01,
    SEC-A-01, SEC-A-04).
21. **Secret-store prevalence:** clean install → sign in **without** VPN
    consent → connect → force-stop → relaunch via launcher/tile/Always-on;
    debug-build check whether secret blob starts `KS1` or plaintext
    (SEC-A-03, CQ-A-02).
22. **Consent recreate:** Connect on fresh install → change font scale /
    rotate during consent dialog → grant: exactly one connect? Cancel →
    inline notice? (REL-A-12, UX-A-02, PLT-A-11)
23. **Battery/radio:** `dumpsys batterystats` screen-off idle-connected
    30 min (30 s PING radio time; 5 s poller wakeups; `startForeground`
    count/hour); flag animating vs reduced-motion; screen-off
    `document.hidden` probe (RES-A-01/02/04). Cold start `am start -W` ×5
    (RES-A-11/UX-A-15).
24. **IPv6 + Private DNS:** dual-stack Wi-Fi `ip -6 route`/IPv6-test page,
    second user/work profile, handover (REL-A-13); Private DNS strict
    provider on/off with DNS-leak test (PLT-A-13).
25. **Surfaces:** shade/lockscreen/tile captures in connected/connecting/
    blocked/error, notification dismiss attempt, TalkBack pass at 320 dp +
    landscape, back-press trace, IME/OTP behaviour, captcha at 360 dp
    (UX-A-01/03/04/05/06/10/11/13, PLT-A-08/10, SEC-A-07/08).
26. **Loopback/proxy reality:** proxy mode + second app exit IP (expect
    physical), unauthenticated SOCKS attempt from a test app with/without
    INTERNET permission, port-scan fingerprint (SEC-A-02/05/06, SPD-A-05).
27. **Memory/threads:** `dumpsys meminfo` idle/connected/after-1 h, thread
    count after connect cycles, WebView data-dir sizes; API 26 device
    smoke (PLT-A-11); install arm64 APK on x86_64 emulator/ChromeOS
    (ABI question, PLT-A Open Q8).

### Both

28. **474 ms classification (Android):** mode + both latency fields + network
    (Wi-Fi/LTE) + first-probe-after-idle vs second sample (SPD-A-01).
29. **Throughput ceilings:** single-flow timed download vs logged H2 `rtt_ms`
    (window/RTT check, SPD-A-02/03) — needs a real tunnel on both platforms.
30. **502 surfacing check (Android):** failing app via TUN (default), manual
    location switch — same protocol as test 2 (REL-A-09).

---

## Coverage & limitations

**Inventory check.** Every source file in the 00 map (§3) was routed to an
expert (`00 §5` contract); spot-check of routing vs reports' file lists
confirms coverage with these honest gaps:

- **Not content-reviewed (by design, all reports):** flag SVGs (33), icon/
  mipmap PNGs/ICOs, `Vazirmatn` font binary, `wintun_amd64.dll` bytes
  (hash-checked at runtime — staging reviewed, bytes not), `Cargo.lock`
  line-by-line (CQ-W inventoried load-bearing versions only), baseline
  screenshots, `dist/` contents (existence only; **signing-material
  filenames noted, contents never read**), `.opencode/`/`.playwright-cli/`
  non-product noise.
- **Partially covered:** `fastly.rs` challenge-solver internals skimmed
  (SEC-W/A) — Hawk/logging/TLS posture reviewed, solver mechanics not;
  `ipstack`/Chromium/wry internals assessed from call sites only (external
  crates) in every report; `docs/design/RUNE_MIGRATION_PLAN.md` inventoried
  (proposal, no production code); 00 §4's 17 README/DESIGN discrepancies are
  mapped but only partially re-filed as findings (CQ-W-13 version strings,
  CQ-W-07 release notes) — **no dedicated docs-staleness finding exists**;
  treat 00 §4 as an open Low backlog. `ui/app.css` deep-read by UX-W only;
  RES/PLT grepped it — visual claims needing pixels are marked Hypothesis.
- **Not run by any expert:** aarch64 Android build/tests on device, Android
  lint, `cargo audit` locally (network), clippy locally (CI-gated; CQ-W
  reused CI's gate), any GUI launch, any real tunnel connection.

**Tests run across the review (from reports, not re-run by lead):**
**91 Rust lib tests passed** on host (`tod-api` 21 + `tod-core` 22 +
`tod-net` 48, report 13's `cargo test --locked` run) and **19/19 JS tests**
(`ui/tests/regressions.test.mjs`, reports 11/12). Targeted subsets cited
elsewhere (latency 2/2, stats 2/2, renewal 4/4) are within those suites.
`#[cfg(target_os="android")]` paths were **never compiled or run** by any
host test — Android findings are code-read, marked accordingly. `tod-auth`'s
9 tests were counted by grep (13) but excluded from the measured 91-run.

**Measurements inventory (what was actually measured vs code-derived):**

| Measured (read-only) | Source |
|---|---|
| Host `app.log` (~2.28 MB): edge TCP+TLS connect_ms n=10 (median 238, max 1724); locations-load n=26 (257–5125 ms) | 03 |
| Dev-host log/profile sizes: exe 8.71 MB, zip 4.36 MB, `ui/` 0.62 MB; WebView2 profiles 41.41 MB/400 files (Local) + 65.42 MB/1,943 files (legacy Roaming); startup stamps ≈0.24–0.7 s; 0 global-IPv6 candidates; 0 `Prohibited` / 0 `IP stack stopped` log hits | 01, 05 |
| Android artifacts: `.so` 9,287,312 B STORED in 9,557,759 B APK; `ui/` 650,122 B embedded | 06 |
| Shipped APK permissions/debuggable/signer shape via `aapt`/`apksigner` | 08 |
| Test runs 91 + 19 (above); grep inventories (unwraps, unsafe blocks, catches, TODOs = 0) | 13, 14 |

Everything else — dot-evaluation rates, window/RTT ceilings, ping counts,
poll payloads, contrast ratios (computed from CSS hex values) — is
**code-derived arithmetic, labelled as such in the reports**, and reused
here without new numbers. **Nothing was measured on a real tunnel or real
device in this entire review**; every device-dependent claim is marked
C/D, Likely, or Hypothesis with a recipe in the test list above.

**Limitations of this lead pass:** the lead re-verified all Critical/High
findings at their cited regions but did not re-audit Medium/Low findings
line-by-line (they stand as reported, with duplicates merged); agreement
tables in 02/04/06/08/10/12/14 were treated as claims to adjudicate, not
evidence. Severity for merged clusters is the maximum of constituents
unless the adjudication qualifies it (PLT-A-01 latency of REL-A-03/04;
UX-A-04 Windows Hypothesis). No individual report was modified by this pass
(no Critical/High was overturned outright — see Adjudication Log), so no
per-report notes were appended.

---

## Index of reports 00–14

| # | File | Contents (one line) |
|---|---|---|
| 00 | `00-architecture-map.md` | Architecture map: flows, file inventory, 17 doc discrepancies, area routing, three leads located |
| 01 | `01-reliability-windows.md` | REL-W 01–20: pinning, offline budget, silent forwarder death, headless strip, kill-switch fail-open |
| 02 | `02-reliability-android.md` | REL-A 01–14: process-death kill switch, dead tile, `onLost` latch, captive portals; challenges REL-W |
| 03 | `03-speed-windows.md` | SPD-W 01–10: probe fidelity, serial connect, 64 KiB ipstack ceiling; host-log latency anchors |
| 04 | `04-speed-android.md` | SPD-A 01–09: 474 ms = `latencyMs` proof, mobile ceilings, challenges SPD-W-02/05/10 |
| 05 | `05-resource-windows.md` | RES-W 01–10: flag canvas cost, 1 s poll payload, log flush, profile bloat; timer inventory |
| 06 | `06-resource-android.md` | RES-A 01–11: flag in WebView, 5 s foreground poller, 30 s PING radio, APK STORED size |
| 07 | `07-security-windows.md` | SEC-W 01[C]–13: token via `GET /`, proxy-mode fail-open, elevation, bypass pins, log disclosure |
| 08 | `08-security-android.md` | SEC-A 01–10: boot-gate mitigation proof, plaintext Keystore fallback, handover window, lockscreen leaks |
| 09 | `09-platform-windows.md` | PLT-W 01–16: uninstall stranding, different-admin elevation, autostart, PAC clobber, session events |
| 10 | `10-platform-android.md` | PLT-A 01–13: dead network callback, Always-on start contract, lockdown, split-tunnel impossibility |
| 11 | `11-ux-windows.md` | UX-W 01[C]–21: invisible `st.error`, raw-error catalogue, phase-less connecting, contrast/a11y |
| 12 | `12-ux-android.md` | UX-A 01–15: shade/tile falsehoods, stacked consent dialogs, zoom-off, landscape targets, back desync |
| 13 | `13-codequality-windows.md` | CQ-W 01–16: discarded token saves, lifecycle test gap, log-lock poison, panic surface, release gates (91 tests) |
| 14 | `14-codequality-android.md` | CQ-A 01–14: JNI panic/context defects, swallowed catches, zero Android tests, CI/release fragilities |

*End of final report. Review only — no source changed. Decisions needed
from the user: approve/edit the numbered device-test list (§ Needs your
device/network) and the Phase 0/1 sequencing above.*
