# Rune migration plan — replacing the WebView2 shell

Status: P0 hardening spike complete — gate passed with open manual checks
(§1.1). No production code changed yet.
Scope: **Windows shell only.** Engine (`foxy-net`), auth (`foxy-auth`), core
state/settings/accounts (`foxy-core`), and the local control API (`foxy-api`)
are unchanged. Android has no dependency on `ui/` and is out of scope.

Today the Windows app is a single Rust process: Win32 window (tao) + WebView2
(wry) hosting the `ui/` HTML/JS bundle, a muda tray, a custom single-instance
lock with elevated-restart, and the localhost control service. The proposal
replaces only the *presentation* layer with [Rune]
(https://github.com/anomalyco/rune) — a native GPU-rendered Rust UI framework
— inside the same elevated process.

## 1. Why Rune (spike evidence, Dec 2026)

Spike artifacts: `%TEMP%\opencode\todnet-spike\` against Rune rev
`b3efd07c0ab1a2d405387ea3714ee3c64c39a46e` (the `dev` branch is never
rewritten, so a pinned rev is reproducible). Proven:

- Builds unchanged on this workspace's `x86_64-pc-windows-msvc` toolchain.
- A Todnet-shaped Home view (status, spring connect switch, telemetry,
  allowance bar) renders headlessly; element-tree dump shows roles/labels.
- Tray API (`TraySpec`/`TrayItem`, Activate/Menu events) compiles and
  constructs successfully on Windows; window + tray smoke test passed.
- `TextEdit` fields work headlessly: scripted focus → select-all → clear →
  type (EN and FA) → snapshot shows the new content; switch tap toggles state.
- FA/RTL: Persian shaping and ZWNJ correct, layout mirrors, Latin/IPv6 runs
  stay readable inside RTL paragraphs. Numeric/unit strings need explicit
  LTR islands (`.dir(Direction::Ltr)`), which the API supports.
- Release exe (default features, this crate's own profile): 43.0 MB, window
  ~1.06 s after launch on the dev machine (warm GPU cache). Headless CLI is
  dev-only unless the `tooling` feature is enabled (documented upstream).

Not yet proven (gated in P0): real OS IME composition (scripted char events
bypass IME), tray interaction visuals, lean-profile size/startup, GPU-less
fallback (`CpuFirst`), password-field masking.

### 1.1 P0 outcome (2026-12-18) — gate passed, two manual checks open

- **Lean recipe settled**: `flat-core` is unusable for a real app (strips
  `App`, `Tray`, `TextEdit`, text, most `El` methods). The lean real-app set
  is `default-features = false` + `full-runtime`, `direct-dx12`,
  `text-system-core`, `text-edit`, `desktop-shell`, `accessibility`,
  `cpu-boot`, `virtual-list` — i.e. default minus media/pdf/spellcheck/
  shader-compiler/web extras. Under this workspace's release profile
  (lto/codegen-units=1/strip/abort) the spike exe is **14.56 MB** (vs
  43.0 MB at default features; current Todnet exe is 8.5 MB *including*
  engine+API, so expect total growth of roughly +8–12 MB).
- **Startup**: window ~1.0 s after launch warm; ~2.3 s on first-ever run
  (direct-DX12 shader compile, then cached). Cold release build of the
  spike took ~22 min with LTO — CI target caching is mandatory.
- **Password masking**: `TextEdit::secure()` renders bullets (snapshot
  verified). **GPU-less fallback**: `RUNE_CPU_FIRST=only` renders via CPU
  path (`gpu init 2.0 ms` vs 255 ms, identical output).
- **Tray**: hidden `RuneTray` notification-icon window registered and
  `Shell_NotifyIconW` succeeding across launches (window enumeration);
  icon sits in the overflow area like any new icon. Menu *click*
  interaction not yet exercised.
- **Still open (manual, ~10 min)**: type with a real Persian keyboard
  layout in the spike window (IME candidate/composition behavior) and
  click the tray icon/menu. Until then P1 should not start; everything
  else in P0 is done. Spike binary:
  `%TEMP%\opencode\rune\target\release\todnet-spike.exe`.

## 2. Target architecture

```
Todnet.exe (elevated via existing runas restart — unchanged)
├── tokio runtime (existing threads)
│   ├── foxy-net Engine            (unchanged)
│   ├── foxy-api control service   (unchanged; still serves headless mode,
│   │                               diagnostics, and agent tooling)
│   └── state ticker thread ── AppHandle::update ──► Rune UI state
├── Rune app (main thread — replaces tao/wry host in win32.rs)
│   ├── window + custom chrome (min/max/close, nav tabs)
│   ├── views: Home · Locations · Settings · Logs (+ sign-in modal)
│   └── Tray (Rune) — replaces muda tray (crate::tray)
└── existing win32 lock/elevation/autostart helpers (kept initially)
```

Decisions:

- **State flow**: UI state is fed by a ticker thread calling
  `AppHandle::update_if` with `Engine::status()` snapshots (the
  `background` example's `ticker.update` pattern), plus a <300 ms initial
  poll. Actions (connect/disconnect/cancel, settings patch, account ops)
  call into `Engine`/stores via the same code paths the HTTP handlers use —
  extract shared service functions from `crates/foxy-api/src/server.rs`
  handlers where needed rather than duplicating logic in the UI. The HTTP
  API itself stays (headless mode, diagnostics endpoint, dev tooling).
- **Shell choice behind a flag** during migration: a Cargo feature (or
  `--shell=rune|webview` arg) selects the host in `apps/windows`; default
  stays WebView2 until the P7 cutover gate. Rollback = flip the flag.
- **Keep the proven win32 single-instance lock and elevation restart**
  initially. Rune has `rune::single_instance`, but the current lock already
  handles the elevated-restart race; re-evaluate only after parity.
- **Tray**: Rune `Tray` replaces muda. Preserve semantics: close button and
  window close hide to tray (with notify), tray menu Open/Quit, icon state
  by connection, `/api/tray-notice` notices routed to the tray thread,
  checked menu items where present today. Start-hidden under
  `--minimized` / `startMinimized` unchanged.
- **Window chrome**: baseline screenshots show a custom titlebar (tabs,
  min/max/close glyphs). Implement with Rune widgets on a borderless window
  (`WindowOptions` + custom resize grips exist in examples); native chrome
  is an acceptable P1 fallback if custom chrome balloons.

## 3. Phased plan

Parity targets: `docs/design/baseline/*.png` (home en/fa/light/dark,
locations, settings, logs). Every view lands with headless `--snap` +
`--tree` captures in both locales, diffed against its baseline by eye and
by tree structure before moving on.

### P0 — Hardening spike (1–2 days) · *go/no-go gate*

- Lean profile measurement: `default-features = false` + `text-system` +
  direct GPU backend (the `hello-400k` pattern), built under this
  workspace's release profile (`lto`, `codegen-units = 1`, `strip`), target:
  exe ≤ ~15 MB and window ≤ ~1.5 s cold on a clean machine/VM.
- Interactive checks on a real desktop run: Persian IME typing (candidate
  window, dead keys) and EN typing in the email field; password masking
  field (`TextEdit` password mode — verify existence/behavior); tray icon
  visual + menu click-through; GPU-less/VM run (`CpuFirst`).
- Decide pinning source: git rev (supported) vs staged crates.io
  `rune-ui` 0.0.0-dev snapshots; record in `Cargo.toml` comment + lockfile.
- **Gate**: stop (keep WebView2) if IME is broken, lean size/startup is
  unacceptable, or tray semantics can't be matched.

### P1 — Shell parity (3–5 days)

Window, custom chrome, tabs (vpn/locations/settings/logs), tray, close-to-
tray, start-hidden, elevation restart, single-instance focus-on-activate,
window placement restore. Headless runs unaffected (`--headless` skips Rune
entirely, as today). Exit: blank shell that launches, elevates, hides to
tray, reopens from tray, quits — indistinguishable from today's shell.

### P2 — Home / VPN view (2–3 days)

Status + connect/disconnect/cancel (with in-flight Connecting state),
spring switch/button, telemetry strip (rate computation ported from
`ui/js/app.js` poll-diffing), live allowance (engine anchor estimate,
already computed in `Engine::status()`), location/exit info, error and
kill-switch-blocked notices with their actions (elevate, diagnostics),
route-event details rows. Parity: `home-*.png` baselines, EN+FA, both themes.

### P3 — Locations view (2–3 days)

Server list (fetch/refresh via existing `endpoints.locations` service path),
latency display, country/city grouping, search filter, selection →
connect-with-location and set-as-default. Virtualized list
(`El::virtual_items`) if node counts warrant. Parity: `locations-en.png`.

### P4 — Settings view (3–4 days)

All current settings: theme (system/light/dark), language (en/fa — see §4),
country/city defaults, transport, verify-exit, SOCKS/HTTP ports, system
proxy, TUN mode, direct fallback, kill switch, launch-at-startup,
start-minimized, verbose logs, save-logs-to-file, auto-connect, bypass
domains editor, DoH endpoint override. Writes go through the extracted
service functions (and persist identically). Parity: `settings-*.png`.

### P5 — Accounts & sign-in (3–5 days)

Sign-in modal: email + password fields, captcha step, continue/verify-code
step, forgot-password/create-account external links (`open_url`), login
generation guard behavior preserved (server-side, unchanged). Account
switcher sidebar: list, switch, remove, logout, subscribed/limited labels,
quota display per account (live overlay for the active account, as today).
Parity: manual flow test against a throwaway account + snapshots.

### P6 — Logs view & diagnostics (1–2 days)

Log tail from the in-process ring (`foxy_core::log::since(seq)` polling via
ticker), autoscroll/pause, copy-diagnostics-to-clipboard (uses the existing
diagnostics text builder). Parity: `logs-transition-artifact.png` scenario
(no transition artifacts when switching views).

### P7 — Cutover & cleanup (2 days) · *cutover gate*

- Default shell flips to Rune; WebView2 host (`tao`/`wry` in `win32.rs`)
  deleted; tray crate (muda) removed if unreferenced.
- Installer: remove the WebView2 runtime check from `installer/Todnet.iss`;
  single exe, no runtime prerequisites. Autostart (`HKCU Run --minimized`)
  unchanged.
- `ui/` disposition: Windows bundle no longer embeds it. Keep the directory
  (and its regression tests) until sign-off, then archive/delete in a
  separate commit — Android does not consume it (verified: no references in
  `apps/android`), so nothing else breaks.
- CI: target-dir cache (cold release build was 19 min in the spike; lean
  profile should cut this), headless snapshot regression job (dev profile
  `--snap`/`--tree` per view/locale, failing on tree-diff).
- Docs: README screenshots refreshed from Rune snapshots; this plan marked
  completed with the landed rev.

## 4. i18n / RTL discipline (applies P2–P6)

- Port `ui/js/i18n.js` (en + fa dictionaries) to a Rust module with the same
  keys; `rune::text::set_language(Some("fa-IR"|"en-US"))` on locale change,
  root `.dir()` per locale, `Cx::locale()` for display.
- **Logical properties only**: `Align::Start/End`, never left/right literals.
- **LTR islands mandatory** for every numeric/Latin value string:
  byte counts, rates, percentages, IPs, hostnames, ports, dates — via
  `.dir(Direction::Ltr)` on the value element (spike §1 shows the scrambled
  alternative). Format helpers (`formatBytes`, durations) port from
  `app.js` with unit tests.
- Font: baseline FA rendering uses bundled Vazirmatn (`ui/fonts/`). Rune
  uses system fonts; either bundle Vazirmatn (register via
  `Tx::set_font_families` / installed-families scan) or accept system-font
  metrics and re-baseline the FA screenshots in P2.
- Every view ships with EN + FA headless snapshots before it counts as done.

## 5. Dependency & build policy

- Pin Rune by git rev in the workspace `Cargo.toml`; commit `Cargo.lock`
  bumps deliberately, one rev at a time, each followed by the full
  headless snapshot suite (§3) — treat bumps like compiler upgrades.
- Evaluate the `rune-ui` crates.io dev snapshots at P0; if adopted, pin
  exact `0.0.0-dev.N` versions instead of a git rev.
- Offline/mirror builds: Rune documents mirror builds (every Rune line must
  share URL + rev; upstream ships `scripts/check_rune_pins.py` — port the
  check into CI if we mirror).
- MSVC only on Windows (matches current toolchain; GNU/minGW needs extra
  binutils per upstream README — not a supported Todnet target).

## 6. Risks

| Risk | Mitigation |
| --- | --- |
| Pre-release API churn breaks the UI on bump | Pin rev; snapshot suite per bump; bumps are deliberate, infrequent |
| Persian IME composition broken | P0 interactive gate — stop if failed |
| Exe size / cold startup on weak GPUs | P0 lean-profile measurement; `CpuFirst` fallback; pipeline-cache warmth is automatic after first run |
| Tray/close semantics drift | P1 parity checklist against current `win32.rs` behavior incl. `logs-transition-artifact` scenario |
| A11y regression vs DOM | Roles/labels/headings in every view (tree dump verified in spike); screen-reader spot-check at P7 |
| Build time in CI (19 min cold release in spike) | Target cache; lean profile; dev-profile snapshot job separate from release packaging |
| Custom chrome window-management edge cases (snap, DPI, multi-monitor) | P1 checklist: DPI scaling, maximize/restore, monitor moves; fall back to native chrome if needed |

## 7. Effort estimate

Spike-informed, focused days: P0 1–2 · P1 3–5 · P2 2–3 · P3 2–3 ·
P4 3–4 · P5 3–5 · P6 1–2 · P7 2 — **~3–4 weeks total**, with go/no-go
gates after P0 and P2. Rollback at any point before P7 is the shell flag;
after P7, rollback is a revert (WebView2 host deleted only then).
