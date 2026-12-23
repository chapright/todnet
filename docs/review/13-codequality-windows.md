# Todnet — Code Quality / Testing / Release Review 13 (Windows lens)

**Scope:** the Rust code as an engineering artifact judged from the Windows
build/release workflow — panic surface, swallowed errors, concurrency
correctness, unsafe/FFI discipline, test coverage, and the signed-release
pipeline. Prior experts' defects are refiled only where the root cause is a
code-quality defect, citing the prior ID. Builds on `00-architecture-map.md`
… `12-ux-android.md` (all read); this report does not re-argue REL/SPD/RES/
SEC/PLT/UX mechanics. Review-only; the only write is this report. No source
was changed, no GUI was launched, no network/system state was touched.

**Files reviewed:** `Cargo.toml` (workspace + release profile), all five
crate manifests (`tod-core/auth/net/api`, `apps/windows`), `Cargo.lock`
(version inventory only), `rust-toolchain.toml`, `apps/windows/build.rs`,
`crates/tod-api/build.rs`, `tools/build-release.ps1`, `tools/smoke-test.ps1`,
`installer/Todnet.iss`, `.github/workflows/ci.yml`;
`crates/tod-net/src/{engine,masque,sysproxy}.rs` and `tun/{mod,netcfg,dns,icmp}.rs`
(panic/unsafe/lock sites + targeted reads); `crates/tod-api/src/server.rs`
(error shape, save sites, lock sites, test module inventory);
`crates/tod-core/src/log.rs` (full lock/panic-hook sections);
`apps/windows/src/{win32,icons}.rs` (unsafe/handle sites);
`ui/tests/regressions.test.mjs` (test-name inventory).

**Skipped + reason:** `fastly.rs`/`fxa.rs` internals beyond error-type greps
(SEC-W owns them); `ipstack`/`tun` crate internals (external — assessed from
call sites, as in 03–06); Android cfg paths except shared-code contrast
(14 owns CQ-A); binaries/flags/fonts; `Cargo.lock` line-by-line (454
packages — versions of load-bearing crates inventoried only); clippy was
**not** run (CI already gates `-D warnings`; a local run would duplicate it
and risks cache churn on the dirty tree — stated, not implied).

**Measured (this review, read-only greps + host test run):**

| Measurement | Result |
|---|---|
| `cargo test -p tod-core -p tod-api -p tod-net --lib --locked` | **91 passed, 0 failed** — tod-api 21, tod-core 22, tod-net 48 (host build; no network/GUI touched) |
| `#[test]` counts by crate (grep) | tod-core 22, tod-auth 9, tod-net 48, tod-api 21, apps/windows 5 (≈105) |
| Raw `unwrap()` per crate (incl. tests) | tod-core 79, tod-auth 2, tod-net 89, tod-api 44, apps/windows 2 |
| **Production** `unwrap()` (before first `#[cfg(test)]` per file) | tod-core 13, tod-auth 0, tod-net 3, tod-api 0, apps/windows 2 — **18 total, all reachable ones guarded or infallible except the `log.rs` lock set (CQ-W-03)** |
| Production `expect(` / `panic!(` / `unreachable!(` / `todo!(` | **0** in all five crates (every hit is inside `#[cfg(test)]`) |
| `unsafe` blocks per file (Windows-relevant) | win32.rs 38, netcfg.rs 28, sysproxy.rs 9, server.rs 8 (Android JNI), process_bypass.rs 3, dns/mod/icmp small; **0 `transmute` hits workspace-wide** |
| `let _ =` / discarding `.ok()` (all code incl. tests) | `let _ =`: core 16, auth 2, net 82, api 22, windows 47; `.ok()`: core 3, auth 7, net 25, api 10, windows 7 |
| Lock types | parking_lot Mutex 38 hits, tokio Mutex 21, std Mutex 12 (almost all in `log.rs`); `.lock()` 344 sites |
| Channels | `mpsc::unbounded_channel` only in `masque.rs:1430` (test); production channels are bounded/watch |
| TODO/FIXME in Rust sources | **0** (only hit is historical text in `CODE_REVIEW.md:120`) |
| `Cargo.lock` | 454 packages; windows 0.62.2, wry 0.57.1, tao 0.37.2, tokio 1.54.1, axum 0.8.9, reqwest 0.13.5, rustls 0.23.46, h2 0.4.20, ipstack 1.0.1, tun 0.7.22, image 0.25.10, winresource 0.1.34 |
| Key file sizes | engine.rs 3,387 lines, server.rs 3,307, masque.rs 1,638, tun/mod.rs 1,727, netcfg.rs 1,549, dns.rs 1,473, win32.rs 1,361, main.rs 365, tray.rs 267 |

Prior reports' test claims re-verified: SEC-W's 21/22/48 counts match this
run exactly; UX-W's "19 JS tests pass" was not re-run (read-only review;
test-name inventory below).

---

## Panic-surface inventory (production-reachable, connect/disconnect paths)

| Site | Kind | Reachable? | Verdict |
|---|---|---|---|
| `tod-core/log.rs:128,139,147,151,159,176,181,186,232,240,328,409,453` | `state().lock().unwrap()` ×13 (std Mutex) | Every log call | **CQ-W-03** — the only unguarded production panic class |
| `tod-net/sysproxy.rs:74` | `snapshot.as_ref().unwrap()` | `recover()` only | Guarded: set to `Some(snap)` at `:73` immediately before; sound |
| `tod-net/tun/mod.rs:1214` | `route.take().unwrap()` | DestPins acquire | Guarded: `route` is `Some` from `:1205` in the `None` branch; sound |
| `tod-net/tun/netcfg.rs:648` | `best.gateway.unwrap()` | `physical_gateway` | Guarded: `gateway.is_none()` filtered at `:633`; sound |
| `apps/windows/win32.rs:206` | `r.unwrap()` after `CreateMutexW` | Single-instance | Guarded: `is_err()` returns at `:199-205`; sound |
| `apps/windows/icons.rs:46` | fallback `.unwrap()` on 1×1 RGBA | Tray icon build | Practically infallible (4 bytes = 1×1×4); sound |

Indexing/slicing on packet paths was spot-checked and is bounds-guarded:
`dns.rs` `question_section` (`:1112-1136`, len/pointer checks before every
slice), `serve_tcp` length gate `n > DNS_MAX_RESPONSE` (`:1044`) and
`resp.len() > 0xffff` return before the `as u16` cast (`:1056-1060`),
`icmp.rs:85` length/version gate before `[8..24]`/`[24..40]` try-from,
`socks5.rs:202,220` fixed-size `read_exact` buffers before `[0]`/`[1]`/
`[3]`, `masque.rs:508` `addrs[..race_count]` with `race_count = len.min(3)`
(`:505`), `server.rs:1907` `buf[..len]` where `len` is the API-written
query length ≤ buffer. No unguarded production indexing was found.

Overflow: the release profile (`Cargo.toml:59-64`) sets `opt-level=3, lto,
codegen-units=1, strip, panic="abort"` and **does not set
`overflow-checks`** — release arithmetic wraps silently (debug builds would
panic on overflow, a debug/release behaviour divergence). Audited sites are
mostly unrealistic-to-overflow (`u64` counters in `stats.rs:41-73`,
`FLOW_ID.fetch_add` `log.rs:118`, H2 stream ids `masque.rs:981`) or already
saturating/checked (21 `saturating_` hits in tod-net). Packet-length casts
are guarded as above. Residual risk is in length accumulation in the HTTP
proxy framing code, which was not fully line-audited — CQ-W-09.

---

## Findings (by severity)

ID: CQ-W-01 | Platform: both (Windows impact) | Severity: High
Evidence: Token persistence after FxA refresh is silently discarded —
`server.rs:2546-2566`: refresh succeeds, new tokens are applied in memory
(`apply_token_fields` :2554-2560), then `let _ = inner.accounts.save();`
(`:2565`) ignores the result. The same file documents why this is fatal:
"FxA rotates refresh tokens on use, so two concurrent refreshes with the
same token would invalidate each other" (`:2517-2519`) — once rotated, the
on-disk copy is dead. Same pattern at login finalize
(`inner.accounts.save().ok();` `:1004`, sign-in reported successful
regardless), account switch (`:1129`), entitlement stamp (`:1032`), and
check-accounts (`:1195`). The correct pattern exists in the same file:
account removal checks the save and returns 500 (`:1150-1155`, with a
comment explaining the crash-consistency reasoning).
Status: Confirmed.
User impact: On a machine where the save fails (disk full, AV lock on
`accounts.json`, DPAPI hiccup), the user is signed in for the session, then
permanently signed out at next launch with the saved refresh token already
invalidated server-side — re-login is the only recovery, with no UI signal
that persistence, not the password, was the problem. This is the write-side
twin of SEC-W-10 (sign-out retains secrets): here a *successful* sign-in
silently fails to persist.
Suggested fix: Propagate save errors at `:2565` and `:1004` (return a
distinct "could not save sign-in; you will need to sign in again" API error
or at minimum a surfaced status/warn the UI can show), following the
`:1150` pattern; keep `let _ =` only for the cosmetic saves (entitlement
stamp, last-used) where loss is harmless. Effort: S | Risk: low (error
paths already exist) | Verify: fault-inject `accounts.save()` failure
(read-only appdir in a VM) → refresh must surface a persistence error
instead of silently rotating into the void; existing tod-api tests stay
green.

ID: CQ-W-02 | Platform: Windows/both | Severity: High
Evidence: Test inventory vs critical paths. The 48 tod-net tests are pure
functions and small units: engine has 9 tests (`engine.rs:3213-3368` —
rotation counter, alternate pick, renewal *schedule arithmetic*, quota
anchor, two kill-switch-block *flag* tests); masque has in-memory h2
handshake tests; dns has relay/cache tests; sysproxy has exactly one test
(`proxy_override_mirrors_bypass_domains`, the string builder);
netcfg has live-OS probes (CQ-W-06). **No test exercises `connect_inner`,
`rebuild_session`, the renewal *loop*, `disconnect`/`cancel` sequencing, TUN
setup/teardown, or proxy apply/restore end-to-end** — every High finding in
01/02 (REL-W-01…05, REL-W-08) lives in exactly those untested sequences.
Testability blockers are structural: Guardian/FxA calls go through a global
shared reqwest client (`tod-auth/lib.rs`), TUN/route operations are inline
`netcfg` OS calls with no trait seam, `log`/`appdir`/`is_elevated`
(`server.rs:2572`) are `OnceLock` globals, and the DNS TLS config is a
`OnceLock` (`dns.rs:1070`). The one injected seam
(`ensure_valid_auth_with`, `server.rs:2505-2506`, "failure-injection and
concurrency tests") proves the pattern works where applied.
Status: Confirmed.
User impact: Blocks future fixes (the brief's criterion): REL-W-01/02/08,
REL-W-03 and SEC-W-03-class defects cannot be regression-tested without a
Windows VM and manual steps, so fixes land unguarded and re-break silently.
Release impact: CI green (fmt/clippy/tests) certifies the pure functions,
not the tunnel lifecycle users actually run.
Suggested fix: Introduce seams incrementally — a `Guardian`/`PassFetcher`
trait (pattern already proven at `server.rs:2507`), a `TunBackend` trait
over `netcfg` route/adapter ops, and a fake-clock/fake-edge integration test
for connect→death→rebuild→renewal using the existing in-memory h2 test
harness (`masque.rs:1351-1638`). Effort: L | Risk: medium (touching engine
signatures) | Verify: new tests fail on current REL-W-01/08 behaviour and
pass after those fixes; `cargo test -p tod-net` count grows beyond 48 with
the lifecycle cases named.

ID: CQ-W-03 | Platform: both (Windows impact) | Severity: Medium
Evidence: `tod-core/src/log.rs` is the only std-`Mutex` state in the
workspace (settings/engine/server/dialer all use parking_lot, which has no
poisoning): `static S: OnceLock<Mutex<State>>` (`:94-107`) with
`state().lock().unwrap()` at 13 production sites (inventory above).
`push()` (`:319-392`) holds the lock across `file.metadata()`, rotation,
`writeln!`+`flush()` (`:343-387` — the resource cost is RES-W-03; the
correctness angle is here). The panic hook correctly uses `try_lock`
(`:293`, with an excellent comment at `:273-277`), so the *first* panic is
logged best-effort — but in a debug/profile-with-unwind build, any panic
while the lock is held poisons it and every subsequent log call panics
again (cascade). In release (`panic="abort"`) the first panic kills the
process anyway, which is why this is Medium, not High.
Status: Confirmed (code); cascade trigger requires a panic while holding
the lock — Likely rare.
User impact: Debug/diagnostic builds can die in a panic cascade exactly
when logging a failure; release builds lose the "log every record" benefit
the flush-per-record design pays for — the abort happens with `QUIT_READY`
cleanup skipped, compounding REL-W-16/PLT-W-01 stranded-state windows.
Suggested fix: Switch `log.rs` state/throttle mutexes to parking_lot (as
everywhere else) or `.lock().unwrap_or_else(|e| e.into_inner())`; keep the
`try_lock` panic hook. Effort: S | Risk: low | Verify: existing
`log::tests` (incl. the panic-hook probe at `:543`) stay green; add a
poison-then-log regression test in debug profile.

ID: CQ-W-04 | Platform: both (Windows impact) | Severity: Medium
Evidence: Blocking synchronous I/O under locks in async handlers.
`accounts.save()` (atomic file write + per-account DPAPI secret writes)
executes while holding the parking_lot `inner` mutex at `server.rs:1004`
(finalize_login), `:2565` (refresh), `:1129`, `:1195`; `settings.save()`
(sync fs write) runs on a Tokio worker under the tokio `settings_lock`
(`:1642`, held across the whole read-modify-write by design, `:1593-1596`).
RES-A-03(e) noted the Android worker cost; the Windows face is that every
other `/api/*` handler contending for `inner` (state poll is 1 Hz,
RES-W-02) stalls behind a disk flush + crypto operation. The codebase
already knows the fix shape: quota persistence was moved off-lock
(`server.rs:597-638`, REL/RES Checked-OK) and `handle_remove_account`
keeps the non-Send guard scoped with an explanatory comment (`:1142-1143`).
Status: Confirmed.
User impact: Login/refresh moments freeze the whole control plane for the
duration of a file flush (worst under AV scanning of `accounts.json`, the
exact failure mode these saves are documented to hit); on the 2-worker
Android runtime this is worse (RES-A-03).
Suggested fix: Clone the accounts snapshot under the lock, drop the guard,
then save (pattern at `:597-638`); run `settings.save` via
`spawn_blocking` or accept-and-document the worker stall. Effort: S–M |
Risk: snapshot-vs-live divergence on concurrent mutation — mitigated by
the existing `login_generation` checks. | Verify: latency of `/api/state`
during a forced slow save (large accounts file / throttled disk in VM)
before/after.

ID: CQ-W-05 | Platform: both (Windows impact) | Severity: Medium
Evidence: Stringly-typed errors across the engine→API boundary (root-cause
angle of UX-W-02). `Engine::connect`/`connect_inner` and `Dialer::dial*`
return `Result<_, String>` (68 `Result<…String>` sites workspace-wide);
`MasqueError` kinds are correctly distinguished *inside* the dialer
(`should_fallback`, `engine.rs:589-595`) then flattened by
`.map_err(|e| e.to_string())` (`:238,255,301,365,383,411,427`). The API
layer only optionally attaches a code (`api_err` → `api_err_code(msg, "")`
omits the field, `server.rs:457-467`), so most failures reach the UI as
bare strings that `describeError`/`handle_connect` must substring-match
(`"administrator"` at `server.rs:1231`; keyword buckets in `i18n.js` per
UX-W-02). `ensure_valid_auth_with` discards the FxA error kind entirely
(`Err(_) => None`, `:2568`), collapsing network/5xx/expired-refresh into
the caller's generic "not signed in".
Status: Confirmed.
User impact: Blocks the UX-W-02 fix (stable codes) at the type level: the
UI cannot map what the boundary does not carry, and every new failure mode
requires another substring hack. Users see English engine strings (UX-W-02
catalogue rows 1,3,6,8) because the kind was thrown away in Rust.
Suggested fix: Define one `ConnectError`/`ApiError` enum (thiserror is
already a dependency — currently used at only 3 sites vs anyhow's 164) with
a `code()` rendered by `api_err_code`; map `MasqueError` variants once at
the Dialer boundary; return `Result<Auth, AuthError>` from
`ensure_valid_auth_with` and log/map the kind. Effort: M | Risk: low
(additive codes; keep messages unchanged for the log) | Verify: forcing
quota/auth-expired/pass-rejected failures yields distinct `code` fields in
the JSON body; UX-W-02's FA-locale recipe passes.

ID: CQ-W-06 | Platform: Windows | Severity: Medium
Evidence: Non-hermetic tests that call the live OS: 
`tun::netcfg::tests::enumerates_the_adapters` and
`finds_the_physical_gateway` (real `GetAdaptersAddresses`/`GetIpForwardTable2`
calls — they passed on this host; on a gateway-less CI/container/sandboxed
runner the second must fail or be cfg-gated), and
`process_bypass::tests::live_loopback_socket_attributes_to_this_process`
(real socket + PID attribution). No `#[ignore]`/feature gating was found on
these; CI's windows-latest runners happen to satisfy them.
Status: Confirmed (test names + they ran green here).
User impact: Release risk, not user risk: a future runner-image change
(gateway-less) turns CI red for environmental reasons, training maintainers
to ignore failures — or the tests get deleted instead of hermetically
mocked. Also the only "TUN setup" coverage in CI is "adapters exist",
which certifies nothing about route installation (CQ-W-02).
Suggested fix: Gate the live-OS tests behind an explicit env/feature
(e.g. `#[ignore]` with a runbook line, or a `live-os` test tag the smoke
job opts into); add the hermetic parsing tests (adapter-table decoding from
fixture buffers) that CI can always run. Effort: S | Risk: low | Verify:
CI green with the live tests skipped in the default profile and run in the
smoke job.

ID: CQ-W-07 | Platform: Windows/both | Severity: Medium
Evidence: No self-update mechanism exists — grep over all Rust/PowerShell/
Inno/CI sources for self-update/auto-update/release-checking found **0**
hits (only false positives like `update_status`). Users update by manually
downloading the zip or setup from GitHub Releases; the installer quits a
running copy (`Todnet.iss:67-81`, fixed `Sleep(1000)` after `--quit` —
PLT-W-16) and overwrites the exe (`ignoreversion`, `:42`, no downgrade
warning); a manual zip user must quit the app before replacing the locked
exe themselves. `%APPDATA%\Todnet` data (accounts, settings, logs) is
preserved across reinstall because nothing deletes it (PLT-W-01 files the
uninstall side); the WebView2 profile in `%LOCALAPPDATA%` likewise
survives. SEC-W confirmed no telemetry/auto-update code (Checked-OK) —
this filing is the release-workflow consequence, not a security defect.
Status: Confirmed (absence).
User impact: Every fix for REL-W-01…05/SEC-W-03 reaches users only when
they manually re-download; there is no in-app "update available" prompt to
even shorten that loop, and a user who replaces the zip exe while the tray
copy is running gets a file-lock failure with no guidance.
Suggested fix: Minimal step (S): an in-app About/Diagnostics line with the
current version + release URL (version already flows to `/api/state`), and
README release notes stating "quit Todnet before replacing the zip exe;
settings/accounts are preserved". A signed update check is L and should
reuse the Authenticode verification already in CI. Effort: S (docs+link) /
L (checker) | Risk: none for S | Verify: fresh install of 1.3.x over 1.3.x
keeps sign-in/settings; zip-replace-while-running failure mode documented.

ID: CQ-W-08 | Platform: Windows | Severity: Medium
Evidence: Release-gate coverage in `tools/smoke-test.ps1` + CI. The smoke
script asserts exactly two things: `/api/state` answers 200 and `/api/quit`
exits the process (`smoke-test.ps1:52-67`). It backs up only port/token
files (`:30-33`) before launching `--headless` — the REL-W-04/SEC-W-02 side
effects (proxy/block-rule recovery against a live instance's state) are
unbacked-up by design. It never asserts `state.version` against the
manifest (the version-sync the release script enforces at build time,
`build-release.ps1:27-35`, is unchecked at smoke time), and cannot exercise
connect/disconnect (no credentials/network by design). CI runs this smoke
job on a **debug** build (`ci.yml:112`) pre-release, and again on the
signed exe in the tag-gated release job (`:158-160`) — good — but the
silent install/uninstall smoke asserts only exe presence/absence
(`:183-187`, PLT-W-01/16 already filed the state-cleanliness gap).
Status: Confirmed.
User impact: A release whose `/api/state` shape broke, whose version
drifted, or whose installer strands proxy/NRPT state (PLT-W-01) passes
every automated gate. The smoke test's name overstates its coverage — the
exact "claims vs coverage" gap the brief asks about.
Suggested fix: Assert `version == Cargo.toml version` in the smoke script;
snapshot/restore (or refuse to run beside a live instance — REL-W-04's
fix makes this moot); extend the CI uninstall smoke with the PLT-W-01
registry/route checks. Effort: S | Risk: low | Verify: deliberately
mismatched-version exe fails the smoke job.

ID: CQ-W-09 | Platform: Windows/both | Severity: Low
Evidence: Release profile has no `overflow-checks` (`Cargo.toml:59-64` —
only opt/lto/codegen-units/strip/panic=abort), so release arithmetic wraps
where debug panics. Audited wrapping candidates are benign (u64 counters,
H2 stream ids — unrealistic magnitudes), packet casts are guarded
(inventory above), and tod-net already uses `saturating_` at 21 sites —
but length accumulation in `httpproxy.rs` framing/body relay (content-
length, chunk sizes) was only spot-checked, not line-audited, and
`parse_chunk_size` returns `u64` used against buffer windows whose
saturation behaviour was not verified in this review.
Status: Hypothesis (no concrete overflow site confirmed; absence of the
profile guard Confirmed).
User impact: None demonstrated; the risk class is a silent wrap in a
length computation on adversarial local-proxy input turning into a wrong
slice/bound instead of a clean error — with `panic="abort"` an arithmetic
panic in debug would at least have been loud.
Suggested fix: Enable `overflow-checks = true` in the release profile
(measure size/perf delta; expected negligible for this workload) or audit
the httpproxy length sites and add `checked_*` there, documenting the
choice in the profile comment. Effort: S | Risk: overflow panics become
aborts in release — only acceptable once the audited sites are proven
bounded. | Verify: build both profiles, run the 91 lib tests under each;
grep-audit `+`/`*` on length variables in httpproxy/socks5.

ID: CQ-W-10 | Platform: Windows | Severity: Low
Evidence: `panic = "abort"` (`Cargo.toml:64`) means any panic anywhere —
including a Tokio task — terminates the whole GUI process without running
destructors; the `log.rs` hook (`:267-317`) logs best-effort first, and
specific paths compensate (TUN `Drop` spawns a cleanup thread,
`tun/mod.rs:394-455`; `process::exit` quit paths are REL-W-16's). The
production panic surface is tiny (inventory: 18 guarded/infallible
unwraps, 0 expect/panic in prod), so this is filed as the *consequence
amplifier* for CQ-W-03 and any future panic, with the root angle that
`panic="abort"` was chosen for size (RES-W-10 measured the benefit) without
a compensating catch-boundary at task spawn sites (no `catch_unwind` or
task-join error handling was found around `tokio::spawn` in engine/shell).
Status: Confirmed (profile + absence of catch boundaries); trigger rate
unmeasured.
User impact: One unexpected panic (e.g. a future indexing bug in the TUN
packet loop) kills the app, the tray icon, and — mid-session — the tunnel,
leaving proxy/NRPT recovery to next launch (REL-W-16 shape), instead of
failing one flow.
Suggested fix: Keep abort for size, but either (a) audit-confirm the
packet-path panic surface stays at zero (CQ-W-09's audit) and document the
trade-off at the profile, or (b) add a `tokio::spawn` wrapper that joins
and logs task panics (only effective if profile ever moves to unwind).
Effort: S (document) / M (wrapper+unwind) | Risk: unwind grows binary
(RES-W-10 baseline 8.71 MB) | Verify: fault-injected panic in a spawned
task demonstrably kills only that task (option b) or is impossible on
packet paths after audit (option a).

ID: CQ-W-11 | Platform: Windows/both | Severity: Low
Evidence: Spawned-task lifecycle is mostly disciplined — renewal stores an
`AbortHandle` and aborts the previous on respawn (`engine.rs:2457-2469`),
MASQUE stores conn/keepalive abort handles and aborts on close/drop
(`masque.rs:214-215,257-258,857,1178`), TUN handle aborts with a 2 s
timeout plus a Drop-thread fallback (`tun/mod.rs:355-369,402-455`),
forward-loop children live in a `JoinSet` (`tun/mod.rs:1278`). Two CQ
residuals: (a) `spawn_pass_renewal` spawns the new task *before* aborting
the previous (`engine.rs:2331` spawn … `:2458-2459` abort) — both renewal
tasks are briefly live for the same generation and can race a Guardian
fetch/`update_token` (generation checks at `:2338,2376,2400` bound the
damage to a duplicate fetch); (b) `watch_session` (`:1783`),
`spawn_exit_verification` (`:1734`) and `request_edge_rotation` (`:764`)
are fire-and-forget spawns holding `Arc<Engine>` — they terminate on
session death/generation change/timeout by construction, but no handle is
stored, so a wedged session (dead watch never firing) leaks the task and
the engine Arc indefinitely.
Status: Confirmed (code structure); duplicate-fetch impact Likely benign.
User impact: Negligible today; (b) is the shape that would hide a leak
during rebuild cycles (the brief's concern) — no leak was found on the
reviewed rebuild paths because publication closes replaced sessions
(REL Checked-OK).
Suggested fix: Abort-before-spawn in `spawn_pass_renewal` (store-then-
spawn ordering); store watcher handles in a small `Vec<AbortHandle>` slot
cleared on publication. Effort: S | Risk: low | Verify: connect/disconnect
×20 cycle in a test build — task count (`/api/metrics` or tokio console
externally) returns to baseline each cycle.

ID: CQ-W-12 | Platform: Windows/both | Severity: Low
Evidence: Dead-but-validated `transport="h3"`: settings validation accepts
`"auto" | "h2" | "h3"` (`settings.rs:294,339`; `server.rs:1729`), the
field is carried through `ConnectConfig` (`engine.rs:601`), and only
connect-time rejects it (`engine.rs:1241-1246`, doc at `masque.rs:9`).
MAP §4 already lists the docs version of this; the CQ angle is that a
settings save *succeeds* for a value that can never connect — validation
and capability disagree, and the UI offers the choice (UX-W catalogue).
Also: `ConnState::Disconnecting` is declared (`types.rs:11,21`) and
handled by tray/UI but never assigned (REL-W-07 — cited, not refiled).
Status: Confirmed.
User impact: A user (or config-sync tool) setting h3 gets a clean save and
a connect failure minutes later; support cannot tell misconfiguration from
outage from the settings screen.
Suggested fix: Reject `h3` at settings validation with the same message
the engine uses, or remove it from the accepted set until QUIC lands
(keep accepting-and-mapping-to-h2 only if a stored-config migration needs
it — then log the mapping). Effort: S | Risk: low | Verify: POST settings
with `transport:"h3"` → 400 `invalid-settings` (or explicit mapped value).

ID: CQ-W-13 | Platform: Windows | Severity: Low
Evidence: Version-source consistency is good where it counts and stale
where it doesn't. Single source: workspace `version = "1.3.17"`
(`Cargo.toml:20`), inherited by all crates (`version.workspace = true`);
`build.rs` feeds `CARGO_PKG_VERSION` into VERSIONINFO
(`apps/windows/build.rs:15,24-25`) and hard-fails release builds when rc.exe
is missing (`:30-31`); `build-release.ps1` hard-fails on `-Version`
mismatch (`:27-35`); the installer receives the version via
`/DMyAppVersion` (`build-release.ps1:116`, `Todnet.iss:5-6,15`). Drift:
`DESIGN.md:8,1458,1506` and `README.md:146,175` still say/describe 1.0.0,
`Todnet.iss:2` example says 1.0.0 (MAP §4.3 flagged the doc half; release
angle here). Two fragilities in `build-release.ps1`: the version regex
`(?m)^version\s*=\s*"…"` takes the *first* top-level match in
`Cargo.toml` (safe today only because dependency versions are indented);
`-SkipBuild` signs/ships whatever `target\release\Todnet.exe` happens to
exist with no freshness check (CI never uses it — local release-engineering
footgun). `rust-toolchain.toml` pins `stable` (moving target) and no crate
declares `rust-version` (MSRV), so local/CI compilers can silently diverge.
Status: Confirmed.
User impact: A maintainer hand-running `iscc` per the `.iss` header example
produces a `1.0.0`-labelled installer over a 1.3.17 binary; a `-SkipBuild`
release after a failed/partial build ships a stale exe with fresh
checksums. End users see the drift only as confusing filenames.
Suggested fix: Anchor the regex to `[workspace.package]`; make `-SkipBuild`
require `-AllowUnsigned`-style explicit acknowledgement or stamp the exe
hash into the log; sweep the 1.0.0 doc/example strings at next release;
declare `rust-version` once the supported floor is decided. Effort: S |
Risk: low | Verify: `build-release.ps1 -Version 9.9.9` still throws;
installer `AppVersion` == exe VERSIONINFO == `/api/state.version` in the
smoke job (CQ-W-08).

ID: CQ-W-14 | Platform: Windows/both | Severity: Low
Evidence: JS test coverage shape (`ui/tests/regressions.test.mjs`, 19 tests
per UX-W, names inventoried this review): i18n parity/interpolation,
non-JSON-body error, settings-revert, localStorage namespacing,
no-innerHTML source grep, a11y media presence, logical-CSS grep,
`collapseCountries`, flagbg helpers/colours, bundled-flag/font presence,
two Android CSS guards. These are predominantly **source-pattern guards**
(regex over file text) plus pure-helper units. Not covered: any DOM
rendering, the 1 s poll loop and its guards (RES-W-02 surface), connect/
disconnect flows, modal focus trap behaviour (UX-W-10), `describeError`
mapping (CQ-W-05), toast paths, flag animation loop, WebView2/Android
WebView integration. A runtime break in `app.js` render paths passes all
19 while the app is visibly broken.
Status: Confirmed (test inventory); pass status per UX-W (not re-run here).
User impact: Blocks future fixes in the UI layer (UX-W-01…04 have no
regression net); the guards that exist are genuinely useful (they caught
RTL/no-innerHTML classes) but are misread as "the UI is tested".
Suggested fix: Add a small DOM-level harness (jsdom or the existing
browser tooling the team already uses for screenshots) driving
state→render for connected/error/blocked fixtures and the settings-revert
flow end-to-end. Effort: M | Risk: low | Verify: deliberate break of the
Connected-state error rendering (UX-W-01 shape) fails the new suite.

ID: CQ-W-15 | Platform: Windows | Severity: Low
Evidence: Unsafe/FFI inventory (Windows): 38 unsafe blocks in `win32.rs`
(verified handle discipline at the audited sites: `InstanceGuard` closes
its mutex in Drop `:181-187`, retry-loop handle closed `:216`, Toolhelp
snapshot closed `server.rs:1944`, registry keys closed throughout);
28 in `netcfg.rs` — adapter/route tables are `from_raw_parts((*table)…)`
(`:175,1216`) with `FreeMibTable` called at `:194,1230` after copying rows
out (the borrow does not outlive the free at the audited sites);
`noop_waker` (`tun/mod.rs:1115-1129`) is sound — null-data vtable, all
no-ops, and its only caller turns `Pending` into an error instead of
spinning (`:1108`). Residual unaudited corners: DPAPI output slices
`from_raw_parts(output.pbData, cbData)` (`secrets.rs:227,275,309` —
zero-length/null `pbData` would be Rust-UB and was not proven impossible
for empty plaintext), and registry-string slices `from_raw_parts(ptr,
alloc)` (`win32.rs:416,714` — `alloc` provenance from the query-size call
not re-verified in this review). No `transmute` anywhere; no custom
`Send`/`Sync` impls found (hooks are `Box<dyn Fn + Send + Sync>`,
`server.rs:37-40`).
Status: Likely (discipline sound at audited sites); the two residual
corners are Hypothesis — neither was proven reachable.
User impact: None demonstrated. If a DPAPI zero-length case ever occurred,
the failure is UB rather than a clean error — but secrets here are tokens
(non-empty by construction at every call site seen).
Suggested fix: Guard both DPAPI sites with `if cbData == 0 { return vec![] }`
and a null check (2 lines each); add a SAFETY comment at the registry
slice sites stating the allocation-size invariant. Effort: S | Risk: none
| Verify: unit test with empty-plaintext protect/unprotect round-trip
(existing `secrets.rs` tests cover non-empty).

ID: CQ-W-16 | Platform: Windows | Severity: Low
Evidence: Maintainability hotspots that block prior fixes, measured:
`engine.rs` 3,387 lines and `server.rs` 3,307 lines concentrate connect/
rebuild/renewal/kill-switch (REL-W-01,02,08,10,12 all land in the same
functions) and all `/api/*` handlers respectively; `tun/mod.rs` 1,727 +
`netcfg.rs` 1,549 + `dns.rs` 1,473 make the TUN layer the second hotspot
(PLT-W-05/06, SPD-W-03/05 fixes land here). The `windows` crate (0.62) is
declared separately in four manifests with overlapping feature lists
(tod-core, tod-net, tod-api, apps/windows) — Cargo unifies features, so
the binary carries the union regardless; the duplication is a review-cost
only. Win/Android shells duplicate boot wiring (serve + hooks +
auto-connect) with genuinely different lifecycles — the shared
`HostHooks` pattern (`server.rs:42-61`) already contains the duplication
well; no copy-paste defect was found in the audited shell adapters.
Status: Confirmed (sizes); "blocks fixes" is the structural claim.
User impact: Indirect — every REL-W High fix touches a 3k-line file where
the state machine, the dialer, the renewal loop and the watcher share one
module; review confidence per change drops, which is how CQ-W-01-class
inconsistencies (correct pattern at `:1150`, wrong at `:1004`) survive.
Suggested fix: Extract `engine::{rebuild, renewal, watcher}` and
`server::{auth, locations, settings}` submodules *as fixes land there* (no
big-bang refactor); hoist the `windows` dependency features into
`[workspace.dependencies]` like every other shared dep. Effort: M (per
extraction) | Risk: low for moves with tests at CQ-W-02's seams | Verify:
line counts per module drop; 91-test suite stays green through each move.

---

## Checked and OK (verified sound — do not re-investigate)

- **Production panic surface is genuinely tiny:** 18 unwraps total, 16
  guarded/infallible (table above); zero production `expect`/`panic!`/
  `unreachable!`/`todo!`; engine.rs, server.rs and masque.rs production
  code contain **no** unwrap/expect/panic at all (every hit is in
  `#[cfg(test)]`). Packet-path indexing audited is bounds-checked.
- **Mutex poisoning:** parking_lot everywhere in engine/server/settings/
  dialer (no poisoning semantics); the only std-Mutex state is `log.rs`
  (CQ-W-03). Tokio mutexes are used exactly for the three documented
  single-flights across await (`refresh_lock`, `location_refresh`,
  `settings_lock`, `server.rs:170-183`) and the probe try-lock — intentional,
  commented, and not held by accident. The `inner` parking_lot guard is
  scoped in small blocks before every await in the audited handlers
  (e.g. `:686-694,1142-1157` — the latter carries an explicit non-Send
  comment).
- **Channels/tasks:** no unbounded production channels (test-only at
  `masque.rs:1430`); `watch` used for cancel (`engine.rs:638,1032`) and
  session-death (`dead_receiver`, `:1780`); MASQUE conn/keepalive tasks
  have stored abort handles (`masque.rs:214-215`); listener/TUN child tasks
  are `JoinSet`-owned and abort with their parent (`tun/mod.rs:1278`,
  socks5/httpproxy Drop patterns per REL-Checked-OK); atomics are uniformly
  `Relaxed` for single-word flags/counters with mutexes providing
  happens-before for paired data — no wrong-ordering defect found (the
  `blocked`+session composition is REL-W-08's race, cited there).
- **Cancel-safety in `select!`:** the two engine cancel races
  (`engine.rs:1324-1327,1345-1347`) drop only idempotent/order-tolerant
  futures (guarded pass fetch with its own retry, dial whose JoinSet race
  aborts on drop); REL-W-08 covers the *missing* races (TUN start/DNS),
  cited not refiled. DNS leader cancellation releasing waiters is tested
  (`dns.rs` test names in the run output).
- **HANDLE/FFI discipline at audited sites:** `InstanceGuard` Drop-close
  (`win32.rs:181-187`), snapshot close (`server.rs:1944`), 4 `CloseHandle`
  sites each in `process_bypass.rs`/`server.rs` matching their opens,
  `FreeMibTable` after row copies (`netcfg.rs:194,1230`), sound
  `noop_waker` (`tun/mod.rs:1115-1129`, Pending→error at `:1108`), zero
  `transmute`, zero hand-written `Send`/`Sync` impls.
- **DestPins lock discipline** is exemplary and worth copying:
  `routes.lock()` is released before `add_host_route` (50–150 ms under AV)
  with the race resolved outside the lock (`tun/mod.rs:1199-1227`).
- **Release pipeline strengths:** mandatory signing unless explicit
  `-AllowUnsigned` with a loud warning (`build-release.ps1:86-92`);
  certificate password imported instead of passed on signtool's command
  line, cert removed from the store in `finally` (`:71-81`); version-sync
  hard fail (`:27-35`); SHA256SUMS over only this release's files, UTF-8
  no-BOM (`:130-146`); CI verifies both signatures with
  `signtool verify /pa` (`ci.yml:161-174`), decodes secrets only into
  `RUNNER_TEMP` in the tag-gated job (`:148-157`), and the Windows release
  job is correctly tag-gated and `needs` rust+web+smoke+audit (`:131-135`).
- **CI coverage on PR/push:** `cargo fmt --check`, `clippy --workspace
  --all-targets -D warnings`, `cargo test --locked --workspace` (Windows),
  node regressions (Ubuntu), Android cross-compile+clippy+Java, headless
  smoke, and a dedicated `cargo audit` job (`ci.yml:8-129`) — the PR gate
  is stronger than CQ-W-08's smoke-depth criticism suggests; the gap is
  assertion depth inside the smoke/installer checks, not missing jobs.
- **Build scripts:** `apps/windows/build.rs` fails release builds without
  rc.exe instead of shipping a resource-less exe (`:26-34`);
  `tod-api/build.rs` `rerun-if-changed=../../ui` fixes the stale-embed
  class (comment `:3-6` documents the actual bug it prevents).
- **License of the lockfile:** `Cargo.lock` is committed and CI uses
  `--locked` throughout; load-bearing versions inventoried above show no
  pre-1.0 xxhash-grade surprises beyond the known structural ones
  (`ipstack 1.0.1` ceiling is SPD-W-03's, `tun 0.7.22` is the Wintun
  binding). No dependency was flagged as known-vulnerable from offline
  reading — `cargo audit` was not run locally (network); CI's audit job
  is the authority.

## Cross-references (one line each, outside this lens)

- **REL-W-01/02/08/09** (pinning, network-available, cancel races, connect
  deadline): CQ-W-02 is why none has a regression test; fixes should land
  with the seam tests.
- **REL-W-16 / PLT-W-01 / PLT-W-16**: quit-timeout and uninstall
  stranded-state — CQ-W-03/10 (abort profile) is the amplifier; the
  installer `Sleep(1000)` in `Todnet.iss:78` matches CQ-W-08's gate gap.
- **REL-W-10**: renewal `Retry-After` ignored and generic rebuild error —
  CQ-W-05 (typed errors) is the mechanism that would carry the real reason
  to status/UI.
- **SEC-W-01/02**: token exposure and headless recovery races — CQ-W-08's
  smoke-script backup gap is the same root in test clothing.
- **SEC-W-10**: logout retains secrets vs CQ-W-01's sign-in fails to
  persist — the two halves of credential-lifecycle correctness.
- **RES-W-02/03**: 1 Hz poll payload and log flush cost — CQ-W-04 (blocking
  saves under `inner`) is the lock-side face of the same handlers.
- **SPD-W-01** (promptness of the fix): `locations.json` persists
  `latency_ms` — a CQ-W-16-class "snapshot vs source of truth" repetition.
- **PLT-W-15/16**: WebView2 check divergence and silent downgrade —
  CQ-W-13 (version/release engineering) covers the script side.
- **UX-W-01/02/04**: invisible `st.error`, raw toasts, phase-less
  connecting — CQ-W-05 (error typing) and CQ-W-14 (no DOM tests) are the
  enabling defects.
- **REL-A-01 / SEC-A-01**: `panic="abort"` process-death shapes on Android
  are the same profile line (`Cargo.toml:64`) — CQ-W-10's trade-off
  statement should be read on both platforms (14 owns the Android half).

## Open questions (need owner/device input — exact recipes)

1. **CQ-W-09 audit completion:** line-audit `httpproxy.rs` length
   accumulation (content-length/chunk paths) for wrap-before-check; decide
   the `overflow-checks` profile stance and record it in a comment at
   `Cargo.toml:59`. Until then the Low rating stands on spot-checks only.
2. **CQ-W-15 corners:** empty-plaintext DPAPI round-trip test (does
   `CryptProtectData` on empty input return null `pbData`?); read the
   allocation-size derivation at `win32.rs:416,714` against
   `RegQueryValueExW` size semantics on a test build.
3. **CQ-W-07 update intent:** is manual GitHub-Releases-only updating the
   permanent policy (then the S-effort docs/link fix suffices), or is an
   in-app update check on the roadmap? Product decision; the code today
   supports only the former.
4. **CQ-W-13 MSRV:** what Rust version floor will the project support?
   `rust-toolchain.toml` tracks `stable` and no crate declares
   `rust-version`; CI and local builds can diverge silently.
5. **Artifact retention:** `ci.yml:188-197` sets no `retention-days` on
   `upload-artifact@v4` (platform default applies — not verified offline:
   90 days by GitHub's documented default). The GitHub Release is the
   permanent copy; confirm that is sufficient for the signed artifacts.
6. **CQ-W-06 live-OS tests in the release job:** the tag-gated Windows
   release job does not re-run `cargo test` (it `needs` the PR-shaped
   `rust` job, `ci.yml:135`) — confirm that is intended, since the release
   binary is built from the tag ref, not the PR head.
7. **Snapshot-lie class (SPD-W-01 echo):** should `locations.json` strip
   `latency_ms` on save (SPD-W-01 fix d)? CQ-W-16 notes three files now
   carry a "snapshot vs source" divergence; one policy ("persisted files
   never carry volatile measurements") would close the class.

*End of report 13. All line references verified against the working tree
this review. Counts are labelled grep/test outputs from this review;
nothing above invents a number. CQ-A (14) owns the Android half of every
shared-code item above.*
