# Todnet — Platform Integration Review 10 (Android lens)

**Scope:** Android OS integration as coded — `VpnService` lifecycle,
foreground-service/background-execution rules, Always-on/lockdown
compatibility, per-app VPN, notifications and QS tile, Activity/WebView host
lifecycle, network-callback registration, manifest/build/update correctness.
Platform-correctness and OEM/Android-version robustness only; reliability
mechanics are 02's (REL-A), security 08's (SEC-A), cost 06's (RES-A), speed
04's (SPD-A) — cross-referenced, not re-argued. Builds on
`00-architecture-map.md` … `09-platform-windows.md`; every line reference was
verified against the working tree this review (HEAD `895f6d0`, workspace
1.3.17, dirty tree as in 00 §Scope). Review-only: the only write is this
report. No device/emulator was used and nothing was installed; claims needing
a handset/OEM are marked Likely/Hypothesis with recipes. No numbers invented;
code constants (loopback, tunnel subnet) cited as code only.

**Files reviewed (full or targeted reads as noted):**
`apps/android/AndroidManifest.xml` (full),
`apps/android/java/org/todnet/rust/TodnetVpnService.java` (full),
`MainActivity.java` (full), `TodnetTileService.java` (full);
`apps/android/src/lib.rs` (full); `crates/tod-net/src/tun/android.rs` (full),
`tun/mod.rs` Android wrapper `:923-990` + Windows Private-DNS contrast
`:1417-1440`; `masque.rs` Android edge dial `:312-372`, keepalive `:660-849`;
`engine.rs` Dialer/bypass `:198-597`, `set_network_available` `:2530-2541`,
`tunnel_lost_inner` `:2564-2618`, exit-probe client `:3076+`;
`process_bypass.rs` Android hooks `:82-111` + non-Windows stubs `:214-217,
328-331`; `latency.rs:100-199`; `tod-auth/src/lib.rs` (full);
`crates/tod-api/src/server.rs` (`maybe_auto_connect :2609-2640`, serve/JNI
context greps); `crates/tod-core/src/settings.rs` defaults `:62-88`;
`tools/build-apk.ps1` (full); `res/xml/{network_security_config,
backup_rules,data_extraction_rules}.xml`, `res/values/strings.xml` (full);
`ui/js/app.js` bypass/settings sections `:1375-1619` (targeted).
Platform API facts cross-checked against Android developer documentation for
`registerDefaultNetworkCallback` (permission requirement, callback thread),
`VpnService.Builder.setBlocking` (API 21), FGS types (Android 14 list,
`specialUse`/`systemExempted`, Android 15 timeouts), and the VPN/Always-on
guide (system start must reach `startForeground`, lockdown semantics,
`isAlwaysOn()`/`isLockdownEnabled()` API 29).

**Skipped + reason:** `ipstack`/Chromium/WebView-provider internals (black
boxes — recipes given); Windows hosts except shared-code contrast;
`ui/app.css` and bulk of `app.js` (UX expert); icons/flags/fonts/binaries;
`Cargo.lock`; Keystore internals beyond the registration lifecycle (SEC-A-03
owns the crypto); shipped-APK forensics beyond what 08 measured with
`aapt`/`apksigner` (permissions/signer readings are cited from 08, not
re-measured — no SDK is installed on this host: `ANDROID_HOME` unset, no
`android.jar`).

**Measured (read-only greps this review):** 0 hits in `apps/android` for
`ACCESS_NETWORK_STATE`, `isAlwaysOn`, `isLockdownEnabled`,
`SUPPORTS_ALWAYS_ON`, `addAllowedApplication`, `allowBypass`,
`startForegroundService`, `requestListeningState`, `setSubtitle`,
`onSaveInstanceState`/WebView state save-restore, `WakeLock`,
`REQUEST_IGNORE_BATTERY_OPTIMIZATIONS`, `BOOT_COMPLETED`.
`addDisallowedApplication` occurs exactly once (self,
`TodnetVpnService.java:149`). `startService` occurs 3×, all in
`MainActivity.java:91,220,344`; none in the tile service.

---

## Agreement / challenge vs prior reports

| Prior | Android-platform verdict | One-line why |
|---|---|---|
| PLT-W (09) general | **Agree shape, different OS facts** | Windows findings (installer uninstall, elevation profile, autostart Run key, tray) have no Android analogs; the recurring theme — OS-owned state only the running app restores — reappears as fd/process-owned state (PLT-A-04, REL-A-01). |
| REL-A-01 (High) process-death kill-switch | **Agree; platform root causes added** | PLT-A-01 (callback never registers), PLT-A-02 (no prompt FGS promotion / auto-connect gate on system start) and PLT-A-04 (`START_*` from a stale Java flag) are the OS-mechanism halves of the same failure. |
| REL-A-02 (High) tile cold start | **Agree (High stands there); platform deltas in PLT-A-10** | Tile never starts the service — confirmed. Platform adds: state-mapping, subtitle/a11y, boot-vs-toggle race, API 34 tile-activity rules. |
| REL-A-03/04 (High) callback ordering / VALIDATED | **Challenge premise; agree code defects** | Both assume the callback registers. It cannot: `ACCESS_NETWORK_STATE` is absent and the resulting `SecurityException` is swallowed (PLT-A-01). REL-A-03/04 become second-order until that permission lands. REL-A-04's VALIDATED direction is right but must not hard-gate (portal lag) — see PLT-A-12. |
| REL-A-05 (Med) self-exclusion best-effort | **Agree; enumeration widened (PLT-A-05)** | Adds DNS-lookup sockets and the latent unprotected `direct_dial` to REL-A-05's Guardian/probe list; edge socket protect-or-fail confirmed sound. |
| REL-A-06/07 (Med) stale `tunnelActive`, revoke double-transition | **Agree** | Platform face filed as PLT-A-04 (`START_*` derivation, `closeTunnel()` no-op on the detached fd, `onDestroy` ≠ runtime teardown). |
| REL-A-08 (Med) bypass inert, "UI still offers both" | **Partly outdated — challenge** | The UI now hides both bypass blocks on Android (`app.js:1553-1554`, agrees SEC-A Checked-OK). REL-A-08's per-flow fix direction is also platform-impossible (no UID on TUN packets) — the correct Android mechanism is Builder-level package lists (PLT-A-06). |
| REL-A-12 (Low) consent continuation in JS | **Agree** | Platform adds the stacked-dialog race with the notification permission (PLT-A-07). |
| REL-A-14 (Low) surfaces freeze | **Agree; title evidence added (PLT-A-08)** | Notification title is hard-coded "Todnet connected" for every state. |
| RES-A-02/04 (poll cadence, 30 s ping) | **Agree; Doze caveat refined (PLT-A-09)** | While promoted FGS, the app is treated as active (timers/network not Doze-deferred); the exposure window is *before* promotion — initial connect and demoted-but-running service. |
| SEC-A-01/02 | **Agree** | SEC-A-02 (proxy mode protects nothing) is also a platform-contract gap: no OS surface is engaged at all in that mode. Lockdown (PLT-A-03) is the OS-level kill switch SEC-A-01's fix should compose with, not duplicate. |
| SEC-A-03 (Keystore boot ordering) | **Agree (security); platform note** | The same service-registration lifecycle gates the crypto hooks — any fix that moves registration earlier (PLT-A-02's prompt-promotion work) must keep the ordering in §Checked-OK. |
| SPD-A-04/05 | **Agree** | SPD-A-05 (proxy mode routes nothing) concurs with PLT-A-09's "no system surface engaged" framing. |
| 08 Checked-OK "FGS type `specialUse` … runtime type passed on API 34+" | **Agree, verified** | Manifest + runtime declaration are correct for targetSdk 35 (PLT-A-14/Checked-OK). There is no `FOREGROUND_SERVICE_VPN` type to declare. |

---

## Findings (by severity)

ID: PLT-A-01 | Platform: Android | Severity: High
Evidence: The manifest declares exactly four permissions (`INTERNET`,
`POST_NOTIFICATIONS`, `FOREGROUND_SERVICE`,
`FOREGROUND_SERVICE_SPECIAL_USE` — `AndroidManifest.xml:9-12`, matching 08's
`aapt` measurement of the shipped APK). `ACCESS_NETWORK_STATE` is absent
(grep: 0 hits in `apps/android`). `ConnectivityManager.
registerDefaultNetworkCallback` requires `ACCESS_NETWORK_STATE`; without it,
registration throws `SecurityException` at `TodnetVpnService.java:355`,
caught by the blanket catch at `:357-359` which only logs "could not register
network callback" and continues. Everything downstream is therefore dead on
the shipped build: `updateUnderlyingNetworks()`/`setUnderlyingNetworks`
(`:362-369`) never runs, `nativeNetworkChanged`/`nativeNetworkLost`
(`lib.rs:267-287`) are never called, `engine.set_network_available`
(`engine.rs:2530-2535`) never flips, and the handover forced-probe path
(`engine.rs:2532-2534`) never fires. A secondary note: the no-handler
overload delivers callbacks on the default internal Handler (per platform
docs), so the JNI callback thread itself is sound — the defect is purely the
missing permission + silent catch.
Status: Confirmed (permission absence + swallowed exception + API
requirement); device confirmation is trivial (recipe below) but the code
path admits no other outcome.
User impact: Wi-Fi↔LTE handovers rely solely on the 30 s H2 ping timeout and
rebuild machinery; rebuilds cannot pause while offline (budget burns,
REL-A-04's terminal teardown becomes the *normal* path after any >60 s
outage); protected sockets are never explicitly re-pinned to a new underlying
network. The tunnel works on a static network, which is why this ships
unnoticed — the failure only appears as "VPN takes minutes to recover after
moving networks," with one log line as the only evidence. This finding
supersedes the premises of REL-A-03/04 until fixed.
Suggested fix: Add `ACCESS_NETWORK_STATE` (a normal, install-time permission)
to the manifest; surface a registration failure in `/api/diagnostics` and the
log at WARN with the exception, never silently. Re-check whether
`CHANGE_NETWORK_STATE` is needed — it is not for callback registration or
`setUnderlyingNetworks`. | Effort: S | Risk of fix: Negligible (normal
permission, no prompt). | Verify (user's device): install fixed build;
`adb logcat` must show no "could not register network callback"; connect,
toggle airplane mode on/off — `app.log` should show rebuild pause/resume and
a forced probe; confirm permission in `aapt dump permissions`.

ID: PLT-A-02 | Platform: Android | Severity: High
Evidence: The Always-on contract is declared (no `SUPPORTS_ALWAYS_ON`
opt-out metadata, so it defaults to true for API 27+;
`AndroidManifest.xml:49-58`) but not implemented on the system-start path:
(1) `onCreate` (`TodnetVpnService.java:301-360`) registers callbacks and the
poller but never calls `startForeground`; `onStartCommand` (`:371-396`) also
never promotes — promotion happens only inside `establishTunnel` (`:160`,
after `builder.establish()` at `:156`) or when the poller observes
connecting/blocked (`:277-280`). Per platform rules, a system-started
`VpnService` on API 26+ is on a temporary background allowlist and must
promote to foreground promptly or the system shuts the app down; Todnet's
first promotion waits for the entire Rust connect sequence (auth check,
server-list, pass fetch, edge dial — `engine.rs:1020-1698` chain) or never
comes at all. (2) The boot itself is gated on the *in-app* preference:
`onStartCommand` → `nativeEnsureStarted` → `nativeStart` calls
`maybe_auto_connect` only when `vpn_prepared` (`lib.rs:598-599`), and
`maybe_auto_connect` returns immediately unless `auto_connect` is set
(`server.rs:2610-2612`; default false, `settings.rs:84`). (3) The code
cannot distinguish a system start from its own: own starts carry no flag
extra (starts at `MainActivity.java:91,220,344`), `isAlwaysOn()` (API 29) is
never called (grep: 0 hits), and the `flags` parameter is ignored (`:372`);
the boot condition only excludes `ACTION_STOP_FOREGROUND` (`:377-378`).
Status: Confirmed (code); the exact system kill window on the user's OEM is
Likely (allowlist duration is platform-defined, OEM-variable).
User impact: A user who enables Always-on VPN in Android Settings — the
platform's own persistence mechanism, and the expected answer to REL-A-01 —
gets, in the default configuration, a service that boots Rust, connects
nothing, never promotes, and is shut down by the system; after reboot or a
Settings toggle the device simply has no tunnel (or, with lockdown also on,
no network at all — PLT-A-03). Users who happen to also enable the in-app
"connect on launch" toggle get a tunnel that comes up late and races the
system's foreground-promotion deadline on slow networks.
Suggested fix: (a) In `onStartCommand`, detect system starts (untagged
intent — flag own `startService` calls with an extra — or `isAlwaysOn()` on
API 29+) and call `promoteForeground("Connecting…")` *synchronously, before*
any boot work; (b) for system starts, connect regardless of the in-app
`auto_connect` preference when signed in (the Settings toggle *is* the
user's connect intent — same "intended-connected marker" REL-A-01 proposes);
(c) if not signed in or connect ultimately fails, demote/stop so the system
surfaces its own Always-on notification instead of a zombie service.
| Effort: M | Risk of fix: Post-reboot auto-connect on metered links — that
is the documented Always-on semantics the user opted into in Settings.
| Verify (user's device): enable Always-on (Settings → VPN → Todnet →
Always-on VPN, *without* enabling in-app auto-connect), reboot, wait 2 min —
expect tunnel up / VPN key in status bar with no app interaction; repeat with
airplane mode toggled at boot; check `adb shell dumpsys activity services`
for the FGS promotion timestamp vs process start.

ID: PLT-A-03 | Platform: Android | Severity: High
Evidence: `Builder.addDisallowedApplication(getPackageName())`
(`TodnetVpnService.java:148-155`) excludes Todnet's UID from its own TUN —
correct and load-bearing. But under Android lockdown mode ("Block
connections without VPN", Settings > VPN > Todnet), the system blocks all
non-VPN traffic; apps excluded via allowed/disallowed lists (or bound to a
specific network) lose their connection entirely, with the exception of
sockets explicitly `protect()`ed. Todnet's control plane is precisely the
unprotected kind: the shared `reqwest` client (FxA/Guardian/Remote Settings/
Fastly) disables proxies but has no socket protection
(`tod-auth/src/lib.rs:30-36` — `no_proxy` stops proxy use, not TUN routing
and not lockdown blocking); latency probes are bare `TcpStream::connect`
(`latency.rs:173`); all `lookup_host` calls (edge DNS `masque.rs:136`,
rebuild re-resolve `engine.rs:2282-2291`) ride ordinary resolver sockets.
Only the edge socket (`masque.rs:331-339`, protect-or-fail) and in-tunnel
DoH are lockdown-proof. The app never checks `isLockdownEnabled()` (API 29,
grep: 0 hits), never calls `Builder.allowBypass()` (grep: 0 hits — default
false is the privacy-correct choice), and has no UI warning. Note the
interaction is asymmetric: lockdown makes the *in-app* kill switch
redundant (OS blocks physical egress when the TUN dies — the right
composition for SEC-A-01), but as coded it plausibly also blocks the very
fetches needed to (re)establish the tunnel.
Status: Likely (platform lockdown semantics + code paths verified; whether
this OEM/API level blocks disallowed-app sockets from physical egress in
lockdown must be confirmed on device — hence recipe, not assertion).
User impact: A security-conscious user who enables "Block connections
without VPN" — the strongest setting Android offers, and the natural
hardening step for this app's threat model — may find the VPN can never
connect (pass/servers fetches hang to their 30 s timeouts, `Connecting`
forever, and with lockdown on, the whole device offline), with no message
explaining that the app and the OS setting are fighting.
Suggested fix: Detect lockdown (`isLockdownEnabled()` where available,
API 29+) at service start/establish and surface it (notification text +
`/api/state` field). Short term (S–M): if lockdown is on, warn that control
traffic cannot egress until protected dialing lands, and keep trying rather
than erroring terminally. Proper fix (L): give the control-plane client a
pre-connect protection hook (a `hyper` connector that `protect()`s the
socket before `connect`, mirroring `masque.rs:316-372`) and protect the
latency-probe socket the same way; DNS lookups then still depend on the
resolver path — verify on device. | Effort: S–M (detect+warn) / L (protected
connector) | Risk of fix: Low for detection; connector changes touch every
control call — test captive-portal and lockdown cases. | Verify (user's
device): Settings → VPN → Todnet → enable Always-on + "Block connections
without VPN"; reboot; open Todnet — record whether connect succeeds, and
capture `app.log` Guardian/fetch errors; repeat after the fix. Also check
whether other apps recover (lockdown holds) while Todnet is down — that
half is the feature working as intended.

ID: PLT-A-04 | Platform: Android | Severity: Medium
Evidence: `onStartCommand` returns `tunnelActive ? START_STICKY :
START_NOT_STICKY` (`TodnetVpnService.java:395`). `tunnelActive` is set true
at `:163` (after `detachFd()`) and cleared *only* in Java's `closeTunnel()`
(`:430-431`, called from `onRevoke`/`onDestroy`) — a Rust-side disconnect
never tells Java (REL-A-06, agreed), so after the first connect of a process
lifetime the service is permanently "sticky" while the native boot call is
permanently skipped (`:377` guard). Conversely, before the first tunnel the
service is `START_NOT_STICKY`: if the system kills the process between
consent/`startService` and first `establish()`, Android will not restart it
— hooks, poller and callback all vanish until the Activity is reopened.
Redelivery is handled for the sticky case (`intent == null` accepted at
`:377`, fresh-process boot runs), but `flags` (`START_FLAG_RETRY`/
`REDELIVERY`) is ignored and no `START_REDELIVER_INTENT` is ever returned.
Ownership detail: after `detachFd()` the Java field is nulled (`:161-162`),
so `closeTunnel()` (`:430-439`) is a no-op for the live fd — by design
(Rust owns it; see Checked-OK), but it means `onRevoke` (`:399-404`) and
`onDestroy` (`:407-428`) "closing" the tunnel do nothing until their spawned
Rust transitions run — and `onDestroy` spawns a *second* transition via
`nativeUnregisterService` (`lib.rs:249-259`) after `onRevoke`'s
(`lib.rs:301-311`), the double-publish REL-A-07 files. Finally, `onDestroy`
never stops the Rust runtime: a system-destroyed service (Always-on toggled
off) leaves the loopback server and engine orphaned in-process until process
death (the Activity-finishing path at `MainActivity.java:412-415` +
`nativeStop` is the only teardown).
Status: Confirmed (code); restart timing/orphan lifetime device-dependent.
User impact: Zombie stickiness (system resurrects a service whose tunnel is
long disconnected; poller-driven `nativeEnsureStarted` keeps re-booting the
runtime — the resource face is RES-A-02), lost pre-tunnel service after a
kill (first-connect consent appears to "not stick"), and a revoke/destroy
race window where UI state is decided by two async spawns with no ordering.
Suggested fix: Derive stickiness from Rust truth (last published
intended-state, exposed via a JNI getter or pushed on disconnect — REL-A-06's
callback fixes this at the root); return `START_STICKY` whenever the service
was system-started or a connect is intended, and handle `flags`; single-owner
the revoke/destroy transition in Rust by handle/generation (REL-A-07);
consider stopping the runtime (or explicitly documenting process-lifetime
ownership) when the service is destroyed without keep-alive.
| Effort: M | Risk of fix: Lifecycle-touching; keep the `LIFECYCLE`
serialization (`lib.rs:461`). | Verify (user's device): connect → disconnect
→ `adb shell am kill org.todnet.rust` (or force-stop) — expect no service
resurrection loop in `dumpsys activity services`; grant consent, kill before
connecting, relaunch via tile/Always-on — expect a coherent boot; revoke ×10
expecting final `blocked=false` every time (joint recipe with REL-A-07).

ID: PLT-A-05 | Platform: Android | Severity: Medium
Evidence: Complete protected-socket inventory, verified by grep over
`crates/`: **Protected** — edge socket before `connect()`, protect-or-fail
when a hook is registered (`masque.rs:331-339`, with the fd-recycle guard at
`:861-906` and re-protect after TUN-up/rebuild, `engine.rs:1455-1458,2156`);
per-app bypass direct dial (`engine.rs:276-283`, same guard);
DoH rides the tunnel over the protected edge (`tun/dns.rs` via
`dial_tunnel_flow`, `engine.rs:458-499`). **Unprotected, relying solely on
`addDisallowedApplication(self)`** (`TodnetVpnService.java:149`): the shared
control `reqwest` client — FxA, Guardian pass/entitlement, Remote Settings,
Fastly (`tod-auth/src/lib.rs:30-36`, `no_proxy` only); latency probes
(`latency.rs:163` lookup + `:173` bare connect); every `lookup_host` (edge
DNS `masque.rs:136`, bypass-dial resolve `engine.rs:253`, `direct_dial`
resolve `engine.rs:522`); `direct_dial` itself (`engine.rs:558`) — reachable
on Android only from proxy-mode listeners (no TUN established then, so
physical anyway) and therefore latent, but it is the function any future
bypass/fallback-in-TUN change would call. **Loopback (exempt by routing)**:
exit-probe client via the local HTTP proxy (`engine.rs:3076-3100`) and the
Java status poller (`TodnetVpnService.java:250-251`). Two structural gaps:
exclusion failure is logged and establishment proceeds anyway
(`TodnetVpnService.java:150-156`); and when *no* hook is registered the edge
dialer silently proceeds unprotected (`masque.rs:333` condition) — sound
only because no TUN can exist in that state (tile cold-start, REL-A-02).
Status: Confirmed (enumeration); exclusion-failure frequency unknown.
User impact: Normal path is correct (SEC-A Checked-OK agrees). If
self-exclusion ever fails on an OEM, every unprotected dial above loops into
the TUN: Guardian/renewal/rebuild/resolve blackhole while the edge socket
itself (protected) dials fine — a half-working tunnel whose only signal is a
log line (REL-A-05's shape). In lockdown mode the same list is blocked
outright (PLT-A-03).
Suggested fix: Treat exclusion failure as fatal for `establishTunnel()`
(return -1, fail-closed like the Windows kill-switch refusals); belt-and-
braces: protect the latency-probe socket (same pattern as the edge) and add
the pre-connect protect connector for the control client if lockdown support
(PLT-A-03) is undertaken — one connector then serves both findings.
| Effort: S (fatal exclusion) / M (probe protect) / L (control connector) |
Risk of fix: A transient exclusion failure becomes a refused connect instead
of a mysterious later failure — intended. | Verify (device/OEM or fault
injection): temporarily throw from the Java exclusion call; expect a refused
connect with a clear log, not a half-working tunnel.

ID: PLT-A-06 | Platform: Android | Severity: Medium
Evidence: Split tunneling does not exist at the platform layer: the only
`Builder` list call in the tree is `addDisallowedApplication` for self
(`TodnetVpnService.java:149`); `addAllowedApplication` occurs 0 times;
`allowBypass()` is never called (default false). Per-flow attribution in
userspace is impossible on Android — TUN packets carry no UID, and
`snapshot_owner_pids` returns empty off-Windows (`process_bypass.rs:214-217`)
with the creation stamp `None` (`:328-331`), so the Android handler's bypass
gate (`tun/android.rs:506-512`) can never fire (REL-A-08 agreed on the
mechanism). The settings UI now honestly hides both bypass blocks on Android
(`app.js:1454-1456` comment, `:1553-1554` hidden flags) — REL-A-08's "UI
still offers both" is outdated; what remains true is that no per-app control
of any kind is offered, and the stored Windows-shaped lists
(`bypassProcesses`/`bypassDomains`, `settings.rs:78-79`) are silently inert
if ever set. Platform-correct Android split tunneling is Builder-level:
`addAllowedApplication`/`addDisallowedApplication` package lists fixed at
`establish()` time (changes require re-establish), which interacts with
lockdown (excluded apps lose connectivity entirely — PLT-A-03) and with
package visibility (a picker needs `<queries>`/launcher-intent queries or
`QUERY_ALL_PACKAGES`, the latter policy-restricted on Play).
Status: Confirmed (absence + mechanism).
User impact: All-or-nothing routing: work/banking/local-network apps cannot
be excluded from the tunnel, and a user migrating Windows bypass settings
(or following desktop-era advice) gets tunnelled traffic with no error.
Apps that bind sockets to a specific network (`bindSocket`/
`bindProcessToNetwork`) likewise have no supported path — with
`allowBypass` false they stay in the VPN (privacy-correct), but corporate/
carrier apps that insist on their bound network fail in ways the UI cannot
explain.
Suggested fix: Implement Builder-level exclusion as a profile-time setting
(package list, applied at establish; reconnect-to-apply with a clear note,
plus the lockdown warning when lockdown is detected). Do not attempt
per-flow stocks attribution. Until then, keep the hidden UI (current state)
and state "system-wide only on Android" in the mode hint.
| Effort: M–L | Risk of fix: Re-establish on list change drops the tunnel
briefly (SEC-A-04 window); Play `QUERY_ALL_PACKAGES` policy if a picker is
added — prefer a `<queries>` launcher-intent declaration (sideload first).
| Verify (user's device): exclude a test app via the new setting, connect,
check its exit IP is physical while a second app's is tunnelled; enable
lockdown and confirm the excluded app is blocked (documented behavior to
warn about, not a leak).

ID: PLT-A-07 | Platform: Android | Severity: Medium
Evidence: `POST_NOTIFICATIONS` is requested only from the bridge's
`ensureVpnPermission()` at UI connect time (`MainActivity.java:72-84`,
API 33+ guard correct, string constant inlined so pre-33 is safe), once per
Activity instance (`notifRequested` field `:52`, set before the prompt at
`:76`, reset on recreation). The prompt is posted via `runOnUiThread` and
execution falls straight through to the VPN-consent `startActivityForResult`
(`:85-88`) — on a first connect the user can be handed two system dialogs in
sequence with no sequencing. `onRequestPermissionsResult` (`:322-336`)
records denial and never re-asks; there is no rationale
(`shouldShowRequestPermissionRationale`) and no deep link to
`ACTION_APP_NOTIFICATION_SETTINGS` anywhere (grep: 0 hits in `ui/` and
`apps/android`). Paths that never pass through the Activity — QS-tile
connect (`TodnetTileService.java:51-65`), Always-on auto-connect — never
request the permission at all, so on a fresh API 33+ install the FGS
notification is suppressed in the shade until the user opens the app and taps
Connect in the UI. Denial being non-fatal is correct (tunnel works; the
system VPN key still shows) — the gap is purely discoverability/recovery.
Status: Confirmed (code/flows); exact FGS-notification suppression rendering
on Android 13+ is OEM/version-dependent (recipe).
User impact: First-run tile/Always-on users connect with no visible
foreground notification (only the system VPN key), and a user who denied the
prompt once has no in-app path back — support sees "notifications don't
work" with the app behaving exactly as coded.
Suggested fix: Request at first launch in context (or on first
tile/Always-on success, open the Activity once to ask); sequence
permission-then-consent through the same Rust-side pending intent REL-A-12
proposes; add a Settings row "Notifications" that deep-links to app
notification settings when permanently denied. | Effort: S–M | Risk of
fix: Low. | Verify (API 33+ device): fresh install → connect via QA tile
only → check shade visibility; deny prompt → confirm Settings row recovers
permission; grant via Settings → notification appears without reconnect.

ID: PLT-A-08 | Platform: Android | Severity: Medium
Evidence: The FGS notification is built with a fixed title
`R.string.notif_title` = "Todnet connected" (`TodnetVpnService.java:75-89`,
`res/values/strings.xml:5`) for *every* state — while Connecting, the text
says "Connecting…" (`strings.xml:7`) under a title claiming connected; while
kill-switch-blocked the poller keeps the previous country text
(`:269-283` — the blocked branch only promotes when not already foreground).
There are no notification actions (content-intent only, `:76-88` — REL-A-14
agreed). The channel is correctly `IMPORTANCE_LOW` with badge off
(`:64-73`, recreated idempotently on every promote — user-modified
importance is preserved by the platform). `setVisibility` is never called
(SEC-A-07: defaults to public on the lockscreen). The poller swallows all
HTTP errors and keeps the last text (`:290-292`), so a wedged runtime leaves
"Protected" on screen indefinitely (REL-A-14 agreed). No
`setForegroundServiceBehavior` is configured — whether the FGS notification
can be user-dismissed on the user's Android version (13+ behavior changes)
is unaddressed.
Status: Confirmed (code/strings); dismissal behavior Hypothesis pending
device.
User impact: The one surface visible when the app is backgrounded
systematically over-claims: "connected" while connecting, country text while
blocked, "Protected" after silent runtime death. Combined with no
disconnect action, the shade cannot be used to manage the tunnel at all.
Suggested fix: State-specific titles/texts (Connecting…/Connected ·
country/Blocked/Error) driven by the poller tuple `(state, country,
blocked)`; add a Disconnect action (`PendingIntent` → service action →
`nativeToggle`/disconnect JNI); `setVisibility(VISIBILITY_PRIVATE)` with a
generic public version (SEC-A-07's fix); demote/clear after N consecutive
poll failures. | Effort: S | Risk of fix: Low. | Verify (device): connect/
block/error cycle watching the shade; lockscreen capture (SEC-A-07 recipe
covers visibility); dismiss attempt on the shade entry per Android version.

ID: PLT-A-09 | Platform: Android | Severity: Medium
Evidence: There is no battery-exemption ask and no wakelock (grep: 0 hits
for `WakeLock`/`PARTIAL_WAKE_LOCK`/`REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` in
`apps/android` + crates; manifest `:9-12`) — the resource-correct posture
(RES-A Checked-OK, agreed). The platform exposure is *promotion timing*:
the service is started with plain `startService` (`MainActivity.java:91,
220,344` — all foreground-context calls, correctly avoiding Android 12+
background-FGS-start exceptions, and the backgrounded call at `:220-223`
catches `IllegalStateException`), but promotion to FGS happens only at
`establishTunnel` (`TodnetVpnService.java:160`) or via the poller
(`:277-280`) — and before the first tunnel, `tunnelActive` is false so the
poller sleeps in its 1 s idle loop (`:236-243`) and *never observes the
Connecting state it would promote for*. The initial connect (auth, pass,
dial — seconds on slow networks) therefore runs at started-service priority
with no FGS protection; a user who taps Connect and immediately
backgrounds/locks the phone leaves the attempt killable by the platform
(and by OEM adaptive-battery/killer policies, which no code can override).
After disconnect the poller demotes (`:281-282`) while the service keeps
running — again killable, which is fine, but undocumented anywhere in-app
(no battery/Always-on guidance strings exist; grep: 0 hits in `ui/`).
Relatedly, while FGS-promoted the process is treated as active by
App Standby/Doze, so RES-A-04's 30 s ping and the renewal timers run
un-deferred screen-off (byte-cheap, radio-expensive per RES-A-04); the
Doze-deferral risk concentrates in the pre-promotion and demoted windows
above, plus the blocked-state drain which is intentionally promoted.
Status: Confirmed (structure); OEM kill incidence Likely device-dependent.
User impact: "I tapped connect, locked the phone, and it never connected /
dropped an hour later" on aggressive OEM battery managers — indistinguishable
from a tunnel bug, with no in-app explanation or settings deep link.
Suggested fix: Promote on connect *initiation* (Rust→Java "connecting"
transition, or promote in `onStartCommand` for app starts within the
platform window); never demote while Connecting/blocked (already the
comment intent at `:231-233` — make the pre-tunnel poller able to see it);
add a one-time battery-guidance hint with a Settings deep link for detected
OEM killers. Do **not** request battery-optimization exemption (Play policy
and platform direction both discourage it for this shape; FGS + Always-on
are the supported mechanisms). | Effort: M | Risk of fix: Earlier promotion
holds the process longer during failed connects — bound by demoting on
terminal Error/disconnect (existing branches). | Verify (user's device):
connect, immediately lock + screen-off 5 min on Wi-Fi and LTE — expect
`Connected` without reopening; repeat on the OEM's battery-saver mode;
`adb shell dumpsys batterystats` for exemption state (expect: not exempt,
FGS-promoted).

ID: PLT-A-10 | Platform: Android | Severity: Medium
Evidence: Tile platform surface (:38-42 of `TodnetTileService.java` sets
only state+label): state mapping (`lib.rs:372-380` → Java) sends
connecting(1) to `STATE_UNAVAILABLE` (renders greyed/disabled on most OEMs —
the one state a user taps *for* looks dead), blocked(3) to `STATE_ACTIVE`
(indistinguishable from connected), and error to `STATE_INACTIVE`
(indistinguishable from disconnected — REL-A-14 agreed). No subtitle
(`Tile.setSubtitle`, API 29+) and no content description are set; the icon is
the static manifest drawable. Refresh happens only on `onStartListening`
(`:44-48`) plus one immediate post-tap update that races the async toggle
thread (`:54-64` — REL-A-14 agreed); `TileService.requestListeningState` is
never called on engine transitions. Boot race: a cold-process tap calls
`nativeEnsureStarted()` (`:56-58`), which runs the full `nativeStart` —
including a detached `maybe_auto_connect` spawn when that setting is on
(`server.rs:2624-2639`) — and then immediately `nativeToggleConnection()`
(`lib.rs:396-407`), which *cancels* if the tap-window state already read
Connecting from the auto-connect spawn, or double-dials (generation-guarded)
otherwise. The cold-process service/consent failure itself is REL-A-02
(High, agreed, not re-filed here). Platform forward-note for REL-A-02's fix:
launching consent from a tile on API 34+ must use the `PendingIntent`
overload of `startActivityAndCollapse` (the `Intent` overload is deprecated
in API 34), and locked-device tile taps are system-gated — both need device
confirmation.
Status: Confirmed (code); OEM rendering of `STATE_UNAVAILABLE` Likely.
User impact: The tile — the fastest connect surface — misreports the two
states users most need distinguished (connecting vs blocked) and, with
in-app auto-connect enabled, a cold tap can cancel the very connection its
boot just started.
Suggested fix: Map connecting → `STATE_ACTIVE` with subtitle "Connecting…"
(blocked → ACTIVE + subtitle "Blocked"), set subtitle/content-description
(API 29+ guarded), post a delayed second `updateTile()` (~1 s) after toggle,
and suppress the toggle-cancel race by having the boot path return the
post-boot state before toggling (or skip auto-connect inside tile boot).
| Effort: S | Risk of fix: Low. | Verify (device): force-stop → tile tap with
auto-connect ON and OFF (expect exactly one connect, tile follows
inactive→connecting→active); kill-switch block → tile subtitle reads Blocked;
locked-phone tap behavior recorded.

ID: PLT-A-11 | Platform: Android | Severity: Low
Evidence: Rotation/multi-window are handled: manifest `configChanges`
covers `orientation|keyboardHidden|screenSize|smallestScreenSize|uiMode|
density` (`AndroidManifest.xml:28`) and `adjustResize` (`:27`), so rotation,
split-screen resize, and dark-mode flips do not recreate the Activity, the
WebView reflows in place, and the tunnel (separate service component, same
process) is untouched. Gaps: `fontScale`, `layoutDirection`, `keyboard`,
`navigation`, `colorMode` are absent — changing system font size or app
locale/RTL recreates the Activity; `onCreate` ignores `savedInstanceState`
(`MainActivity.java:111`) and no WebView `saveState/restoreState` exists
anywhere (grep: 0 hits), so the WebView reloads fresh (scroll, logs view,
JS pending-consent flag lost — REL-A-12's trigger). The tunnel itself
survives recreation: `onDestroy` tears down only when `isFinishing()`
(`:412-415`), and swipe-away while connected/connecting/blocked keeps
runtime+service alive by design (`nativeShouldKeepAlive`, `lib.rs:416-437`)
— verified good platform behavior, agreed with REL-A Checked-OK.
Predictive back: the API 33+ callback is registered (`MainActivity.java:
192-196`) and unregistered in `onDestroy` (`:401-404`), but only the
completion handler is implemented — no `OnBackAnimationCallback` progress
integration, and the decision is an async `evaluateJavascript` after the
gesture commits (`:366-391`), so predictive motion preview cannot reflect
the modal/history outcome. Edge-to-edge: the API 35 branch correctly relies
on enforced edge-to-edge (no `setDecorFitsSystemWindows` call at `:246-250`)
and pads the decor view with systemBars+cutout insets (`:251-262`), returning
insets unconsumed (`:260`) — children (the WebView) also receive them;
double-application is unlikely (WebView does not inset by default) but
split-screen/cutout behavior is unverified. Renderer death finishes the
Activity (`:182-186`) — correct containment; with keep-alive the tunnel
survives a dead renderer, which is the right priority order.
Status: Confirmed (code/manifest); recreate triggers and inset behavior
Likely OEM-dependent.
User impact: Font-size/accessibility or locale changes reload the UI
mid-session (tunnel unaffected, consent-continuation lost per REL-A-12);
predictive-back gestures get no preview (functional, less polished);
nothing here can drop a live tunnel.
Suggested fix: Add `fontScale|layoutDirection|keyboard` to `configChanges`
(WebView handles reflow; JS theme/lang already reacts to state polls); call
`webView.saveState/restoreState` across the remaining recreations;
optionally implement the back-animation callback using the JS modal check
result computed at gesture start. | Effort: S | Risk of fix: Low (config
list widening mainly changes who absorbs the change — verify WebView text
scaling). | Verify (device): rotate, split-screen resize, toggle dark mode,
change font scale + locale mid-connection — tunnel stays up throughout;
UI reloads only where expected, with no duplicate runtime (`dumpsys`).

ID: PLT-A-12 | Platform: Android | Severity: Low
Evidence: Callback-body defects (live only once PLT-A-01 is fixed):
`onLost` calls `nativeNetworkLost()` unconditionally, outside the
`underlyingNetwork == network` guard (`TodnetVpnService.java:344-353`) —
REL-A-03 agreed. `onCapabilitiesChanged` ignores `caps` entirely
(`:323-332`): no `NET_CAPABILITY_VALIDATED`/`INTERNET` inspection anywhere
(grep: 0 hits for `VALIDATED`/`NET_CAPABILITY` in `apps/android`) —
REL-A-04 agreed, with the platform refinement that a hard VALIDATED gate
would delay legitimate recovery on OEMs where validation lags (use it to
*hold* the rebuild budget, not to block dials). `onCapabilitiesChanged`
assigns `underlyingNetwork = network` unconditionally (`:326-327`) — sound
for the default-network callback (the delivered network is the default by
definition, and for this UID the default stays physical while self-excluded),
but platform docs note the default network "may be a virtual network, such
as a VPN that applies to the application": if self-exclusion ever failed,
the callback could deliver the VPN network itself and
`setUnderlyingNetworks` would pin protected sockets into the tunnel.
Registration lifecycle is correct: registered in `onCreate` (`:355`),
unregistered in `onDestroy` (`:413-423`) — no leak path found; the 100-
callback platform limit is nowhere near approached (exactly one).
`setUnderlyingNetworks(null)` during loss (`:362-365`) resets to the system
default per platform semantics (not "no network") — harmless, but worth a
comment since readers routinely misread it.
Status: Confirmed (code); VPN-network delivery Hypothesis (recipe).
User impact: Second-order until PLT-A-01 lands; then the REL-A-03 latch and
REL-A-04 captive-portal budget burn are the live consequences.
Suggested fix: Move `nativeNetworkLost()` inside the guard (REL-A-03);
track VALIDATED to gate only the rebuild *budget pause* (REL-A-04);
defensively ignore callback networks whose transports include VPN
(`caps.hasTransport(TRANSPORT_VPN)`) when assigning `underlyingNetwork`.
| Effort: S | Risk of fix: Low. | Verify (device, after PLT-A-01): log
callback transports while connected (expect physical only); repeated
Wi-Fi↔LTE handovers (REL-A-03 recipe); portal AP late-auth (REL-A-04 recipe).

ID: PLT-A-13 | Platform: Android | Severity: Low
Evidence: Private DNS (DoT) is unaddressed at the platform layer: the TUN
relay serves only port 53 (`tun/android.rs:482-497,621-626`); a DoT flow to
an external resolver arrives as ordinary TCP/853 and is tunnelled via
MASQUE CONNECT (no local handling — SPD-A-06 concurs), while DoT addressed
to the tunnel resolver subnet (`198.18.0.0/15`, port ≠ 53) is refused
locally (`:482-493`, same shape as Windows `tun/mod.rs:1417-1430`).
Android's system resolver in Private-DNS strict mode validates its DoT
channel before trusting answers; whether it resolves the Private DNS
*hostname* through the VPN DNS server (`198.18.0.2`, `TodnetVpnService.java:
144`), whether the edge permits egress on port 853, and whether strict-mode
failure fails closed (device offline) or falls back — is OEM/netd behavior
the code neither detects nor explains (no Private-DNS mention in `ui/` beyond
the DoH field label `i18n.js:129`).
Status: Hypothesis (no device; code paths confirmed, netd behavior not).
User impact: Users with Private DNS set to a strict provider may see DNS
failures or silent fallback to the in-tunnel DoH relay (still encrypted —
privacy holds either way; availability/consistency is the question).
Suggested fix: None until measured; if strict-mode breakage reproduces,
document it in-app (Settings hint) rather than special-casing 853 in the
relay. | Effort: S (docs) | Risk of fix: None material. | Verify (user's
device): Settings → Network → Private DNS = provider hostname (strict);
connect tunnel; browse + check `dumpsys netd` resolver stats / a DNS-leak
test page; repeat with Private DNS off. Record whether queries exit via
the provider, via Todnet's DoH relay, or fail.

---

## Checked and OK (verified sound — do not re-investigate)

- **fd ownership discipline (Java→Rust handoff):** `Builder.establish()` →
  `ParcelFileDescriptor`, ownership transferred by `detachFd()` with the
  Java field nulled immediately (`TodnetVpnService.java:156-164`), returned
  as a raw fd over JNI and adopted by `File::from_raw_fd`
  (`tun/android.rs:82-85`; parked-fd path `:37-45` is dead code — no Java
  caller — but self-consistent). Read end is `try_clone`d for AsyncFd
  (`:301-304`), epoll registrations are dropped before the `File`s close
  (`:124-130`). `establish()` returning null → `-1` → Rust `None`
  (`TodnetVpnService.java:157-159`, `lib.rs:153`) with the 6 s acquire wait
  (`tun/android.rs:72-97`) — REL-A-11 owns the deadline critique. No
  double-close path found; a second `establish()` closes only the (nulled)
  Java field, and engine paths close the old handle before re-establish
  (SEC-A-04 covers the residual blocked→reconnect window).
- **Builder configuration:** session name, non-blocking (`setBlocking(false)`
  — API 21, safe at minSdk 26), addresses/routes/DNS/MTU installed atomically
  in one `establish()` (`TodnetVpnService.java:140-156`); `setConfigureIntent`
  present (`:131-139`); IPv6 `::/0` sinkhole at install (no sequential
  window — REL-A-14's Windows ordering concern does not transfer, agreed);
  `setMetered` deliberately unset (`:126-127`, honest Data-Saver treatment).
- **Foreground-service declaration vs use (targetSdk 35):** manifest
  `specialUse` + `FOREGROUND_SERVICE` + `FOREGROUND_SERVICE_SPECIAL_USE`
  permissions + `PROPERTY_SPECIAL_USE_FGS_SUBTYPE` (`AndroidManifest.xml:
  11-12,49-54`); runtime passes `FOREGROUND_SERVICE_TYPE_SPECIAL_USE` on
  API 34+ (`TodnetVpnService.java:96-100`). There is no `vpn` FGS type in
  the Android 14 type list; `specialUse` is valid (Play requires a
  justification declaration — Open Q9), and `systemExempted` (for which
  Settings-configured VPN apps qualify) is an alternative, not a
  correction. Android 15 FGS timeouts apply to `dataSync`/`mediaProcessing`
  only — `specialUse` long-running tunnels are not timed. Target 35
  enforcement is satisfied as coded.
- **VpnService binding:** `android:permission="BIND_VPN_SERVICE"` +
  `android.net.VpnService` intent-filter + `exported=false`
  (`AndroidManifest.xml:49-58`) — the documented secure declaration (08
  measured it in the shipped APK). Tile service `exported=true` +
  `BIND_QUICK_SETTINGS_TILE` + `QS_TILE` filter + `ACTIVE_TILE`/
  `TOGGLEABLE_TILE` metadata (`:34-48`) is likewise correct (metadata is
  system-recognized on API 29+ and ignored below).
- **minSdk 26 vs APIs used:** `NotificationChannel`/channel-builder
  constructor and `getSystemService(Class)` are API 26 exactly;
  `registerDefaultNetworkCallback` is API 24; `setBlocking` API 21;
  `POST_NOTIFICATIONS` guarded ≥33 with the permission string inlined as a
  compile-time constant; 3-arg `startForeground` + type constant guarded
  ≥34; insets/`WindowInsetsController` guarded ≥30 with deprecated
  fallbacks below; `OnBackInvokedDispatcher` guarded ≥33. Residual risk is
  theoretical only: `OnBackInvokedCallback` appears as a field type
  (`MainActivity.java:58`) — ART's lazy resolution makes this work in
  practice for guarded references, but an API 26 emulator pass is listed in
  Open Q10 to close it out. `d8 --min-api 26` in the build
  (`build-apk.ps1:176`) enforces the floor mechanically.
- **No BootReceiver — correct:** Always-on VPN does not need one (the system
  binds/restarts the `VpnService` itself, including after reboot and app
  upgrade); a `BOOT_COMPLETED` receiver would be the wrong mechanism.
  Absence is fine; the defect is PLT-A-02's start handling, not a missing
  receiver.
- **Posture items correctly absent:** no wakelock, no battery-exemption
  request, no exact alarms/WorkManager, no `QUERY_ALL_PACKAGES`, no
  external-storage access (greps, 0 hits — RES-A/SEC-A Checked-OK concur).
  `allowBackup=false` plus dual backup-rule exclusions
  (`AndroidManifest.xml:17-19`, `res/xml/backup_rules.xml`,
  `data_extraction_rules.xml`) — functional effect on updates is nil
  (in-place upgrades preserve `files/todnet/` regardless); reinstall
  intentionally restores nothing.
- **Updates/sideloading:** `versionCode = major*10000 + minor*100 + patch`
  with ≤99-part guards (`build-apk.ps1:51-55`) is monotonic for all
  representable versions (the old `*1000/*10` collision is fixed);
  same-signer in-place upgrade preserves app-private data (release
  keystore required, passwords via env, v2+v3 sign + verify,
  `build-apk.ps1:212-238` — 08 verified the shipped signer). Caveats filed
  elsewhere: an update kills the running process/tunnel (platform-normal;
  Always-on rebind then hits PLT-A-02), and the shipped artifact is
  arm64-v8a only (`build-apk.ps1:13,57-64` — Open Q8 for x86_64/ChromeOS).
- **16 KB page / native-lib packaging:** ELF LOAD alignment enforced,
  `.so` STORED with `extractNativeLibs="false"` (`AndroidManifest.xml:20`,
  `build-apk.ps1:106-117,180-183,204-209`) — correct for Android 15 16 KB
  devices at target 35 (RES-A-08 owns the size tradeoff).
- **Activity/task behavior:** `singleTop` + notification
  `SINGLE_TOP|CLEAR_TOP` content intent reuses the live Activity; swipe-away
  keep-alive (`MainActivity.java:410-415`, `lib.rs:412-437`) is the correct
  VPN posture; `onRenderProcessGone → finish()` (`:182-186`) contains
  renderer crashes without killing a live tunnel (keep-alive check runs
  first in `onDestroy` order — WebView destroyed at `:405-409`, keep-alive
  consulted at `:412`).
- **Network-callback registration lifecycle:** exactly one registration,
  unregistered in `onDestroy` (`TodnetVpnService.java:355,413-423`) — no
  leak; `onCapabilitiesChanged`/`onLinkPropertiesChanged` correctly only
  re-pin when the network is the tracked underlying (`:334-341`; the caps
  variant's unconditional assignment is noted in PLT-A-12).
- **`protect()` call threading:** JNI attach per call via cached VM
  (`lib.rs:44-53,89-126`) from Tokio/blocking threads is sound; hook
  registration/clearing is symmetric in `register_service`/
  `nativeUnregisterService`/`nativeStop` (`lib.rs:211-260,662-668`) modulo
  SEC-A-03's crypto-hook ordering note.

## Cross-references (one line each, outside this lens)

- REL-A-01 → PLT-A-01/02/04: process-death persistence fails at three OS
  mechanisms (dead callback, gated system-start connect, stale-flag
  stickiness); fix jointly around one intended-connected marker.
- REL-A-02 → PLT-A-10: tile cold-start (theirs, High); tile API surface and
  the API 34 `startActivityAndCollapse(PendingIntent)` constraint (here).
- REL-A-03/04 → PLT-A-12: ordering/VALIDATED defects are real but dormant
  until PLT-A-01 lands; fixes sequenced accordingly.
- REL-A-05 → PLT-A-05/03: self-exclusion enumeration (here); lockdown is
  the same dependency viewed from the OS-blocking side.
- REL-A-06/07 → PLT-A-04: stale flag and revoke double-transition, platform
  lifecycle framing.
- REL-A-08 → PLT-A-06: UI-hidden now (challenge noted); Builder-level split
  tunneling is the only correct Android implementation.
- REL-A-12 → PLT-A-07/11: consent continuation loses state on recreate;
  notification-permission sequencing compounds it.
- REL-A-14 → PLT-A-08/10: notification title/actions/visibility and tile
  state mapping.
- RES-A-02/04 → PLT-A-09: FGS promotion timing determines whether Doze
  defers the named timers; cadence costs stay with 06.
- RES-A-01/03 → PLT-A-11: missing `webView.onPause()` wiring (theirs,
  battery); lifecycle completeness here.
- SEC-A-01/02/04/07 → PLT-A-03/04/08: lockdown composes with SEC-A-01's
  marker fix; notification visibility is SEC-A-07's, action/title here.
- SPD-A-05/06 → PLT-A-06/13: proxy mode engages no OS surface; DoT/853 has
  no local path.
- PLT-W-01 (uninstall strands OS state) → Android analog is inverted and
  clean: fd-owned routes die with the process; nothing persists to strand
  except the orphan runtime in PLT-A-04.

## Open questions (need user's device — exact recipes)

1. **PLT-A-01 confirmation:** `adb logcat -s TodnetVpn` (or `app.log`)
   across a fresh install + first service start: expect "could not register
   network callback" `SecurityException`. After adding the permission,
   repeat the airplane-toggle recipe in PLT-A-01 Verify. This settles
   whether REL-A-03/04 triggers are even reachable on current builds.
2. **PLT-A-02 Always-on:** enable Always-on in Settings with in-app
   auto-connect OFF; reboot; record time-to-VPN-key and
   `dumpsys activity services org.todnet.rust` promotion timestamps.
   Repeat with auto-connect ON on a slow network (throttled NR) to measure
   the promotion-deadline race.
3. **PLT-A-03 lockdown:** enable "Block connections without VPN"; reboot;
   attempt connect; capture Guardian/fetch errors from `app.log`; verify a
   second app is blocked while Todnet is down (intended) and whether
   Todnet can recover unaided (the question). Repeat on a second Android
   version if available.
4. **PLT-A-09 promotion window:** connect, immediately lock the phone
   (screen off, unplugged) for 5 min on LTE; check `Connected` persisted
   and `dumpsys batterystats` shows the app not battery-exempt but
   FGS-promoted. Note OEM + battery-saver state.
5. **PLT-A-12 callback transports:** while connected, log
   `caps.getTransportInfo()`/transports in each callback (debug build):
   confirm the delivered `underlyingNetwork` is never the VPN transport;
   correlate with `setUnderlyingNetworks` calls in logcat.
6. **PLT-A-08/SEC-A-07 notification:** lockscreen + shade screenshots in
   connected/connecting/blocked states; attempt to dismiss the FGS
   notification (Android 13/14/15 behavior); confirm title/text per state.
7. **PLT-A-10 tile:** force-stop → tile tap with auto-connect ON (race
   check) and OFF; locked-device tap; `STATE_UNAVAILABLE` rendering for
   connecting; subtitle absence on API 29+ device.
8. **ABI coverage:** attempt install of the shipped arm64 APK on an x86_64
   emulator (and ChromeOS if available): record `INSTALL_FAILED_NO_MATCHING_ABIS`
   vs. translation. Decides whether an `x86_64` artifact (script supports
   it, `build-apk.ps1:59-60`) should ship.
9. **Play `specialUse` declaration** (release-process question, not code):
   if a Play listing is ever intended, confirm the `specialUse`
   justification/declaration and per-app picker policy posture
   (`QUERY_ALL_PACKAGES` avoidance via `<queries>`) before implementation;
   sideloading is unaffected.
10. **PLT-A-11/Checked-OK minSdk pass:** API 26 emulator/device: cold start,
    rotate, background, tile tap — confirm no `VerifyError`/`NoClassDefFound`
    from the API 33 back-callback field type or API 30 insets references,
    and that the pre-30 insets path (`MainActivity.java:263-277`) lays out
    correctly.
11. **Profile separation:** with a work profile / secondary user present,
    enable Always-on in the personal profile only; record whether work-
    profile traffic is tunnelled (expected: separate per-user VPN state —
    document, don't chase code).

*End of report 10. All line references verified against the working tree
this review. Claims needing a handset/OEM are marked Likely/Hypothesis with
recipes; nothing above invents a device measurement, and no source was
changed to produce it.*
