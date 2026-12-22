# Todnet — Security & Privacy Review 07 (Windows lens)

**Scope:** shared Rust core judged from the Windows threat model — local
attacker = other user processes and other users on the same machine;
network attacker on the LAN/Wi-Fi; malicious website in a browser vs the
loopback API. Security/privacy only; reliability mechanics are 01/02's,
speed 03/04's, resources 05/06's — interactions noted in one line each.
Builds on `00-architecture-map.md` … `06-resource-android.md`; every line
reference below was verified against the working tree this review, not
inherited. Review-only: the only write is this report. No app was launched
against a network, no system settings touched, no exploitation attempted.

**Threat-model assumptions (stated once):** (1) a process running as the
victim user can read that user's `%APPDATA%` profile and call DPAPI
`CryptUnprotectData` for that user — same-user malware is therefore partly
out of scope, but *privilege escalation from same-user to admin* and
*cross-user* local access are in scope; (2) a web page in a foreign browser
origin is fully attacker-controlled; (3) Mozilla/Fastly/Google/Cloudflare
endpoints are trusted only as far as TLS + the checks cited below.

**Lead verdicts (details in findings / Checked-OK):**
- (a) **502 Destination IP/Port Prohibited:** sanitised, capped, and
  fail-closed — no credential leak and no spoofing path found (Checked-OK;
  REL-W-06 covers rotation/surfacing).
- (b) **IPv6:** with the sinkhole installed, code proves v6 is *captured
  into the adapter and refused locally*; it does **not** prove the sinkhole
  route wins on an arbitrary dual-stack host, and `ipv6Unprotected=false`
  proves even less. Proxy mode has no v6 protection at all. See SEC-W-03/11
  and the exact device recipe in Open questions.
- (c) **Latency/state exposure:** `latencyMs`/`exitLatencyMs` alone leak
  only edge distance; the sensitive payload is everything else `/api/state`
  bundles (emails, quota, exit IP, route events, bypass lists) — reachable
  by anyone who obtains the token in SEC-W-01. No unauthenticated or
  cross-origin read of `/api/*` was found.

**Files reviewed (full or targeted reads as noted):**
`crates/tod-api/src/server.rs` (token gate, router, connect/open-url/
settings/logs/diagnostics/metrics, `serve_static`, `serve`, static token
injection), `static_files.rs` (full); `crates/tod-core/src/secrets.rs`,
`accounts.rs`, `settings.rs`, `appdir.rs`, `atomic.rs`, `log.rs`, `types.rs`
(full); `crates/tod-auth/src/{lib,tls,endpoints,guardian,serverlist}.rs`
(full), `fxa.rs` (Hawk/PBKDF2 sections), `fastly.rs` skimmed for logging
only; `crates/tod-net/src/engine.rs` (Dialer/direct paths, connect/
rebuild/renewal/disconnect, exit probe), `masque.rs` (TLS dial, CONNECT
open/rejection), `bypass.rs`, `process_bypass.rs`, `socks5.rs`,
`httpproxy.rs` (bind/auth/framing), `sysproxy.rs` (full), `tun/mod.rs`
(Wintun staging, `configure_network`, DestPins, forward/handle paths),
`tun/netcfg.rs` (sinkhole/NRPT/pins/recovery/gateway), `tun/dns.rs`
(upstreams, AAAA, TLS, log redaction); `apps/windows/src/main.rs` (full),
`win32.rs` (single-instance, `focus_existing_instance`, `relaunch_elevated`,
WebView2 build, autostart); `installer/Todnet.iss`, `tools/build-release.ps1`,
`.github/workflows/ci.yml` (signing sections), repo+crate `.gitignore`s;
`ui/index.html`, `ui/js/{api,app}.js` (token/meta, localStorage, innerHTML
greps).

**Skipped + reason:** `fastly.rs` challenge-solver internals (anti-bot
mechanics — skimmed; its cookie/Hawk interaction in `fxa.rs` reviewed);
`ipstack`/`tun`/`wry` crate internals (external — assessed from call sites,
as in 03–06); Android hosts except where shared code contrasts (08 owns
them); binaries/flags/fonts/`Cargo.lock`; `dist/` contents (existence only
per 00); live dual-stack network tests (none available — marked
Hypothesis/Likely with recipes).

**Measured (read-only, this review):** `cargo test -p tod-api --lib`:
**21 passed** (token gate, Host/Origin rejection, static-Host refusal,
token injection escaping, edge-host pin, metrics rate-limit);
`-p tod-core`: **22 passed** (DPAPI round-trip, legacy migration erasure,
atomic-write failure cases); `-p tod-net`: **48 passed** (bypass/private-IP
tables, tunnel-token renewal, CONNECT-rejection display). Greps: 0 hits for
accept-invalid/dangerous TLS flags, telemetry/analytics/auto-update code,
WebSocket/SSE routes, and WFP firewall APIs in the crates.

---

## Findings (by severity)

ID: SEC-W-01 | Platform: Windows (Android mitigated) | Severity: Critical
Evidence: `/api/*` gate is sound (`server.rs:500-532`, constant-time compare
`:534-543`, 244-bit token `:349-355`), but on Windows the token-bearing HTML
is served to **any** loopback client: `serve_static` checks only `Host`
(`:2372-2381`); the one-time boot header exists only on Android
(`:2393-2405`); **any** unknown path falls back to `index.html` with token
injected (`:2386-2388`, `:2409-2410`) — including `/api` itself, which
misses the `/api/` middleware prefix (`:501`). The same token is also
written plaintext to `%APPDATA%\Todnet\api-token` (`:2666-2677`, desktop
only) for the single-instance flow (`win32.rs:257-270`, `main.rs:319-351`).
Status: Confirmed.
User impact: Any local process — **including another user's process**, which
needs only to scan loopback ports and send a matching `Host` header — and
any same-user process reading the token file obtains full control-plane
authority: disconnect, rewrite settings/kill-switch/bypass/DoH endpoint,
sign-in attempts, and `/api/open-url` (below). When the victim instance is
**elevated** (the normal TUN configuration), those calls execute with admin
privileges, including `ShellExecuteW("open", url)` from the elevated
process (`server.rs:1483-1504`) — browser-dependent inheritance, worst case
an elevated browser. A foreign web origin cannot use this (Host/Origin +
token gate hold), but the local boundary collapses entirely.
Suggested fix: Never serve the token over HTTP: require a boot header the
native WebView sends (`with_headers`, mirroring Android's `X-Todnet-Boot`),
or inject via native `evaluate_javascript` after load; serve `index.html`
unauthenticated as a token-less shell. Stop publishing `api-token` to disk
(use a named pipe with client PID/integrity checks for second-instance
focus), and never let one token authorise both unelevated UI and elevated
admin actions — split the privileged helper's IPC from the HTTP API.
Effort: L | Risk: touches startup/WebView plumbing on both shells; Android
already proves the boot-header pattern. | Verify: as another Windows user
and as a same-user script, `GET /` (and `/api`, `/anything`) with correct
Host must return no token; port/token files absent or non-authorising;
elevated instance rejects calls bearing an unelevated token.

ID: SEC-W-02 | Platform: Windows | Severity: High
Evidence: `--headless` returns before the single-instance mutex
(`apps/windows/src/main.rs:71-73` vs `:78-101`), then unconditionally runs
recovery (`:257-264`): `recover_block_rules()` removes NRPT + IPv6 sinkhole
and restores suppressed physical routes (`tun/netcfg.rs:1366-1392`), and
`SystemProxy::recover()` restores the proxy snapshot.
Status: Confirmed (cross-ref REL-W-04, security angle here).
User impact: A same-user process launching `--headless` (or the shipped
smoke script, `tools/smoke-test.ps1`) while the GUI tunnel is up silently
strips its DNS/IPv6 protections and, under a kill-switch block, reopens
physical default routes — DNS and IPv6 then leave direct while the UI
still reports a protected tunnel.
Suggested fix: REL-W-04's: take the single-instance mutex (zero-wait) at
the top of `run_headless` before any recovery; refuse if held. Effort: S |
Risk: a diagnostics copy can no longer run beside the GUI — acceptable.
| Verify: GUI in TUN+kill-switch (blocked), launch `--headless`; expect
refusal and unchanged `route print -6` / NRPT (user-read).

ID: SEC-W-03 | Platform: Windows | Severity: High
Evidence: Proxy mode (the Windows default, `settings.rs:75` — `tun_mode`
defaults true only on Android) installs only a WinINET system proxy
(`engine.rs:1653-1690`, `sysproxy.rs:344-356`). There is no firewall/WFP
anywhere (grep: 0 hits). Kill-switch-on does not require the system proxy:
validation only forces `direct_fallback` off (`settings.rs:300-302`,
`server.rs:1830-1838`), and an apply failure merely sets `status.error`
while state stays `Connected` (`engine.rs:1675-1686` — REL-W-05). No IPv6
sinkhole or `ipv6Unprotected` warning exists in proxy mode
(`engine.rs:1617-1627` computes it only for TUN).
Status: Confirmed.
User impact: With "kill switch on, Connected" displayed, traffic still
escapes direct whenever: the registry write fails; `setSystemProxy` is off;
an app ignores WinINET (most non-browser/native apps, UDP/WebRTC, Go/Java
HTTP stacks without proxy config); or the app uses IPv6. Discovered only
by the user noticing their real IP elsewhere. TUN mode is the opposite
shape (fail-closed refusals, `tun/mod.rs:581-615`) — the two modes'
guarantees are not disclosed proportionally in code or defaults.
Suggested fix: Treat kill-switch + proxy-mode-apply-failure (or
kill-switch + `set_system_proxy=false`) as a failed connect (REL-W-05);
persist an explicit "proxy mode protects proxy-aware apps only" warning in
status/UI; default Windows installs toward TUN. Effort: M | Risk: hard
connect failures on registry-denied machines — intended fail-closed.
| Verify: VM, Internet Settings key read-only, proxy+kill-switch → expect
`Error`/blocked, not `Connected`; dual-stack proxy-mode capture shows
whether IPv6 egress occurs (expect yes — document it).

ID: SEC-W-04 | Platform: Windows | Severity: High
Evidence: Elevation is `ShellExecuteW("runas", current_exe, …)` with no
path/signer verification (`win32.rs:317-342`); no UAC manifest exists in
the repo (grep: 0 `requestedExecutionLevel`), so the binary runs `asInvoker`
and elevation depends entirely on this call. The installer is now
admin/machine-wide (`Todnet.iss:17-18`), but the portable zip
(`tools/build-release.ps1:94-100`) invites running from a user-writable dir.
Status: Confirmed (code); trigger needs user clicking through UAC.
User impact: A same-user implant replaces a Downloads/desktop copy of
`Todnet.exe`; the next TUN attempt prompts UAC for that replaced binary
and the user, seeing Todnet's own prompt, grants admin to attacker code.
Same-user → admin is a real boundary crossing; the installed-from-Program
Files case is mitigated by ACLs, the portable case is not.
Suggested fix: Before `runas`, require `current_exe` to be under an
admin-ACL directory (e.g. `%ProgramFiles%`) or carry a valid signature
from the release signer (`WinVerifyTrust`); refuse with a clear message
otherwise and direct the user to the installer. Effort: M | Risk: portable
users must install properly — intentional. | Verify: copy Todnet.exe to a
writable folder, trigger elevate; expect refusal without UAC prompt;
installed copy still elevates.

ID: SEC-W-05 | Platform: Both (Windows impact) | Severity: Medium
Evidence: During rebuild the listeners/TUN/system-proxy stay published
(`engine.rs:1988-1991`, listeners never restarted `:2063-2164`) while
`session` is removed (`:1883-1891`). Proxy-mode flows then take the
no-session branch: `can_fallback()` → `direct_dial` (`:417-428`), and
transport errors on a live session do the same (`:402-411`). This is gated
only by `direct_fallback && !blocked` (`:188-190`); kill-switch forces
fallback off at connect (`:1025-1031`). `direct_dial` resolves via the OS
resolver, i.e. physical-DNS, then connects to the resolved addresses
(`:507-587`).
Status: Confirmed (opt-in setting; duration ≤ rebuild budget, REL-W-01/15).
User impact: With direct-fallback enabled (kill switch off), a dead edge
turns *all* new proxy-mode flows — and their DNS lookups — physical for up
to ~60s+ while the UI shows `Connecting`; route events record it
(`direct-fallback`, `:423`) but nothing surfaces it as "you are unprotected
now". Explicit edge refusals never take this path (`should_fallback`,
`:589-595` — Checked-OK), and TUN flows never fall back (`:458-499`).
Suggested fix: Surface an `unprotected` status/banner whenever
`direct-fallback` actually fires (the route event already exists); consider
defaulting the dialer to fail-closed during `Connecting` rebuild states.
Effort: S–M | Risk: users who chose fallback for availability keep it, but
visibly. | Verify: proxy mode + fallback on, kill edge session, start a
flow during rebuild; expect physical egress **and** a visible warning.

ID: SEC-W-06 | Platform: Windows (both listeners; Android TUN skips) | Severity: Medium
Evidence: SOCKS5+HTTP bind `127.0.0.1` fixed ports (defaults 1080/8080)
with no authentication: SOCKS accepts method `0x00` no-auth
(`socks5.rs:199-215`), HTTP proxy has no credential check
(`httpproxy.rs:236-272`). On Windows they bind even in TUN mode
(`engine.rs:1378-1394` skips binds only for Android TUN); bind helpers use
loopback (`engine.rs:3038,3059`).
Status: Confirmed.
User impact: Any local process/user can route through the victim's tunnel
— quota theft, traffic attributed to the victim's exit IP, and circumvention
of per-process/destination intent (literal-private refusal,
`socks5.rs:144-154` / `httpproxy.rs:244-260`, still applies). A website
cannot reach loopback listeners with credentials it doesn't have, but
DNS-rebinding-style local reachability is a non-issue here precisely
because there is *no* credential to rebind to.
Suggested fix: Bind a per-process random token into the proxy handshake
(or bind listeners only when the user opts into manual proxy use; never in
Windows TUN mode). Effort: M | Risk: breaks third-party tools configured
for unauthenticated 1080/8080 — document migration. | Verify: from a
second user account, `curl --socks5 127.0.0.1:1080 https://…` must fail
without the credential.

ID: SEC-W-07 | Platform: Both (Windows impact) | Severity: Medium
Evidence: Endpoint env overrides accept *loopback* http/https
(`endpoints.rs:7-28`: FxA/Guardian/profile/serverlist), and the elevated
relaunch inherits the caller's environment (`win32.rs:329-342` passes no
environment block). Guardian/FxA then send `Authorization: Bearer …`
(`guardian.rs:232`, `fxa.rs:523`) to that endpoint.
Status: Confirmed (code); env inheritance across `runas` Likely (standard
process-creation semantics, not measured).
User impact: Same-user malware that sets a per-user `TODNET_GUARDIAN_URL`
(etc.) to `http://127.0.0.1:<its-port>` before the victim elevates causes
the elevated client to disclose the FxA access token in cleartext to the
local listener — full FxA/Guardian impersonation until refresh rotation.
Loopback-only acceptance correctly blocks remote-web attacks; it does not
block this local one.
Suggested fix: Strip `TODNET_*_URL` from the elevated child's environment
in `relaunch_elevated`, or ignore env overrides when elevated. Effort: S |
Risk: none for shipped builds. | Verify: set env to a local capture server,
elevate, connect; capture server must receive no Bearer token (and the
real Guardian must be used).

ID: SEC-W-08 | Platform: Both (Windows impact) | Severity: Medium
Evidence: At default log level (file logging defaults **on**,
`settings.rs:83,90-92`; 8 MiB + `.old`, `log.rs:109-111`), failed/proxied
flows persist destination authorities: SOCKS warn `socks5.rs:169`, HTTP
warn `httpproxy.rs:299`, TUN throttled-info with client+authority
`tun/mod.rs:1500-1518`, direct-fallback warns `engine.rs:405,421`; exit IP
is logged at INFO (`engine.rs:1753-1756`). DNS names are the exception —
redacted unless verbose (`tun/dns.rs:402-411`).
Status: Confirmed.
User impact: Sharing `app.log` for support (the natural debugging path)
discloses recent destinations, the tunnel exit IP, edge hosts and timing —
a browsing-history extract — even though credentials/emails are kept out
(Checked-OK). Verbose mode additionally persists full DNS names
(`tun/dns.rs:444-452`).
Suggested fix: Gate authority strings in WARN/INFO flow logs behind the
verbose flag like DNS labels (log flow-id + status only by default).
Effort: S | Risk: poorer default diagnostics; flow-ids still correlate.
| Verify: default-level run, browse to a failing destination, grep
`app.log` for the authority — must be absent; verbose re-enables it.

ID: SEC-W-09 | Platform: Windows | Severity: Medium
Evidence: Domain bypass pins resolved IPs at connect and holds them for
the session (`netcfg.rs:1399-1457`, called pre-default-route
`tun/mod.rs:760-770`); per-flow process bypass pins the destination `/32`
for the flow's life (`tun/mod.rs:1131-1137` documents the side effect;
refcounted `DestPins` `:1188-1245`). Bypass matching is suffix-based
(`bypass.rs:45-57`): a bare pattern also matches all subdomains; CDNs
share IPs across tenants.
Status: Confirmed (documented in-code).
User impact: (1) Any app's traffic to a pinned IP exits direct while the
pin lives — a bypassed app to a shared CDN IP punches a physical hole
other apps inherit. (2) Stale pins: after a CDN moves, the old IP may
belong to an unrelated tenant — still direct, now for the wrong host.
(3) Pins skip private answers at pin time (`netcfg.rs:1422-1425`) and
`direct_dial` re-refuses any-private answers (`engine.rs:536-544`), so
rebinding to RFC1918 via bypass is closed; the residual is *scope*, not
destination type.
Suggested fix: Time-box pins (re-resolve/re-pin on a timer), and warn that
process/domain bypass is IP-scoped. Effort: M | Risk: re-pinning churn.
| Verify: bypass a dual-IP test host in TUN, capture physical egress for
an unrelated app to the same IP during a bypassed flow (expect direct —
documented behaviour to confirm).

ID: SEC-W-10 | Platform: Both (Windows impact) | Severity: Low
Evidence: DPAPI uses CurrentUser scope + fixed public entropy
`Todnet/secrets/v1` (`secrets.rs:197-231`) and accepts legacy no-entropy
blobs forever (`:251-273`); no explicit ACL is set on Windows for
`secrets/`, `api-token`, `app.log` (mode `0o600` is Unix-only,
`secrets.rs:92-99`, `atomic.rs:41-45`, `log.rs:189-206`) — protection
relies on inherited `%APPDATA%` DACL (`appdir.rs:16-25`). Logout keeps all
saved accounts' secrets on disk, clearing only in-memory state + a
`signed_out` flag (`server.rs:1075-1100`, `accounts.rs:95-102`); no FxA
revoke call exists (grep for revoke: 0 hits in `fxa.rs`).
Status: Confirmed.
User impact: Another Windows user reading the blobs still cannot decrypt
(Cross-user DPAPI boundary holds — Checked-OK); a same-user process can
decrypt by design (entropy is in the binary); a profile copied to a
loosely-ACL'd location loses the file layer entirely. "Signed out" leaves
still-valid refresh tokens usable by anyone who later reads the profile
(same user) — sign-out is a UI state, not a credential erasure; removing
the account is the erasing action (`accounts.rs:262-286`).
Suggested fix: Set an owner-only DACL on the appdir/secrets at creation
(defence in depth if the profile ACL is loosened); offer "sign out and
erase" revoking at FxA. Effort: M | Risk: low. | Verify: after logout,
`secrets\*.bin` still present (by design — confirm product wants a purge
option); cross-user read + `CryptUnprotectData` fails (expected).

ID: SEC-W-11 | Platform: Windows | Severity: Low
Evidence: `ipv6_unprotected = !sinkhole && has_global_ipv6()` computed once
at publication (`tun/mod.rs:170-174`, `engine.rs:1617-1627`), never
recomputed on network change (REL-W-14). `has_global_ipv6` returns false
on API failure and checks `2000::/3` excluding the TUN adapter by name
(`netcfg.rs:1271-1325`). Sinkhole installs *after* the v4 default route
(`tun/mod.rs:788-796` vs `:832-847`).
Status: Confirmed (code); live leak window Hypothesis (no global IPv6 on
dev host, 01).
User impact: On a dual-stack host the warning can be falsely absent when:
the sinkhole route installs but doesn't win metric selection (no read-back
verification exists); global v6 arrives after connect; or
`GetAdaptersAddresses` fails. With the kill switch on, a failed sinkhole
*refuses the connect* (`tun/mod.rs:600-615`) — this finding is the
kill-switch-off + warning-accuracy residue.
Suggested fix: Install sinkhole before the v4 default route; read back the
v6 table to prove `::/0` via the adapter is best-metric; recompute the
flag in `on_network_changed`. Effort: M | Risk: ordering interacts with
rollback (existing cleanup removes sinkhole on errors).
| Verify: dual-stack recipe in Open questions (Q3).

ID: SEC-W-12 | Platform: Both (Windows impact) | Severity: Low
Evidence: Router sets no explicit body limit or login throttle
(`server.rs:395-434`); `/api/login` goes straight to FxA
(`server.rs:732-795`); Origin is checked only when present (`:525-529`) —
the token is the sole gate for non-browser clients (by design). Metrics
are rate-limited (1/s, `:2218-2229`) — the exception.
Status: Confirmed (absence); exploitability Low (token holder = local).
User impact: A token holder (SEC-W-01) gets unbounded login attempts
against FxA through the victim's client and unbounded-ish request bodies
(axum `Json` defaults apply, not app-tuned limits). No
unauthenticated-reachable endpoint was found beyond static serving.
Suggested fix: explicit `DefaultBodyLimit` (e.g. 256 KiB) and a small
login-attempt backoff in-process. Effort: S | Risk: low. | Verify: oversize
JSON POST rejected before handler; repeated logins back off locally.

ID: SEC-W-13 | Platform: Both | Severity: Low
Evidence: Guardian pass JWT signature is **not** verified locally; checks
are exp/nbf ±300 s skew, non-empty `sub`, aud/iss warn-only
(`guardian.rs:153-194`). Hawk header construction failure degrades to an
empty `Authorization` header rather than a local error (`fxa.rs:362-363`,
`:419-420`).
Status: Confirmed. Impact Low: TLS (webpki) to `vpn.mozilla.org` is the
trust root and the edge verifies the pass authoritatively — a forged local
pass simply fails at the edge (fail-closed); an empty Hawk header is
rejected by FxA.
User impact: Negligible today; noted so nobody mistakes local claim checks
for signature verification. Suggested fix: none required; optionally pin
expected `iss` when Mozilla publishes stable values. Effort: S | Risk:
hard-coding aud/iss broke connects before (in-code comment `:178-181`).
| Verify: existing unit tests (`guardian.rs:503-523`) + edge 401 path.

---

## Checked and OK (verified sound — important, do not re-investigate)

- **Local API gate (`/api/*`):** loopback bind (`server.rs:2647`), per-process
  244-bit token (`:349-355`), constant-time compare (`:534-543`), exact
  `Host` + exact `Origin`-when-present (`:514-530`); tests:
  `api_requires_the_local_token`, `api_rejects_a_different_origin_and_a_rebound_host`.
  No CORS headers, no WebSocket/SSE routes (grep 0). Weakness is token
  *disclosure* (SEC-W-01), not the gate.
- **Static serving:** embedded bundle only (`static_files.rs:9-28`) — no
  filesystem path traversal possible; unknown paths fall back to
  `index.html` (see SEC-W-01 for why that fallback matters on Windows).
  HTML is `no-store` + strict CSP (`server.rs:2429-2449`:
  `script-src 'self'`, `object-src 'none'`, `frame-ancestors 'none'`,
  `base-uri 'none'`); assets get `public, max-age=86400` (no secrets in
  assets). No `innerHTML`/`document.write` in `ui/` (grep; regression test
  `ui/tests/regressions.test.mjs:135-140`); `localStorage` holds only
  theme/lang/favorites keys (`app.js:237-284`).
- **WebView2:** devtools only in debug builds (`win32.rs:1006`); profile
  under `%LOCALAPPDATA%\Todnet\webview2` (`win32.rs:982-989`); no IPC
  bridge on Windows (no `with_ipc_handler`), external links only via the
  token-gated, scheme/control-char/length-validated `/api/open-url`
  (`server.rs:1456-1481`).
- **TLS everywhere, fail-closed:** control plane webpki roots + ALPN
  `http/1.1` + `no_proxy` + 30 s timeout (`tls.rs:17-32`, `lib.rs:30-42`);
  MASQUE edge webpki + TLS 1.2/1.3 + ALPN `h2` **enforced**
  (`masque.rs:374-393`, `:491-492` SNI from host, `:609-614`); DoH same +
  ALPN enforced (`tun/dns.rs:1069-1107`); exit probe webpki
  (`engine.rs:3089-3097`). Grep: **0** accept-invalid/dangerous flags.
  No cert pinning (any webpki-valid cert for the hostname passes) — normal.
  Tunnel-failure never downgrades to plaintext.
- **Bearer-token destination pinning:** the proxy pass is sent only to an
  edge whose host exactly matches the Mozilla server-list snapshot
  (`server.rs:1374-1385`, test `explicit_edge_host_must_match_…`); a local
  API caller cannot aim it at an arbitrary host. Server-list fetch drops
  quarantined/empty/bad-port records (`serverlist.rs:98-109`) over TLS.
- **Edge-refusal handling (Lead a):** CONNECT rejection captures
  `Proxy-Status`/body capped at 2048 B (`masque.rs:1118-1141`), flattened
  one-line (`:43-54`, phrase cap 256 `:60-76`), `Debug` redacts the body
  (`:78-98`); `ConnectRejected` **never** falls back direct
  (`engine.rs:589-595`); HTTP proxy returns a generic 502 without the edge
  body (`httpproxy.rs:301-306`). The edge is TLS-authenticated, so the
  reason text cannot be spoofed by LAN/destination/local client. Rotation
  behaviour is REL-W-06's.
- **Direct-dial private refusal:** `direct_dial` refuses the *whole name*
  if **any** answer is private/loopback/reserved incl. v4-mapped/6to4/Teredo
  forms (`engine.rs:534-544`, `bypass.rs:122-186`) and connects to the
  already-resolved addresses (≤8, 5 s each) — no re-resolve TOCTOU.
  SOCKS/HTTP also refuse literal-private authorities pre-dial
  (`socks5.rs:144-154`, `httpproxy.rs:244-260`). Userinfo authorities are
  rejected (`bypass.rs:90-95`).
- **Kill-switch mechanics (TUN):** forces `direct_fallback=false` at
  settings load/save and engine boundary (`settings.rs:234,300-302`,
  `engine.rs:1025-1031`); blocked dialer refuses even bypass flows
  (`engine.rs:347-350`); TUN drain keeps adapter/routes while dropping
  packets (`tun/mod.rs:1292-1318`); resolver-adoption and sinkhole failures
  refuse the connect under kill switch (`tun/mod.rs:581-615`); NRPT
  catch-all installed/removed/recovered (`netcfg.rs:1334-1392`); blocked
  reconnect transfers suppressed routes before closing the old adapter
  (01 Checked-OK, re-verified `engine.rs:1422-1438`).
- **TUN DNS:** answers only via DoH *inside* the tunnel
  (`mozilla.cloudflare-dns.com`, fallback `dns.google` — `tun/dns.rs:27-30`);
  AAAA gets instant synthetic NODATA (`:470-495`); DNS-over-TCP relayed,
  other UDP refused with ICMP (fast TCP fallback); query names redacted at
  default level (`:402-411`); SNI/DoH hostnames are visible to a LAN
  observer only as TLS destinations (queries themselves are tunnelled).
- **Credential storage:** DPAPI CurrentUser (no `LOCAL_MACHINE`) + app
  entropy (`secrets.rs:196-231`); secret filenames are SHA-256(email) —
  email not recoverable from listings (`:109-119`); `accounts.json` is
  written with token fields blanked, secrets first (`accounts.rs:210-233`);
  legacy plaintext migration erases+rewrites and deletes stale
  `tokens.json` (`accounts.rs:116-156`, tests pass incl. crash-mid-migration
  case). FxA refresh is single-flight under `refresh_lock` and persisted
  via the same path (`server.rs:2517-2570`); `Auth.valid` keeps a 2-min
  margin (`types.rs:147-158`). Account switch/remove/logout bump
  `login_generation` and disconnect first (`server.rs:1054,1084,1120,1132,1162-1164`);
  in-flight connects re-check identity (`server.rs:1257-1287`).
- **FxA/Hawk:** PBKDF2-HMAC-SHA256 1000-round quick-stretch per FxA
  protocol (`fxa.rs:161-177`); Hawk normalized string includes ts/nonce/
  method/URI/host/port/payload-hash (`:232-244`); nonce from OS CSPRNG
  (UUIDv4 bytes, `:257-267`) and **recomputed fresh inside the challenge
  retry closure** so a Fastly solve cannot replay a stale timestamp
  (`:354-363,416-420`).
- **Secrets hygiene in logs/errors:** pass log prints `token=<redacted>`
  (`engine.rs:1331-1339`); `Debug` impls redact tokens (guardian, fxa,
  masque); failure summaries carry status/errno only
  (`fxa.rs:30-40`, `guardian.rs:33-45`); API request logger excludes
  bodies/queries (`server.rs:477-494`); `/api/metrics` explicitly excludes
  emails/tokens/hosts (`server.rs:2216-2217`); `/api/diagnostics` emits
  paths/versions/endpoints only (`:2242-2269`). No password/token/email
  found in any log call site (grep-verified).
- **Wintun:** embedded DLL SHA-256-checked against the embedded bytes
  *before* load (`tun/mod.rs:42-52`), staged to `%ProgramData%\Todnet`
  with hash-mismatch fail-closed and profile-dir fallback (`:64-102`),
  loaded by absolute path (`:483-489`). Build/install-time: release
  signing is mandatory unless `-AllowUnsigned` (`build-release.ps1:86-89`),
  exe+installer signed with timestamp (`:76,119-122`), CI runs
  `signtool verify /pa` on both (`.github/workflows/ci.yml:164-173`),
  `SHA256SUMS.txt` emitted (`build-release.ps1:136-146`).
- **Installer:** `PrivilegesRequired=admin`, machine-wide `{autopf}`
  (`Todnet.iss:17-18`) — the prior per-user install hole (CODE_REVIEW P0)
  is closed for installed copies; graceful `--quit` before replace
  (`Todnet.iss:67-81`).
- **Privacy by design:** no telemetry/analytics/auto-update code (grep 0
  hits in crates); endpoints are hard-coded Mozilla (+ loopback-only env
  overrides, `endpoints.rs:7-28` — see SEC-W-07 for the elevation caveat);
  edge selection is by latency only, no identifier is sent to edges beyond
  the bearer pass; DoH provider choice (Cloudflare/Google) means that
  resolver sees queries + exit IP — inherent to any DoH design, queries
  themselves encrypted; SNI to edge/Guardian/FxA/DoH hosts is visible to
  the local network (no ECH) — inherent, low.
- **System-proxy snapshot:** persisted atomically *before* the registry
  write (`sysproxy.rs:129-149`); recovery requires `valid` flag and deletes
  the file only on successful restore (`:54-86`). Contents are the user's
  prior proxy values (incl. possible PAC URL) in the profile — same-user
  tamper only (SEC-W-10 class).

## Cross-references (one line each, outside this lens)

- REL-W-01: unpinned Guardian fetches during rebuild/renewal fail
  *closed* (captured by the draining/dead tunnel) — availability, not leak.
- REL-W-04 → SEC-W-02: `--headless` recovery stripping live protections.
- REL-W-05 → SEC-W-03: proxy-mode kill-switch fail-open.
- REL-W-06 / REL-A-09 / SPD-W-09: (Lead a) 502 rotation/surfacing/retry cost.
- REL-W-14 / REL-A-13: (Lead b) sinkhole ordering, stale `ipv6Unprotected`,
  TCP-v6 refusal shape.
- REL-W-12: settings snapshot at connect — toggling kill-switch/bypass
  mid-session is inert (also a privacy-expectation gap).
- REL-W-18: corrupt `killswitch-restore.json` deleted on parse failure —
  restore-file integrity is SEC-W-10 class (same-user tamper).
- RES-W-09: unbounded proxy client tasks — SEC-W-06's resource face.
- SPD-W-10: proxy-mode UDP bypass — speed face of SEC-W-03.

## Open questions (need user's device/network — exact recipes)

1. **SEC-W-01 confirmation (cross-user):** from a second Windows user
   account on the same machine, scan `127.0.0.1` ephemeral ports, `GET /`
   with `Host: 127.0.0.1:<port>`; record whether a
   `todnet-api-token` meta appears. (Code says yes on Windows; recipe is
   for the fix's regression test, not needed to believe the finding.)
2. **502/5228 (Lead a):** in TUN mode, note the failing destination, switch
   location manually, retry identically; record whether refusal follows
   edge or destination (addresses redacted). Determines REL-W-06 rotation.
3. **IPv6 (Lead b) — dual-stack Windows host required:** before connect,
   `route print -6` + `Get-NetIPAddress`; during TUN, confirm `::/0` via
   `Todnet` is best-metric, visit an IPv6-preference test (e.g. a
   `test-ipv6`-style page) and check the *physical* NIC capture for v6
   SYNs/DNS; repeat after a network change and after DHCPv6 delivers a
   late global address (flag staleness, SEC-W-11). Kill-switch-on must
   refuse connect if the sinkhole is force-failed.
4. **1485 ms / state sensitivity (Lead c):** capture `latencyMs` and
   `exitLatencyMs` side by side; confirm which field was reported. (Both
   fields are inside token-gated `/api/state` — no privacy delta between
   them; see SEC-W-01.)
5. **Elevation environment (SEC-W-07):** in a VM, set
   `TODNET_GUARDIAN_URL=http://127.0.0.1:<capture-port>` in the user
   environment, elevate, connect; check whether the capture server sees an
   `Authorization` header. Settles the `runas` env-inheritance claim.
6. **Different-admin UAC:** elevate with *different* admin credentials —
   do DPAPI secrets (bound to the standard user's master key) fail to
   decrypt under the admin profile, and does the app degrade gracefully?
   (Code has no handling; behaviour is OS-defined — needs a VM check.)
7. **Crash dumps:** is Windows Error Reporting configured to write Todnet
   dumps on this machine class? A dump would contain in-memory FxA/proxy
   tokens. Code sets no minidump policy either way (`log.rs:278-317` panic
   hook only) — confirm OS defaults are acceptable.

*End of report 07. All line references verified against the working tree
this review. Areas needing a dual-stack/device network are marked
Hypothesis/Likely with recipes; nothing above invents a measurement.*
