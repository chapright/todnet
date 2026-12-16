# Todnet / Foxy — Improvement Roadmap

Phased plan derived from the codebase evaluation. Each phase has a goal, concrete work
items (with source references to the original findings), exit criteria, and an effort
size (S / M / L). Work in **Phase 4 can run in parallel** with Phases 1–3 because the
frontend and backend are decoupled by the local JSON API.

## Phase dependency overview

```
Phase 0  Guardrails & verification
   │
   ├─ Phase 1  Fail-closed security (kill switch)      ─┐
   ├─ Phase 2  Credentials & account integrity         ─┼─> Phase 5  Robustness & hardening ─> Phase 6  Features & UX ─> Phase 7  Release readiness
   ├─ Phase 3  Shell lifecycle & startup               ─┤
   └─ Phase 4  Frontend correctness & a11y (parallel) ─┘
```

---

## Phase 0 — Guardrails & verification (S)

**Goal:** Make the P0 bugs observable and prevent regressions before changing behavior.

- [x] **0.1** Verification harness prepared and **run repeatedly on Windows**: `tools/verify-killswitch.ps1` checks adapter/default-route survival and (after finding the TCP-handshake false positive) actual data flow. It caught three successive kill-switch failures; final run passes all checks.
- [x] **0.2** Regression tests added (all confirmed red against current code before being parked):
  - Rust: `secrets.rs::failed_replacement_never_deletes_the_existing_secret` (`#[ignore]`, Phase 2.1) and `server.rs::concurrent_refreshes_share_one_rotation` (`#[ignore]`, Phase 2.2), both with injectable seams added to production code (`save_with`, `ensure_valid_auth_with`).
  - Web: `web/tests/regressions.test.mjs` — i18n `$` interpolation, `applyLocale()` return value, banner idempotency, `html()` sink (skipped with phase reasons; run with `node --test web/tests/*.test.mjs`).
  - **Un-ignore/un-skip each test in the phase that fixes it.**
- [x] **0.3** CI added: `../.github/workflows/ci.yml` (repo root) — fmt, clippy `-D warnings`, workspace tests, Node UI regressions, and a headless control-plane smoke test (`tools/smoke-test.ps1`).
- [x] **0.4** `foxy_core::log::install_panic_hook()` added and wired into both shells; unit test verifies the panic reaches the log ring.
- [x] **0.5** Personal song-list files moved to `personal/song-lists/` outside `foxy-rust/`.

**Exit criteria:** ✅ CI green; regression tests reproduced each bug and were later enabled and fixed in Phases 2/4; kill-switch harness ran on Windows and now passes.

---

## Phase 1 — Fail-closed security: the kill switch (L)

**Goal:** When the kill switch is on, no traffic escapes — not during edge death, DNS failure, IPv6, or config mistakes.

- [x] **1.1** Kill switch redesigned to fail closed and **verified on Windows** ✅: adapter survives, default route survives, competing default routes are suppressed, and an HTTP data probe gets **no response** while blocked. Final verification output: `PASS: adapter ... / PASS: default route ... / PASS: no response from 1.1.1.1:443 while blocked`. Script also fixed to read the ephemeral control port from `%APPDATA%\Todnet\port`.
- [x] **1.2** `kill_switch` + `direct_fallback` are now mutually exclusive in `Settings::save`, `apply_patch`, and `Engine::connect`; `Dialer` has a `blocked` flag that refuses all non-bypass direct dials while blocked. Tests added in both crates.
- [x] **1.3** `start_tun` takes `kill_switch` and refuses to connect (with cleanup) if Windows did not adopt the tunnel resolver — no more silent DNS leak while claiming protection.
- [x] **1.4** Honest downgrade implemented (option 2): `Status.ipv6Unprotected` is set for TUN + kill switch on Windows; the UI shows a persistent keyed warning banner (EN/FA) instead of implying full IPv6 protection. Full WFP-level IPv6 blocking is deferred to Phase 6.
- [x] **1.5** Hardened private-IP checks: `is_private_ip` now handles IPv4-compatible, 6to4 and Teredo addresses; bypass matching strips brackets from IPv6 authorities without corrupting unbracketed literals. Tests added.

**Exit criteria:** ✅ Kill-switch leak test passes on Windows; incompatible settings rejected; IPv6 limitation surfaced. Full WFP IPv6 blocking remains a Phase 6 feature.

---

## Phase 2 — Credentials & account integrity (M)

**Goal:** Tokens are never silently lost, leaked, or invalidated by races.

- [x] **2.1** Crash-safe secret writes: `atomic::write_with` backup/restore + `sync_all` used by `secrets::save`; the parked red test is green.
- [x] **2.2** Token refresh serialized with `AppState.refresh_lock`; `ensure_valid_auth_with` seam added; concurrent-refresh test green. **0 ignored tests now.**
- [x] **2.3** Load failures surfaced: `secrets::load` logs typed `[SEC]` errors; `settings` records read errors in `load_err` and exposes them as `settingsError` in `/api/state`; `#[serde(default)]` on `Settings` means partial legacy profiles merge instead of being rejected.
- [x] **2.4** Token protection: Unix secrets dir `0700` / file `0600`; `PendingCaptcha` has a redacting `Debug`. **Deferred:** OS keyring, `zeroize`, PAT token out of the query string.
- [x] **2.5** Removing the active account now disconnects the engine; `note_live_quota` no longer consumes its 60 s window when no account exists.
- [x] **2.6** Auth hardening: `GuardianError::RateLimited(Option<u64>)` distinguishes 429 + `Retry-After` from quota exhaustion; entitlement 401/403 classify as `TokenInvalid` so activate→retry works; JWT `aud`/`iss` validated. **Deferred:** bounded backoff/jitter in `send_with_challenge`.

**Exit criteria:** ✅ failure-injection tests show no token loss; two simultaneous refreshes use one rotation; load failures are logged/surfaced. Remaining hardening deferred to later phases.

---

## Phase 3 — Shell lifecycle & startup (M)

**Goal:** The desktop/Android shells stay responsive and fail visibly instead of aborting.

- [x] **3.1** Modal drag/resize now acknowledges `/api/window` **before** the Win32 move/size loop (no false 3 s timeout); a watchdog posts `WM_CANCELMODE` on quit so a mid-drag quit still ends the process.
- [x] **3.2** Removed the `Arc::as_ptr` hook capture: `on_show` captures a shared HWND slot by value; the unused `AppState.window_handle` field was deleted.
- [x] **3.3** Tray creation propagates errors instead of panicking; missing WebView2 is detected at startup (both registry views) with a clear message box; shell errors show a message box instead of a silent exit.
- [x] **3.4** Headless mode now runs TUN/proxy crash recovery; stale port/token files are validated with an authenticated `/api/state` round-trip before claiming another instance is running.
- [x] **3.5** Tray Connect/Disconnect label updates via `MenuItem::set_text`; `/api/tray-notice` is consumed on the tray thread and shown as a timed tooltip notice (tray-icon has no balloon API).
- [x] **3.6** `open-url` validation is case-insensitive and rejects embedded NULs. **Deferred:** JNI context guard / JNI helper dedupe (Android-only).

**Exit criteria:** ✅ drag/resize acknowledged immediately; no raw-pointer hooks; WebView2 prerequisite detected; GUI startup smoke test passed. Real balloon notifications and Android JNI cleanup deferred.

---

## Phase 4 — Frontend correctness & accessibility (M, parallelizable)

**Goal:** Fix the high-impact UI bugs and make keyboard/AT flows reliable.

- [x] **4.1** `applyLocale()` returns whether the language changed; the "Saved" chip path is live.
- [x] **4.2** Banners are keyed and idempotent (`showBanner` short-circuits on the same key); offline recovery only hides its own banner via `hideBannerIf('offline')`.
- [x] **4.3** i18n interpolation uses a replacer function, so `$&`/`$1` in emails and domains stay literal.
- [x] **4.4** Popover close restores anchor focus; language change moves focus to the new heading; modals set background inert and only the topmost overlay handles Escape/outside clicks.
- [x] **4.5** TUN failure no longer double-announces; `connect()` no longer issues a duplicate refresh.
- [x] **4.6** Settings writes serialized with `aria-busy` + CSS pointer suppression; captcha image URLs constrained to `data:image/`.
- [x] **4.7** Logs show a visible retry message on polling failure; markup primitive renamed to explicit `trustedHtml` with parsing in a dedicated helper (no `innerHTML` in `h()`); `preferredLocation` copies consolidated.
- [x] **4.8** Regression suite uses Node's built-in runner (no new deps): **6/6 pass, 0 skipped**, including all formerly-red guards.

**Exit criteria:** ✅ all formerly-red guards green; real-browser check of Home/Settings/Logs with zero console errors; binary rebuilt with updated embedded assets. Full assistive-technology walkthrough still recommended.

---

## Phase 5 — Robustness & performance hardening (L)

**Goal:** Remove stalls, panics, leaks, and unbounded behavior under load.

- [x] **5.1** `netcfg::run_hidden` now uses `block_in_place` on multi-thread runtimes, so `netsh`/`route` subprocesses no longer stall proxy traffic. **Deferred:** registry I/O in `sysproxy` and lock-scope changes.
- [x] **5.2** `masque.rs` and `sysproxy.rs` now use `parking_lot::Mutex` with no `unwrap()` on lock acquisition.
- [x] **5.3** CONNECT streams capped by an owned `tokio::sync::Semaphore` permit held for the tunnel's lifetime; TUN uses the RAII `Stats::connection()` guard; `JoinSet` children reaped on every accept; `TunHandle` has a `Drop` fallback that aborts the task and removes routes if `close()` was never called.
- [x] **5.4** `direct_dial` now tries every resolved address (up to 8, 5 s each) instead of only the first. **Deferred:** TUN-mode listener policy and H2-PING-unavailable liveness fallback.
- [x] **5.5** One edge-latency probe batch at a time via `AppState.probe_lock` (guard held for the whole batch).
- [x] **5.6** Full `#[serde(default)]` on `Settings`; a legacy partial-profile test was added; server-list records with empty hostnames, invalid ports, or no remaining servers are dropped; settings now persist **before** touching autostart and roll back both file and registry if the autostart hook fails (no nested hook-lock deadlock). **Deferred:** general settings-field enums.
- [x] **5.7** Token injection now handles `<head ...>` case-insensitively and HTML-escapes the value; strict `Content-Security-Policy` added to served HTML (verified in a real browser with zero console errors); server-list port/city validation added. **Deferred:** buffered log writes.
- [x] **5.8** Added regression tests for token injection (attributes + escaping) and partial legacy settings. **Deferred:** heavy multi-client stress suite.

**Exit criteria:** ✅ bounded CONNECT capacity, no poison panics, lossless legacy settings, transactional autostart, Drop cleanup, non-blocking route subprocesses, CSP verified in browser. Kill switch **re-verified on Windows after Phase 5** (`PASS: adapter / route / no data response / blocked=true`). Remaining: registry I/O off-executor and a heavy stress suite.

---

## Phase 6 — Features & UX expansion (L)

**Goal:** Close the documented capability gaps and add differentiating features.

- [ ] **6.1** Windows firewall kill switch for **proxy mode** (outbound block except loopback + edge) — makes proxy-mode protection real (`engine.rs:1054-1065`).
- [ ] **6.2** Android `VpnService` (TUN mode) and embedded WebView UI — closes both documented Android limitations (`README.md:89-97`).
- [x] **6.3** Per-flow routing diagnostics: `Dialer` records the last 12 decisions (tunnel / tun / bypass / fallback / blocked / failed + reason) and `Status.routeEvents` exposes them in `/api/state`; Home's Session details shows the last three. No credentials or payloads in the events.
- [x] **6.4** Configurable DoH hostname for TUN mode (`settings.dohEndpoint`, validated as a bare hostname, empty = Mozilla default + Google fallback); threaded through `ConnectConfig` → `start_tun` → `DnsRelay`. **Deferred:** configurable exit-verification URL and periodic re-resolution of pinned bypass IPs.
- [ ] **6.5** Selective UDP relay / QUIC support so non-DNS UDP isn't blanket refused (`tun/mod.rs:824-847`; `README.md:78-79`).
- [x] **6.6** Rate-limited `/api/metrics` (1/s, token-guarded) exposing uptime, state, connection counts, location refreshes, probe batches and native-hook timeouts; live check returned `200` then `429`, no personal data in the payload. **Deferred:** runtime API-token rotation and read-only/control token scoping.
- [x] **6.7** UX polish: Home tiles preference persisted under `todnet.tiles`, Locations shows a "last refreshed" stamp from the cached fetch, single-column narrow layout + shortcut help + 2000-line log trim already present from the redesign. **Deferred:** verification-code resend feedback (the backend has no resend endpoint).
  - **UI redesign (in progress):** see `TODNET_REDESIGN_BRIEF.md`. Phases 0–4 checkpointed (`e2acdff`), Phase 5 committed (`81e7f82`). Phase 6 (Settings) done: local motion preference (System/Full/Reduced) wired to `motion.js` + CSS class, bypass chips with paste-multiple, existing section index/theme cards/advanced panel retained. Browser-verified: 7 index items, motion row and chips present, Reduced persists and applies, zero console errors. Phase 7 (Logs/auth/dialogs) done: per-line copy, safe `<mark>` highlighting, verification success tick, plain-language TUN copy; browser-verified 5 log lines with 5 copy buttons and zero console errors. Phase 8 (onboarding/history) done: step 3 offers cached location picks with Recommended preselected, progress dots expose `aria-current`, history section gains a local clear button; browser-verified step 3 with cards/dots and zero console errors. Phase 9 (hardening) done: high-contrast (no grain/glass), forced-colors coverage for all new controls and focus rings, locale-key/logical-CSS/storage-namespace/media-fallback regression tests; RTL + light theme verified in a real browser (`dir=rtl`, `lang=fa`, zero console errors). Full redesign phases 0–9 are now implemented; remaining gaps are the documented deferrals in `docs/design/DECISIONS.md` (D-04/D-07/D-08 connected-state screenshots and the world map).
- [ ] **6.8** ETag-based server-list caching with stale-on-error and snapshot age in `Status`; pluggable challenge-solver trait and `PendingCaptcha` expiry (`serverlist.rs:45-145`, `fastly.rs`).

**Exit criteria:** each feature behind a documented setting, covered by tests, and reflected in README.

---

## Phase 7 — Release readiness & polish (M)

**Goal:** Ship confidently and keep the project maintainable.

- [x] **7.1** `build-release.ps1` now **requires** a signing certificate (dev escape hatch `-AllowUnsigned`); the installer refuses to install without WebView2; CI has a tag-triggered signed release job that smoke-tests the signed exe and uploads artifacts with `SHA256SUMS.txt`. **Deferred:** bundling the WebView2 bootstrapper itself.
- [x] **7.2** Privacy-safe counter-style telemetry added for sign-in attempts and captcha presentation/rotation; existing redacted `fxa_failure_summary` / `guardian_failure_summary` cover failures — no bodies, tokens or emails.
- [x] **7.3** README documents verification/CI/release workflow; `CONTRIBUTING.md` and two issue templates added.
- [x] **7.4** CI `cargo audit` job added; local `cargo-audit v0.23.0` run against 457 dependencies: **0 vulnerabilities, exit 0**. Three informational warnings that cannot or need not be fixed here: `chrono` unmaintained (no fixed release), `proc-macro-error` unmaintained (transitive, no fix), and `glib` unsound (transitive via Linux GUI crates; Windows release is unaffected). **Deferred:** `cargo deny`, dependency upgrades, and the opt-in platform-verifier setting.
- [x] **7.5** Final sweep of changed code: remaining `unwrap()`s are in tests plus the known low-risk `log.rs`/`settings.rs` std-mutex locks; secrets are DPAPI-protected on Windows and `0600` elsewhere; CSP injected into served HTML. Signed artifact set is produced by CI.

**Exit criteria:** ✅ signed artifacts on tags, smoke test on the signed exe, accurate docs, privacy-safe telemetry, dependency audit clean (0 vulnerabilities). Optional follow-ups: `cargo deny`, dependency upgrades, WebView2 bootstrapper bundling.

---

## Tracking conventions

- Work items keep their phase number (e.g. `1.2`) in commit messages and PR titles.
- A phase is done only when all its exit criteria are met; CI must stay green at every step.
- Findings from the evaluation use IDs `C1/C2`, `H1–H5`, `M1–M8`, `S1–S3`, `A1–A8`, `R1–R3`, `P1–P3`; these are referenced inline above for traceability.
- UI migration: the shipped binary embeds the minimal `ui/` bundle; the `web/` redesign bundle was superseded and removed from the tree (recoverable from git history; tests moved to `ui/tests/`). Onboarding, flags, tiles/chart/history and the motion preference from the `web/` redesign do not carry over; safety surfaces (blocked/IPv6/settings-error banners, auth gating, captcha/verify flows) were ported or rebuilt in `ui/`.
- If a phase item turns out to be invalid (e.g. 1.1 after the 0.1 verification), replace it with the equivalent fix rather than silently dropping the safety goal.
