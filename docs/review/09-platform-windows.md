# Todnet — Platform Integration Review 09 (Windows lens)

**Scope:** how Todnet integrates with the Windows OS itself — WinINET system
proxy state, Wintun adapter / route / NRPT / DNS state and their teardown and
crash restoration, conflicts with other VPNs/proxies and corporate policy,
tray and window shell behaviour, autostart, elevation, OS session/power
events, the Inno Setup installer and WebView2 dependency. Platform
correctness and user-visible OS behaviour only. Deep reliability state
machines are 01's (REL-W), speed 03's (SPD-W), resources 05's (RES-W),
security 07's (SEC-W); those IDs are cross-referenced, not re-argued.
Builds on `00-architecture-map.md` … `08-security-android.md`; every line
reference below was verified against the working tree this review (HEAD
`895f6d0`, workspace 1.3.17, dirty tree as in 00 §Scope). Review-only: the
only write is this report. Nothing was installed, uninstalled, connected, or
changed in the registry/routes/proxy; installer analysis is from reading
`Todnet.iss` + `build-release.ps1` + CI only — findings that need a real
Windows test box say so and give the recipe instead of a number.

**Files reviewed (full or targeted reads as noted):**
`apps/windows/src/main.rs` (full), `win32.rs` (full: lifecycle subclass,
single-instance, elevation, WebView2 check, autostart, DPI, window cmds,
geometry, event loop, tray wiring), `tray.rs` (full), `icons.rs` (full),
`apps/windows/{build.rs,Cargo.toml}`, `installer/Todnet.iss` (full),
`tools/build-release.ps1` (full), `tools/smoke-test.ps1` (full),
`.github/workflows/ci.yml` (signing + silent install/uninstall smoke,
`:155-187`); `crates/tod-net/src/sysproxy.rs` (full), `tun/mod.rs`
(adapter start/configure/close + kill-switch sections), `tun/netcfg.rs`
(routes, gateway selection, sinkhole, NRPT, recovery, pins);
`crates/tod-net/src/engine.rs` (network watcher `:736-755,2636-2700`,
system-proxy apply/restore call sites); `crates/tod-api/src/server.rs`
(`is_elevated` `:2572-2607`, `maybe_auto_connect` `:2609-2640`,
`handle_elevate` `:2295-2311`, autostart settings apply `:1653-1686`,
token-file writer `:2661-2682`); `crates/tod-core/src/{appdir,settings}.rs`
(data dir, defaults); `ui/js/app.js` (title-bar/drag/resize wiring
`:1934-2006`, elevation hints `:562-589,1105-1157`). Prior reports 00–08
read in full first.

**Skipped + reason:** `.ico`/flag/font binaries (decoded/size context only,
per 00); `wintun_amd64.dll` bytes (SEC-W owns the staging/hash audit; only
the create/load call sites were read); `Cargo.lock`; Android hosts except
where a shared-code contrast proves a Windows gap; `ui/app.css` and bulk of
`app.js` (UX expert); live dual-VPN / Explorer-restart / S3–S4 tests
(not attempted — recipes in Open questions; nothing below invents a
measurement).

**Measured (read-only this review):** greps over `apps/windows` = **0 hits**
for `TaskbarCreated`, `WTSRegisterSessionNotification`,
`WM_WTSSESSION_CHANGE`, `WM_SETTINGCHANGE`, `WM_DISPLAYCHANGE`,
`WM_DPICHANGED`, `WM_QUERYENDSESSION`, `WM_SYSCOMMAND`; **0 hits** in the
product tree for ACL-setting APIs (`SetNamedSecurityInfo`/DACL) and for
hosts-file writes (SEC-W-10's DACL point is theirs; for the platform lens
this means the `%ProgramData%\Todnet` staging relies entirely on inherited
NTFS ACLs — see Checked-OK caveat). `Todnet.iss` (97 lines, full read)
contains no `[UninstallRun]`, `[UninstallDelete]`, or uninstall code section
(the only "Uninstall" token is `UninstallDisplayIcon`, `:32`). No build or
test was run (host `cfg(windows)` GUI paths need an interactive desktop;
prior reports' green suites are not re-claimed here).

**Agreement with prior reports (not re-investigated):** REL-W-04/SEC-W-02
(second-instance/headless recovery races), REL-W-16 (quit-timeout recovery),
REL-W-19 (fixed 2 s elevation handover), REL-W-20 (headless has no
power-broadcast hook), SEC-W-01 (token via `GET /`), SEC-W-03/REL-W-05
(proxy-mode kill-switch fail-open), SEC-W-04 (elevation from a writable
path), RES-W-05 (500 ms traywatch), RES-W-06 (two WebView2 profiles). Where
this report adds a platform consequence to one of those shapes it says so
explicitly. Conversely, two older CODE_REVIEW claims are **now fixed and not
re-filed**: the tray does label Connecting/Cancel (`tray.rs:45-46`,
state tests `:228-267`), and the event loop is event-driven
(`ControlFlow::Wait`, `win32.rs:1175`) rather than 150 ms polling.

---

## Findings (by severity)

ID: PLT-W-01 | Platform: Windows | Severity: High
Evidence: `installer/Todnet.iss` full read (97 lines): no uninstall-time code
at all — no `CurUninstallStepChanged`, `[UninstallRun]`, or `[UninstallDelete]`
(grep: only hit is `UninstallDisplayIcon:32`). The only Run-key entry is
`HKCU … Run\Todnet … Flags: uninsdeletevalue; Tasks: autostart` (`:47-50`),
so a Run value later written by the app itself (`win32.rs:481-548`) is not
unconditionally removed. State that only the *running app* restores:
system proxy (`sysproxy.rs:254-302` restore; snapshot at
`%APPDATA%\Todnet\proxy-restore.json`), NRPT rule (`netcfg.rs:1334-1362`),
suppressed physical default routes (`killswitch-restore.json`,
`netcfg.rs:334-360`, restored only by `TunHandle::close`
`tun/mod.rs:369-390` or next-launch `recover_block_rules`
`netcfg.rs:1366-1392`), plus leftovers `%APPDATA%\Todnet\…`
(`appdir.rs:15-25`), `%LOCALAPPDATA%\Todnet\webview2` (`win32.rs:982-989`),
`%ProgramData%\Todnet\wintun.dll` (`tun/mod.rs:55-62`). `CloseApplications=yes`
(`Todnet.iss:31`) can close the locked exe, but Inno terminating the process
does not run engine disconnect — nothing in the uninstaller calls the app's
own `--quit`/recovery path (that hook exists only for *install*,
`Todnet.iss:67-81`, and only `Sleep(1000)`s after it).
Status: Confirmed (absence of uninstall handling); stranded-state consequence
Likely (depends on how Inno's CloseApplications terminates the app — needs
the test-box recipe below).
User impact: Uninstalling while proxy mode is connected can leave
`ProxyEnable=1` pointing at a dead `127.0.0.1:8080` with no app left to run
recovery; uninstalling while TUN/kill-switch blocked can leave the NRPT
catch-all (`TodnetDnsAll` → `198.18.0.2`) and/or missing physical default
routes — DNS or routing broken after uninstall until the user hand-fixes
Internet Settings / `netsh namespace` / `route print`. Even a clean
uninstall orphans the accounts/app.log/proxy-restore data and the staged
driver DLL. CI's silent-uninstall smoke asserts only that the exe is gone
(`ci.yml:185-187`), so none of this would be caught.
Suggested fix: Add an uninstall step mirroring `PrepareToInstall`: run
`{app}\Todnet.exe --quit` (and wait for process exit, not a fixed sleep), or
ship a tiny repair action the uninstaller invokes that calls
`SystemProxy::recover()` + `recover_block_rules()`; add `[UninstallDelete]`
for the app's `%ProgramData%` DLL (and decide explicitly whether
`%APPDATA%` data is kept or deleted, and say so in the wizard); delete the
Run value unconditionally on uninstall. Effort: M | Risk: uninstall-time
`--quit` can hang if the app is wedged — bound it and fall back to the
registry/route cleanup in the uninstaller itself. | Verify (**needs user's
Windows box/VM, do not run here**): install → connect proxy mode → uninstall
via Settings → check `ProxyEnable/ProxyServer`, `netsh namespace show rule`,
`route print`, `HKCU…\Run\Todnet`, and leftover dirs; repeat in TUN +
kill-switch blocked state. Expect: proxy sane, no NRPT rule, default route
present, no Run value.

ID: PLT-W-02 | Platform: Windows | Severity: High
Evidence: Elevation is `ShellExecuteW("runas", current_exe, …)` with no
identity check (`win32.rs:317-342`); the elevated copy then resolves its data
dir from the *elevated token's* profile (`appdir.rs:17-24`, `dirs::data_dir`),
its autostart `HKCU\…\Run` (`win32.rs:491-504`), its WinINET keys
(`sysproxy.rs:374-382`, `HKCU\…\Internet Settings`), and its DPAPI secrets
(CurrentUser scope — SEC-W-10) — all under the admin account's hive, not the
desktop user's. Same-credential UAC consent (admin user clicking "Yes") is
unaffected; entering *different* admin credentials (the normal corporate
standard-user path, and any user with a separate admin account) is not
detected anywhere: `handle_elevate` just relaunches (`server.rs:2295-2311`),
the old copy quits after 2 s (`win32.rs:1147-1150`, REL-W-19), and the new
copy starts signed-out against an empty profile, then `--connect-tun`
(`win32.rs:1141`, `main.rs:181-185`) tries to connect a profile that has no
account.
Status: Confirmed (code path); the different-profile outcome is standard
Windows token/profile semantics — Likely, needs the recipe below to confirm
on the user's box (SEC-W Open Q6 asks the DPAPI half of this).
User impact: A standard user elevating for TUN lands in a freshly-signed-out
Todnet under the admin profile: settings, saved location, accounts and
DPAPI secrets all appear gone; autostart and (in proxy mode under the
elevated copy) system-proxy writes go to the wrong user's hive where desktop
apps never see them. Looks like "elevation reset my app".
Suggested fix: Before `runas`, compare `current_exe`'s token user with the
user that owns the current profile; after relaunch the elevated copy should
detect "profile ≠ interactive user" and either (a) refuse with a clear
message ("sign in/elevate as the same account, or use proxy mode"), or (b)
explicitly continue against the original user's data dir (passed via a
checked argument/env) — and never silently write HKCU state for a user who
is not the desktop user. Effort: M | Risk: (b) touches profile/DPAPI trust
boundaries — (a) is the safe first step. | Verify (VM): standard user +
separate admin account → Elevate for TUN → expect a same-identity warning or
a signed-in elevated copy; check which profile gained `Todnet\`, the Run
value, and the Internet Settings keys.

ID: PLT-W-03 | Platform: Windows | Severity: Medium
Evidence: Three writers/readers of autostart disagree. (1) Installer:
`PrivilegesRequired=admin` (`Todnet.iss:18`) but the Run entry is `HKCU`
(`:48`) — under different-admin UAC that is the *admin's* hive (PLT-W-02's
mechanism); the installer task choice is also not recorded anywhere the app
reads. (2) Settings default `launch_at_startup=false` (`settings.rs:80`) is
never seeded from the installer's checkbox; at startup the app only removes
legacy names (`Tod`, `TodRust` — `win32.rs:449-479`, notably *not* `Todnet`)
and re-adds Run only if the setting is true (`main.rs:148-159`). (3) The
settings handler applies Run changes only on an actual toggle
(`server.rs:1655-1686`), and only via the GUI-set hook (`win32.rs:1077-1081`);
a headless instance has no hook, so `launchAtStartup=true` saved headless
silently writes no Run value.
Status: Confirmed (code).
User impact: Installer-ticked autostart works while the in-app toggle shows
**OFF** (app starts at logon despite the setting); unticking in-app without
ever toggling on leaves logon behaviour unchanged; an upgrade that unchecks
the installer task can drop a previously app-enabled autostart until the
next launch re-adds it (self-heals only because `main.rs:151-158` re-writes
when the setting is true); elevated/different-user installs put the entry in
the wrong hive so the desktop user never autostarts.
Suggested fix: Make the app reconcile at startup in both directions: read
the actual Run value, and set/delete it to match `launch_at_startup` (the
setting is the source of truth; log a warning when they diverged), seeding
the setting from the installer via a first-run marker file the installer
drops. Effort: S–M | Risk: none material (Run-value write is idempotent).
| Verify (VM): install with task on/off × setting on/off matrix; log on as
the desktop user and record Run value + toggle state + whether the app
started.

ID: PLT-W-04 | Platform: Windows | Severity: Medium
Evidence: Autostart is a plain per-user Run entry
(`"Todnet.exe" --minimized`, `win32.rs:516-519`; `Todnet.iss:49`) —
no scheduled task, no highest-privileges, no delay. A logon launch therefore
runs unelevated. Two consequences in code: `maybe_auto_connect` silently
downgrades `tun_mode && !is_elevated()` to proxy mode at connect time
(`server.rs:2627-2632`), while a manual TUN connect unelevated hard-fails in
`start_tun` (`tun/mod.rs:472-481`). `--minimized` only sets `start_hidden`
(`win32.rs:913`); nothing surfaces "you asked for TUN, you got proxy" at the
tray beyond the hidden window's own state.
Status: Confirmed.
User impact: "Start at logon in TUN mode" is silently impossible with the
shipped mechanism: the app autostarts minimized-to-tray and either connects
in proxy mode (different protection than the user configured — cf.
SEC-W-03) or, without auto-connect, sits disconnected in the tray. No prompt
explains that elevation is needed once per logon session.
Suggested fix: On unelevated logon start with TUN configured, post a tray
notice/status ("TUN needs admin — click Elevate") instead of silently
downgrading; or offer an opt-in scheduled task ("Run with highest
privileges") created by the installer/app with the UAC cost stated. At
minimum, never downgrade mode silently — surface it in `/api/state`/tray.
Effort: M | Risk: scheduled-task elevation prompts at logon annoy if defaulted
— keep opt-in. | Verify (VM): Run entry present, `tunMode=true`,
`auto_connect=true`, log on unelevated → record resulting mode in
`/api/state` and tray tooltip.

ID: PLT-W-05 | Platform: Windows | Severity: Medium
Evidence: `write_proxy` unconditionally replaces the whole WinINET config:
`ProxyEnable=1`, `ProxyServer="<host>:<port>"` (plain form — per-protocol
`http=/https=/ftp=/socks=` entries in the old value are lost for the session),
`ProxyOverride` rebuilt from only `<local>` + bypass domains
(`sysproxy.rs:237-252,343-356`), and `AutoConfigURL` **deleted** (`:351`).
The pre-existing values (including a corporate PAC URL and a hand-tuned
bypass list) are snapshotted (`:304-341`) and restored verbatim on disconnect
(`:254-302`) — but with **no drift check**: if the user, IT/GPO, or another
app changes proxy settings mid-session, disconnect overwrites their change
with the pre-connect snapshot. Same shape in TUN mode for DNS state: NRPT is
installed/removed by name only (`netcfg.rs:1334-1362`).
Status: Confirmed (code); GPO-revert behaviour during a session is OS/policy
dependent — Hypothesis for the reapply loop, recipe below.
User impact: On a corporate machine the PAC script (intranet routing) stops
applying for the whole session — internal sites either go through the
Mozilla edge (and get refused as private destinations) or fail; the user's
pre-existing `ProxyOverride` intranet exceptions vanish likewise. A proxy
change made during the session (new corporate proxy, user debugging in
Internet Settings, GPO refresh) is silently reverted at disconnect.
Suggested fix: (a) Preserve per-protocol form: write
`http=127.0.0.1:p;https=127.0.0.1:p` (socks only if the listener's protocol
supports it) rather than a bare server, and *merge* the user's existing
`ProxyOverride` entries instead of replacing them; (b) at restore time,
compare current `ProxyServer` with the value Todnet wrote — if a third party
changed it, keep theirs and log/notify instead of overwriting; (c) surface
"your PAC/proxy config is paused while connected" in the UI. Effort: M |
Risk: merging bypass lists must not re-open private destinations (SEC-W-09
class) — merge only for names Todnet already bypasses/proxies per policy.
| Verify (VM): set a PAC URL + custom ProxyOverride + per-protocol
ProxyServer → connect proxy mode → record all four values → change
ProxyServer manually → disconnect → expect PAC user's *new* value to survive
and the pre-session values otherwise intact.

ID: PLT-W-06 | Platform: Windows | Severity: Medium
Evidence: TUN connect installs its own metric-1 default route
(`netcfg.rs:936`, interface metric 1 at `:790-791`) with **no check for
another default route** — `competing_default_routes` (`netcfg.rs:265-280`)
is called from exactly one place, kill-switch suppression
(`tun/mod.rs:299-322`). Two metric-1 defaults (Todnet + WireGuard/WARP/…)
are left to Windows' tie-breaking. Separately, the adapter name is fixed
(`netcfg.rs:16`, `tun/mod.rs:490`): main-path config correctly uses the
device handle's index (`tun/mod.rs:505-508,879-900`), but fallbacks and
teardown go by *name* — `set_address` netsh fallback by name
(`netcfg.rs:733-736`), sinkhole netsh fallback by name (`:1134-1136`), and
`remove_ipv6_sinkhole()` finds the adapter by name (`:1237-1242`) — so a
second adapter literally named "Todnet" (another instance in another
session — the `Local\` mutex at `win32.rs:198` is session-scoped — a hung
orphan, or a user's own adapter) can be configured/stripped instead of ours.
Positive control already in code: `physical_gateway` sorts tunnel and known
virtual adapters (Hyper-V/WSL/Docker/VMware/TAP…) last (`netcfg.rs:587-662`),
so the edge is pinned via real Wi-Fi/Ethernet on dev machines — verified
sound, see Checked-OK.
Status: Confirmed (absence of connect-time check + name fallbacks);
route-fight outcome Hypothesis — needs two VPNs installed (not done here,
per read-only rules).
User impact: With another VPN client running, traffic can split/flap between
two defaults, or the other client's own kill-switch can suppress Todnet's
route — symptoms ("some apps bypass / tunnel drops when WARP is on") with no
log line naming the competing route. A name collision makes connect fail
with a generic adapter error (`tun/mod.rs:498-504`) or, worse, cleans up the
wrong adapter's sinkhole.
Suggested fix: At TUN start, enumerate default routes (excluding ours) and
warn in status/log "another default route exists (if N via GW)" with the
interface name, mirroring the kill-switch suppression log; pass the owned
`if_index` through sinkhole removal instead of re-resolving by name; consider
a unique adapter name suffix on collision instead of failing. Effort: S–M |
Risk: warnings on legitimate multi-homed machines — keep them informational
outside kill-switch. | Verify (user's box with a second VPN allowed):
connect Todnet TUN with the other VPN up; `route print -4` before/after;
rename a spare disabled adapter to "Todnet" and connect — record error
text and which adapter got the sinkhole.

ID: PLT-W-07 | Platform: Windows | Severity: Medium
Evidence: Tray toggle spawns `connect_default` on the runtime and, on error,
only logs (`tray.rs:120-137`); the window-visibility path has the UI's
elevation/error affordances (`app.js:1105-1157`) but the tray path has none
— in particular unelevated TUN from the tray fails inside `start_tun`
(`tun/mod.rs:472-481`) with the tray label simply staying "Connect".
Disconnect/cancel results are likewise unchecked (`tray.rs:127-130`).
The only user-visible channel the tray has is `notify()` overwriting the
tooltip for 6 s (`tray.rs:218-226` — the code comment admits the crate has
no balloon API), and as filed in PLT-W-10 even that expiry is not reliably
run.
Status: Confirmed.
User impact: Clicking Connect in the tray while hidden-to-tray can appear to
do nothing: no UAC prompt, no error, no balloon — the user must open the
window to discover they needed elevation or that the edge refused them.
This is the non-admin experience gap: the in-window flows are well covered
(banner + Elevate button, `app.js:1105-1114`; error dialog with Elevate,
`:1145-1156`), the tray flow — the one used while minimized — is silent.
Suggested fix: On tray-connect failure, call `notify()` with the sanitised
error and show the window (or at least set the tray tooltip to the error
state); map the not-elevated TUN error to "restart as administrator" text.
Effort: S | Risk: low (strings already exist via `explain` paths). | Verify
(VM): unelevated, `tunMode=true`, window hidden, tray Connect → expect a
visible prompt/tooltip naming elevation, not silence.

ID: PLT-W-08 | Platform: Windows | Severity: Low
Evidence: Tray icon is binary: `Connected` → bright fox, *everything else*
(Connecting, Disconnected, Error, and kill-switch-blocked) → off fox
(`tray.rs:73-81,186-196`); only the label/tooltip distinguish states
(`tray.rs:39-51`, tests `:228-267`), and blocked — arguably the most
"protected" state — gets the *off* icon. Left-click-only show gesture
(`tray.rs:144-154`); double-click events fall through to a generic wake.
Menu is three items (Open / Connect-Disconnect-Cancel / Quit,
`tray.rs:53-68`) — no location/status/settings entry.
Status: Confirmed.
User impact: From the corner of the eye (Win11 overflow tray especially),
connecting vs disconnected vs error vs blocked are indistinguishable; the
tooltip requires hover. Small but this is the primary surface while
minimized-to-tray.
Suggested fix: Third icon (or overlay) for connecting/blocked; blocked
should not reuse the disconnected art. Effort: S | Risk: asset work only.
| Verify: screenshot matrix per state at 100%/200% scaling (cf. PLT-W-14).

ID: PLT-W-09 | Platform: Windows | Severity: Medium
Evidence: The window subclass handles exactly two messages —
`WM_ENDSESSION` (synchronous proxy + block-rule recovery, `win32.rs:38-45`)
and `WM_POWERBROADCAST` resume (`:46-54`) — installed only on the GUI window
(`:967-974`); headless installs nothing (`main.rs:245-308`, REL-W-20).
Grep-verified absences: no `WTSRegisterSessionNotification` (lock/unlock,
logon/logoff, remote/console switch), no `WM_QUERYENDSESSION`, no
`TaskbarCreated`, no `WM_SETTINGCHANGE` (theme/proxy/locale changes), no
`WM_DISPLAYCHANGE`/`WM_DPICHANGED`, no suspend/power-status handling.
ENDSESSION recovery runs sequential 3 s-capped `netsh`/`route` subprocesses
(`netcfg.rs:1366-1392`; cap at `:394`) synchronously on the UI thread during
session end.
Status: Confirmed (absences + handler scope); consequences Likely/Hypothesis
per row in the table below.
User impact / coverage table:

| OS event | Handled? | Platform consequence |
|---|---|---|
| Resume (auto/suspend) `PBT_APMRESUMEA*` | Yes (`win32.rs:46-54`) → forced probe | Good; headless relies on the 30 s ping instead (REL-W-20) |
| Network/interface change | Yes, separate watcher (`engine.rs:2641-2697`) | Route re-pin + probe; reliability half is REL-W-02/14 |
| Shutdown/logoff `WM_ENDSESSION` | Yes, GUI only (`win32.rs:38-45`) | Synchronous recovery can outrun Windows' session-end budget on an AV-slow machine and be force-killed mid-restore; headless defers to next launch (REL-W-16 is the quit-timeout twin of this) |
| `WM_QUERYENDSESSION` | No | No chance to finish/abort an in-flight connect cleanly before ENDSESSION recovery strips NRPT/proxy under it |
| Lock/unlock, user switch (WTS) | No | No probe on unlock (stale session detected only via ping/keepalive); fast-user-switch starts a *second session's* instance (session-scoped `Local\` mutex, `win32.rs:198`) whose adapter/routes fight the first session's — cf. PLT-W-06 |
| Explorer restart (`TaskbarCreated`) | No app-side handler | Tray icon may vanish until state change/relaunch — Hypothesis: `tray-icon` 0.26 may re-add internally; **needs test-box check** (recipe in Open Q4) |
| `WM_SETTINGCHANGE` (theme, proxy, GPO) | No | Mid-session external proxy/theme changes unnoticed (compounds PLT-W-05); content follows Chromium's `prefers-color-scheme`, splash colour is startup-only (`win32.rs:994-999`) — acceptable, listed for completeness |
| Suspend / Modern Standby entry, battery status | No | Nothing to do on entry by design; resume path covers wake. S0 low-power idle may not broadcast classic suspend/resume — Hypothesis, recipe in Open Q5 |
| Fast Startup / hibernate (S4) | Indirect (resume + network watcher) | Adapter is a live session handle; preserved across hibernate in-process — needs a real S4 resume check that routes/NRPT still match (Open Q5) |

Suggested fix: Register for WTS session notifications on the existing
subclass (probe on UNLOCK/CONSOLE_CONNECT, log on switch); handle
`TaskbarCreated` by re-asserting the tray icon if the crate doesn't; bound
ENDSESSION work (do the proxy restore — registry-only, fast — first; skip
subprocess route work if the budget is nearly spent, recovery-on-next-launch
already exists). Effort: M | Risk: WTS registration needs the GUI window —
headless keeps its documented bound (REL-W-20). | Verify: test-box recipes
in Open questions Q4/Q5.

ID: PLT-W-10 | Platform: Windows | Severity: Low
Evidence: `notify()` sets `notice_until = now + 6s` (`tray.rs:218-226`);
expiry is checked only inside `poll_events` (`tray.rs:202-211`), which runs
on event-loop turns (`win32.rs:1205-1212`) under `ControlFlow::Wait`
(`:1175`). No wake is scheduled for the expiry: traywatch posts only on
state *change* (`win32.rs:1052-1069`), and no other sender posts on a timer
(grep: TrayWake senders are quit/icon/state-change/notice only).
Status: Confirmed (code logic); how long the tooltip actually sticks in
practice depends on unrelated loop activity — Likely until the next
click/state change.
User impact: The close-to-tray explainer ("Your tunnel stays on…",
`win32.rs:1267-1273`) — the single most important tray notice — can remain
as the permanent tooltip instead of reverting after 6 s; conversely a real
notice can be invisible because tooltips need hover and Win11 hides tray
icons in overflow by default.
Suggested fix: Post a delayed `TrayWake` when a notice is set (one-shot
thread/timer), and longer-term use a real balloon/toast API. Effort: S |
Risk: none. | Verify (VM): close to tray, hover icon, wait 10 s idle —
tooltip must revert to the state text without any clicks.

ID: PLT-W-11 | Platform: Windows | Severity: Low
Evidence: `SystemProxy::recover()` keeps a corrupt/invalid
`proxy-restore.json` forever: parse failure logs and returns false without
deleting (`sysproxy.rs:54-70`); successful-restore deletion is correct
(`:74-86`, SEC-W Checked-OK) but the failure path has no user-visible repair
— startup/logoff/uninstall-time recovery all call the same function
(`main.rs:135-146`, `win32.rs:42`), and there is no Settings "repair proxy"
action. Contrast `killswitch-restore.json`, which REL-W-18 shows is deleted
even on failure — the two snapshots fail in opposite directions.
Status: Confirmed.
User impact: A truncated/tampered snapshot (power loss is mitigated by the
atomic write, `sysproxy.rs:130-148`, so this needs corruption or tampering)
leaves the registry pointing at a dead Todnet proxy on *every* launch, with
only a log line to explain it.
Suggested fix: After N failed recoveries (or a parse failure), offer a
one-click "reset Windows proxy to off/direct" repair in Settings that clears
the four values and deletes the snapshot. Effort: S | Risk: the reset must
be explicit — never auto-delete a *valid* snapshot. | Verify (VM): corrupt
the snapshot fixture, kill the app mid-proxy-mode, relaunch → expect a
visible repair affordance, not just a log line.

ID: PLT-W-12 | Platform: Windows | Severity: Low
Evidence: Geometry persistence stores only `x/y/w/h` (`win32.rs:881-886`),
skips saving while maximized (`:868-876`), and nothing restores a maximized
start (`load_window_geometry :817-856`; builder `:926-944` never calls
`set_maximized` — the only call is the window-command handler `:763`). If the
saved centre is outside every monitor's *work area*, load returns `None`
(`:846-853`) discarding the saved size too, despite the comment at
`:829-832` saying the size still applies. `persist_window_geometry` also
does not check `IsIconic` — a minimize-then-close may save the minimized
rectangle (self-healing via the same work-area check, at the cost of size).
Status: Confirmed (maximized loss + size discard); minimized-rectangle
behaviour Hypothesis — needs test-box check.
User impact: Users who run maximized (the common case) get a floating
1000×720 window every launch; unplugging a secondary monitor loses the
custom size as well as the position.
Suggested fix: Persist a `maximized` flag (and the normal rect while
maximized), restore it in the builder; on off-work-area centres keep the
size and only drop the position (make the code match its comment). Effort: S
| Risk: low. | Verify (VM): maximize → quit → relaunch (expect maximized);
save geometry, disconnect the monitor it was on → relaunch (expect saved
size, centred position).

ID: PLT-W-13 | Platform: Windows | Severity: Low
Evidence: Frameless window (`with_decorations(false)`, `win32.rs:932`);
drag/resize/maximize are JS-driven (`app.js:1934-2006`, 6 px edges, native
modal loops via `win32.rs:748-815`) with an in-code note that the WebView
child window eats `WM_NCHITTEST` before the top-level subclass sees it
(`app.js:1976-1978`). The subclass handles no `WM_SYSCOMMAND`/`WM_NCHITTEST`
(grep: 0 hits). *Every* close path — HTML ✕ (labelled "Hide to tray",
`ui/index.html:44`), Alt+F4, taskbar "Close window" — funnels into
`CloseRequested` → hide-to-tray (`win32.rs:1256-1274`); there is no
quit-on-close choice and no way to distinguish "close this window" from
"hide" via OS commands.
Status: Confirmed (behaviour); absence of Snap Layouts flyout and system-menu
entries is architectural (no `HTMAXBUTTON`) — taskbar-menu specifics are
Hypothesis until tested (recipe below).
User impact: No Win11 Snap Layouts on maximize hover, no Alt+Space system
menu, and OS-level "Close" does not close/quit — it hides, with only a
tooltip notice (PLT-W-10) to say so. Long-time Windows users read this as
"the X button doesn't work".
Suggested fix: Documented limitation is acceptable short-term; if addressed,
route `SC_CLOSE` from the taskbar/Alt+F4 to the same hide path *explicitly*
and add a "close quits instead of hiding" setting. Effort: M (native hit-test
through WebView2 is the hard part) | Risk: hit-test changes can break drag/
scroll (the scrollbar guard at `app.js:1979-1989` exists precisely there).
| Verify (VM): Alt+Space menu, taskbar right-click menu, drag-to-top-edge
maximize, Snap Layouts hover — record which respond.

ID: PLT-W-14 | Platform: Windows | Severity: Low
Evidence: Process DPI is correctly per-monitor-v2 (`win32.rs:164-175`, set at
`main.rs:31-32` before any window — Checked-OK). But the tray icon size uses
*system* DPI only (`tray.rs:24-37`, `GetDpiForSystem`/`SM_CXSMICON`) and is
re-queried only when connection state changes (`tray.rs:189-196`); window/
taskbar icons are fixed 32 px / 16 px (`win32.rs:956-961`). No
`WM_DPICHANGED`/display-change handling (PLT-W-09).
Status: Confirmed (code); visual severity Hypothesis (Windows may scale the
16 px icon acceptably) — test-box recipe below.
User impact: On mixed-DPI multi-monitor setups (e.g. 150% laptop + 100%
external) the tray icon can be the wrong size/blurry until the next
connect-state change; moving the window between monitors relies entirely on
tao/wry's own DPI handling.
Suggested fix: Size the tray icon from the DPI of the monitor nearest the
taskbar/tray anchor and refresh on `WM_DPICHANGED`; supply the window icon
at the monitor's DPI. Effort: S | Risk: low. | Verify (VM/hosts with two
DPI scales): move window/tray between monitors, compare icon sharpness.

ID: PLT-W-15 | Platform: Windows | Severity: Low
Evidence: Installer WebView2 gate checks only that a registry *key exists*
(`Todnet.iss:55-65`) and, if absent, aborts with a MsgBox giving a bare URL
to type (`:83-94`) — no bundled bootstrap, no "open download page" action.
The app's own check is stricter and inconsistent with the installer: it
requires a non-empty, non-`0.0.0.0` `pv` version value
(`win32.rs:371-424`) and refuses to build the WebView with a message-box
error (`win32.rs:903-911`, surfaced via `main.rs:216-220`). A partial/stub
Evergreen registration therefore passes the installer and fails at first
launch.
Status: Confirmed (divergence); frequency on LTSC/Server/offline machines is
environment-dependent — not measured.
User impact: On Win10/11 client installs Evergreen is normally present and
this is a non-issue; on LTSC, Windows Server, or offline enterprise images
the install dead-ends at a URL the user must transcribe, or installs into an
app that can never open (no console in release builds — `main.rs:7-11` — so
the message box is the only signal).
Suggested fix: Bundle the WebView2 Evergreen bootstrapper (or the offline
installer) as an optional installer payload, or at minimum make the
installer's check match the app's (`pv` value present) and open the download
page from the dialog. RES-W-10 already notes the not-bundled trade-off;
this finding is the *inconsistency + offline* half. Effort: S (align checks)
– M (bundle) | Risk: bundled runtime grows the installer; bootstrapper needs
network anyway. | Verify (VM without WebView2, network off): install →
expect installer refusal *before* file copy with a working download action;
partial-`pv` fixture → installer and app must agree.

ID: PLT-W-16 | Platform: Windows | Severity: Low
Evidence: Upgrade path: `PrepareToInstall` Execs `--quit` then fixed
`Sleep(1000)` ignoring result/exit code (`Todnet.iss:67-81`); the app's own
quit disconnect budget is 8 s (`win32.rs:131-139`) — see REL-W-16 for the
timeout half. Same `AppId` with `ignoreversion` (`:42`) and no version
comparison: a downgrade silently overwrites a newer exe (settings schema is
forward-tolerant via defaults, `settings.rs` load path, but the user gets
no warning). CI's silent install/uninstall smoke (`ci.yml:175-187`) asserts
only exe presence/absence. Installer signing itself is sound: exe + setup
signed post-compile (`build-release.ps1:76,119-122`; the `.iss` `SignTool`
line is commented out, `Todnet.iss:28-30`, so a hand-run `iscc` per the
header comment `:2-3` produces an unsigned setup) and CI runs
`signtool verify /pa` on both (`ci.yml:164-173`).
Status: Confirmed (code); overwrite-while-disconnecting outcome Likely
covered by Inno's CloseApplications fallback prompting — test-box recipe.
User impact: Slow upgrades can prompt "application is running" mid-install
or replace the exe under a still-disconnecting old process; accidental
downgrades are silent.
Suggested fix: Wait for the old process to actually exit (poll the mutex /
port file) instead of `Sleep(1000)`; warn on downgrade via
`CurStepChanged`/version compare; extend the CI smoke to assert Run-key and
proxy/NRPT cleanliness after uninstall (PLT-W-01). Effort: S | Risk: low.
| Verify (VM): upgrade while connected in TUN mode; install an older version
over a newer one — record prompts and final state.

---

## Checked and OK (verified sound — do not re-investigate)

- **DPI + taskbar identity:** per-monitor-v2 awareness set before the first
  window (`main.rs:31-32` → `win32.rs:164-175`); explicit AppUserModelID
  `Todnet.Todnet.1` (`win32.rs:154-162`); taskbar/window icons from the
  embedded `.ico` (`win32.rs:954-961`, `icons.rs:18-47` with no-panic
  fallback); exe Explorer icon + VERSIONINFO are build-mandatory in release
  (`apps/windows/build.rs:26-34`) — the AV-provenance concern there is
  correctly handled.
- **DWM integration:** rounded corners requested explicitly on build ≥22000
  with the REG_SZ NUL-strip fix (`win32.rs:669-746`, test `:1349-1361`);
  dark splash follows the system theme at startup (`win32.rs:994-999,
  1304-1347`) and the frameless window has no native caption to re-theme;
  WebView content follows `prefers-color-scheme` live (`app.js:277`).
- **Adapter identity on the main path:** interface index taken from the
  device handle, not the friendly name (`tun/mod.rs:505-508,879-900`);
  sinkhole/adapter-scoped state dies with the Wintun session (crash-safe by
  construction, `netcfg.rs:26-33,1235-1236`); explicit NRPT/sinkhole removal
  on close, drop-fallback thread, and startup recovery
  (`tun/mod.rs:369-390,394-455`, `netcfg.rs:1366-1392`) — normal and
  panic-drop paths covered; `process::exit` quit paths are REL-W-16's.
- **Physical gateway selection:** tunnel/PPP deprioritised, known virtual
  adapters (Hyper-V, WSL, Docker, VMware, VirtualBox, TAP/TUN/VPN names)
  sorted last, then metric (`netcfg.rs:587-662`), with a last-known-good
  cache for kill-switch reconnects (`:580-585,614-661`). This is the right
  shape for dev machines; the residual `172.16.0.0/12` LOCAL_PREFIXES pin
  (`netcfg.rs:241-249`) interacting with WSL/Docker subnets is a
  verify-on-box item only (their own more-specific routes normally win) —
  Open Q3.
- **System-proxy mechanics:** snapshot persisted atomically *before* the
  registry write (`sysproxy.rs:129-149`); restore deletes the snapshot only
  on success (`:74-86,187-210`); failed apply rolls back and `restore()`
  retries from the in-memory snapshot (`:158-211`); both WinINET broadcasts
  (37 refresh + 39 settings-changed) on apply and restore
  (`sysproxy.rs:494-521`, `win32.rs:550-568`); loopback-only second-instance
  validation before claiming a live peer (`win32.rs:231-313`, SEC-W-01's
  file is theirs — the *validation* here is sound).
- **No other OS state touched:** no hosts-file writes (grep 0), no firewall
  rule creation — the legacy IPv6 block rule is only ever *deleted*
  (`netcfg.rs:1051-1072,1367`; creation deprecated in-code), so there is no
  firewall-prompt surface from this app and no rule to strand; no scheduled
  tasks/services created; `run_hidden` resolves `netsh`/`route` from the
  system directory, never PATH (`netcfg.rs:365-379`, SEC-W territory but
  platform-sound).
- **Suppressed-route ordering:** competing routes are saved
  (`killswitch-restore.json`) *before* suppression (`tun/mod.rs:304-320`)
  and restored before the tunnel's own routes are removed
  (`tun/mod.rs:371-385`) — the corrupt-file half is REL-W-18's, the ordering
  itself is correct.
- **Installer basics:** per-machine admin install to `{autopf}`
  (`Todnet.iss:17-18`, closing the old per-user hole per SEC-W Checked-OK),
  `AppMutex` matching the app's mutex (`:27`), `CloseApplications`
  fallback, x64-only declared (`:25-26` — ARM64 Windows is a product
  decision, not silently broken), silent install/uninstall smoke exists in
  CI (`ci.yml:175-187`, assertion depth is PLT-W-01/16's point).
- **Window restore-under-cursor math** for maximized drags, incl.
  work-area clamping (`win32.rs:570-649`), and the 5 px drag threshold +
  modal-loop quit watchdog (`win32.rs:60-85`, `app.js:1939-1950`) — frameless
  drag done properly; PLT-W-13 is about the *missing OS affordances*, not
  broken dragging.
- **Tray plumbing:** muda/tray-icon global handlers forwarded into the tao
  loop (`win32.rs:1031-1044`), state-change wake via the 500 ms watcher
  (RES-W-05 prices the thread; the *mechanism* is correct), tray dropped
  explicitly before `process::exit` to avoid ghost icons (`win32.rs:1176-1182`).

## Cross-references (one line each, outside this lens)

- **REL-W-04 / SEC-W-02:** second-instance/headless recovery stripping a live
  tunnel — PLT-W-01 is the same recovery obligation at uninstall time.
- **REL-W-16:** quit-timeout leaves proxy/NRPT stale until relaunch —
  PLT-W-09's ENDSESSION budget row and PLT-W-16's installer `Sleep(1000)`
  (vs the 8 s budget) are the OS/installer faces of it.
- **REL-W-19:** fixed 2 s elevation handover sleep — PLT-W-02 assumes that
  race and adds the wrong-profile consequence on top.
- **REL-W-20:** headless has no power hook — folded into PLT-W-09's table;
  the GUI-resume probe itself is verified present (`win32.rs:46-54`).
- **REL-W-05 / SEC-W-03:** proxy-mode apply failure stays `Connected` —
  PLT-W-05 is the *successful-apply corporate* half (PAC/per-protocol/drift).
- **REL-W-18:** corrupt `killswitch-restore.json` deleted on parse failure —
  PLT-W-11 is its mirror image for `proxy-restore.json` (kept forever).
- **SEC-W-01:** token disclosure via `GET /` — platform consequence: the
  elevated copy's token/proxy/autostart all live in the elevated user's
  hive (PLT-W-02); the fix shape (Android boot-header) is SEC's to own.
- **SEC-W-04:** elevation from a writable path — PLT-W-16 notes the
  installer still permits a custom (user-writable) install dir; the
  installed-default case is mitigated by `{autopf}` ACLs.
- **SEC-W-10:** no explicit DACLs on profile files — same absence applies to
  `%ProgramData%\Todnet\wintun.dll` staging (`tun/mod.rs:64-80` comment
  claims admin-owned ACLs; code sets none, grep-verified). Inherited ACLs
  are *probably* sufficient; an explicit owner-only DACL would make it
  provable. Filed here only as the platform-staging half.
- **RES-W-05:** traywatch 500 ms thread cost — mechanism verified OK above;
  its *failure to wake for notice expiry* is PLT-W-10.
- **RES-W-06:** legacy Roaming WebView2 profile — platform half is
  PLT-W-01's orphan list (uninstall cleans neither profile).
- **SPD-W-05:** sequential route-install tail at connect — the same
  subprocesses are what PLT-W-09's ENDSESSION budget and PLT-W-16's upgrade
  wait must survive; bounds are theirs, OS deadlines are here.

## Open questions (need user's Windows box / VM — exact recipes)

1. **PLT-W-01 uninstall state (decides High vs Medium):** VM, install,
   connect (a) proxy mode, (b) TUN + kill switch then force edge death
   (blocked), uninstall via Settings in each state; record
   `HKCU\…\Internet Settings` (`ProxyEnable/ProxyServer/AutoConfigURL`),
   `netsh namespace show rule name=TodnetDnsAll`, `route print -4` defaults,
   `HKCU…\Run\Todnet`, and existence of `%APPDATA%\Todnet`,
   `%LOCALAPPDATA%\Todnet\webview2`, `%ProgramData%\Todnet\wintun.dll`.
2. **PLT-W-02 different-admin elevation:** standard-user account + separate
   local admin; trigger Elevate for TUN from the desktop session; record
   which profile (`%APPDATA%\Todnet`) the elevated copy uses, whether it
   starts signed-out, and where Run/Internet-Settings land. Also test the
   same-credential consent path as the control.
3. **PLT-W-05/06 coexistence:** (a) corporate-style PAC URL + per-protocol
   ProxyServer + GPO-style reapply mid-session — observe clobber/restore.
   (b) With a second VPN installed by the user (not here): both tunnels up,
   `route print` metric ties, traffic attribution per app. (c) WSL2/Docker
   up: does the `172.16.0.0/12` pin break container/WSL subnet reachability
   while Todnet TUN is connected?
4. **PLT-W-09 tray-after-Explorer-restart:** connected + hidden to tray →
   restart Explorer (`Stop-Process -Name explorer`) → does the Todnet icon
   return without a state change or relaunch? (Settles whether tray-icon
   0.26 self-heals; app-side there is no `TaskbarCreated` handler.)
5. **PLT-W-09 sleep/hibernate:** S3 and S4 (hibernate) with TUN connected,
   resume onto a *different* network (VM NAT→bridged or Wi-Fi
   reassociation): time-to-`Connected`, `route print` sanity right after
   resume, NRPT still present. Modern-Standby hardware if available:
   does resume broadcast arrive at all?
6. **PLT-W-13 window conventions on Win11:** Alt+Space menu contents,
   taskbar right-click commands, drag-to-top maximize, Snap Layouts hover
   on the HTML maximize button, Win+↑/↓/←/→ behaviour — one pass, note
   which are dead.
7. **PLT-W-15 WebView2:** VM image without Evergreen (LTSC/Server), network
   off: installer message and app first-launch message; partial-`pv`
   fixture machine: installer passes vs app refuses? Also Smart App
   Control / Defender ASR "block driver loads" machine: does first TUN
   connect load `wintun.dll` from `%ProgramData%`, and what error surfaces
   if quarantined between the hash check (`tun/mod.rs:78-80`) and load
   (`:483-504`)?

*End of report 09. All line references verified against the working tree
this review. Claims needing a real Windows test box are marked
Likely/Hypothesis with recipes; nothing above invents a measurement, and
no system state was changed to produce it.*
