# Manual / device tests needed

Exact steps for findings implemented but only unit-testable here. Nothing on
this machine's network settings was changed and no phone was used during the
fix pass; these are for the user's device(s).

## SEC-W-01 — API token must not be learnable over HTTP (Windows GUI)

1. Build `cargo build --release -p todnet-windows`, start `Todnet.exe` (GUI).
2. From a *second* Windows user account (and from a same-user shell script):
   read `%APPDATA%\Todnet\port`, then `GET http://<addr>/`, `/anything`, `/api`
   with a correct `Host` header and no `X-Todnet-Boot`. Expect: **403, empty
   body, no `todnet-api-token` meta anywhere**.
3. Confirm the GUI window itself loads normally (boot header sent by the
   WebView) and the UI works (state poll, connect/disconnect buttons).
4. Confirm `%APPDATA%\Todnet\api-token` is **absent** while the GUI runs
   (it is only written by `--headless`).
5. Start a second copy of `Todnet.exe`: the first copy's window should come
   to the front (window-message hand-off, no token involved).
6. `Todnet.exe --quit` should close the running GUI copy.
7. `Todnet.exe --headless` + `tools/smoke-test.ps1` should still pass
   (headless intentionally publishes the token file for the operator script).

## REL-W-01 — control-plane pinning across rebuild/renewal (Windows)

1. Connect in TUN mode. Force the upstream edge session to die near pass
   expiry (or block the edge port in a VM firewall rule) so a rebuild +
   renewal is needed while the tunnel is down.
2. Expect: the tunnel recovers **without** a manual disconnect/reconnect
   (Guardian pass fetches must not route through the dead TUN).
3. Android: same idea is not applicable unless self-exclusion fails; see
   REL-A-05 part in the area report — on device, break `protect()` via a
   debug build if feasible, else skip (code-reviewed only).

## REL-W-02 — offline/roaming recovery (Windows)

1. Connect (TUN and proxy mode), then disable Wi-Fi/Ethernet for 70 s
   (> 60 s rebuild budget), then re-enable. Expect: **no** manual reconnect —
   either the rebuild paused offline and resumed, or the intended-config
   auto-retry reconnected; log shows availability transitions / auto-retry.
2. Captive portal: join a portal AP, let the session fail/teardown, complete
   portal auth in the browser. Expect auto-retry within ~10-30 s of the
   network becoming usable, without pressing Connect.
3. Explicit disconnect stays disconnected: disconnect, toggle network,
   confirm no auto-reconnect happens.

## REL-W-04 — second headless copy must refuse

1. GUI in TUN + kill-switch blocked state; launch `Todnet.exe --headless`.
   Expect: refusal message/log, process exits, `route print -6` / NRPT
   (`netsh namespace show policy`) unchanged.
2. Two headless copies: the second refuses the same way.

## SPD-W-02 — connect-path timing (Windows)

Before/after (code-derived, **not** live-measured here): control-plane warm
loop was sequential on every connect (up to 3 hosts × 3 s); now a background
task. Edge DNS was unbounded; now capped at 5 s.

## RES-W-01 — flag animation cost

Before (code-derived): 30 fps × ~14,400 dots ≈ 430k dot evals/s at 1080p +
full-screen backdrop blur re-pass per frame. After: ~12 fps (≈172k/s),
integer shade keys (no per-dot string), no backdrop blur over the animated
flag, single DPR source. CPU% **not measured** (no GUI launch): on the
user's machine, connect + leave window visible idle 60 s, Task Manager
renderer/GPU CPU; compare with reduced-motion forced on (delta = cost).

## CQ-A-03 — Android context across stop/start

Device: finish the Activity (swipe away / destroy without keep-alive),
reopen, tap an external link (create-account / forgot-password) ×20 cycles.
Expect the browser every time, no crash, no stale-Activity leak.

## CQ-W-01 — save failures must surface

VM/device: make `%APPDATA%\Todnet` (or the Android files dir) read-only /
fill the disk, then sign in and trigger a token refresh. Expect a visible
"could not save your sign-in" error (code `save-failed`) at login/switch,
and an error log + degraded status on refresh — never a silent success.
Android: Keystore encryption failure must error the save (no plaintext
secret blob written; blob prefix stays `KS1` on success paths).

## RES-W-02 — state poll payload

Before/after not live-measured here (code-derived: ~33-location list +
clone+serialize every 1 s → omitted on matching revision). On device:
`curl /api/state` vs `/api/state?rev=<n>` ×10 (sizes), confirm the
Locations view still populates/refreshes and the session clock ticks.

## REL-W-16 — quit timeout recovery (Windows VM)

VM with artificially slow teardown (e.g. delayed route removal): Quit the
app; confirm DNS/proxy are sane **without** relaunching Todnet
(`route print`, system proxy settings, NRPT policy all restored).

## REL-W-17 — stale exit fields during rebuild

Kill a live session and poll `/api/state` through the rebuild: exit
IP/country/latency/error must be empty until the new probe lands.

## PLT-W-10 — tray notice expiry (Windows VM)

Close to tray, hover the icon (notice showing), wait 10 s idle with no
clicks: tooltip must revert to the state text on its own.

## SEC-A-07 — lockscreen notification (Android device)

Connect to a non-domestic exit, lock the phone: lockscreen must show only
the generic public version (no country/state specifics); unlocked shade
still shows the full state text.

## UX-W-15 — signed-out tabs

Signed out: Settings/Logs tabs look locked (dimmed); clicking either shows
"Sign in to open Settings or Logs" and stays on VPN. After sign-in the tabs
unlock. Repeat in FA.

## REL-A-01 — intended-connected persistence (Android device)

1. Kill switch ON, connect, force-stop/kill the process (system settings or
   `adb shell am force-stop`): relaunch — expect automatic reconnect to the
   previous location and no physical-only window in
   `dumpsys connectivity`.
2. Always-on VPN in Android Settings **without** in-app auto-connect:
   reboot — tunnel up within ~2 min, VPN key in status bar.
3. Explicit disconnect stays disconnected across reboot/restart.
4. Kill-switch on + connected, revoke via system Settings/another VPN ×5:
   final state always Error, `blocked=false`, tile inactive.

## REL-A-02 — QS tile cold start (Android device)

1. Force-stop the app; pull down QS, tap tile with auto-connect OFF and
   consent already granted: tunnel comes up without opening MainActivity;
   tile shows Connecting→Protected.
2. Fresh install (no consent): tile tap shows the system VPN consent
   dialog; granting it connects (or the next tap does), no 6 s silent fail.
3. Locked device: tile tap prompts unlock, then toggles.

## PLT-A-07 — first-connect dialog sequencing (Android device)

Fresh install (API 33+): Connect → priming toast, then **one** dialog at a
time (notifications, then VPN consent). Deny VPN consent → in-UI error
notice naming Settings > VPN / Local proxy (not Toast-only). Deny
notifications → connect still proceeds to consent. Note: pending-connect
surviving Activity recreation is REL-A-12 (separate finding).

## UX-W-02 — coded errors in FA locale

Set UI language to Persian, trigger: quota-exceeded connect, wrong
password, timeout. Toasts/notices must be Persian (no raw English engine
strings). Engineering choice recorded: additive boundary codes instead of
a wholesale typed-ConnectError refactor (old strings remain in logs).

## UX-W-04 — connecting phase/elapsed

Blackhole-resolver VM: connect — user sees phase text advancing
(Resolving→Authorizing→Contacting edge→Starting tunnel), elapsed mm:ss
counting, "Still trying" + emphasised Cancel after ~10 s, named failure —
never a bare 120 s hang. Kill the edge mid-session: badge reads
"Reconnecting…" (not a fresh Connect).

## REL-A-06 — tunnelActive mirror (Android device)

Connect → disconnect in-app → swipe app away: no lingering `todnet-rt`
runtime in `dumpsys activity processes`, no unexpected auto-connect
attempts in logcat, service not sticky-resurrected while disconnected.

## REL-A-08 — Android bypass (device)

1. Domain: add a bypass domain for a test host, connect TUN — route
   events for that host show direct bypass, its exit IP is physical.
2. Per-app: add a test app's package name in Settings (Android shows the
   manual entry), reconnect — that app's exit IP is physical while a
   second app's is tunnelled. Invalid package names are skipped+logged.
3. Lockdown on: excluded app is blocked entirely (documented behavior).

## REL-W-06 — 502 Prohibited handling

On the reporting device (addresses redacted): note the failing
destination, repeat it 4+ times — expect fail-fast cached refusals, a
visible degraded reason in status, and at most one edge rotation under
the 600 s cooldown. Switch location manually and retry identically:
record whether the refusal follows the edge or the destination (decides
whether rotation helps at all; never expect direct fallback).

## REL-W-09 — connect budget + cancel races

Blackhole-resolver VM (user-changed DNS): connect must fail with
"connect timed out after 100s (phase: …)" before the UI's 120 s abort.
Instrumented slow TUN start: cancel mid-start lands promptly; immediate
reconnect afterwards publishes cleanly (no new-generation listener
closures in the log).

## REL-W-10 — renewal/rebuild Guardian failures

Fake-Guardian harness (or exhausted test account): quota/429 at renewal
honours Retry-After (log shows the delay), expiry surfaces the real
reason in status; rebuild fails fast on quota/token instead of cycling
edges for 60 s, and the teardown message names the Guardian reason.

## SEC-W-05 — direct-fallback surfacing

Proxy mode + direct fallback on, kill the edge session, start a flow
during the rebuild: flow egresses physical **and** the UI shows the
Unprotected warning (badge/hint/notice) until the next Connected
publication clears it.

## SEC-W-07 — endpoint env overrides vs elevation (Windows VM)

Set `TODNET_GUARDIAN_URL=http://127.0.0.1:<capture-port>`, elevate,
connect: capture server receives **no** Bearer token (real Guardian
used). Unelevated, the loopback override is honoured as before.

## SPD-A-08 — Android UDP refusal throttle / non-blocking emitter (device)

1. Build and install a debug APK, connect TUN, enable verbose logging.
2. Run a QUIC-capable app (e.g. Chrome/YouTube) on first load with TUN on;
   confirm it falls back to TCP without a multi-second stall.
3. During a WebRTC/QUIC call to a non-DNS port, count ICMP refusal log lines
   or capture the TUN; expect at most one ICMP refusal per flow per 200 ms
   (previously one per datagram), and no download stalls correlated with
   refusal bursts (the emitter no longer calls blocking `poll()`).
4. Compare first-load timing and refusal counts with the previous build;
   record numbers here (not measured on a device during this fix pass).

## RES-A-02 — Android service notification poller wakeups (device)

1. `adb logcat -c`, connect, then count `TodnetVpn: foreground notification
   updated` lines over 10 minutes while connected (expect one per actual state
   or text change, not one every poll). Before/after comparison can use the
   same logcat filter; the old build had no per-rebuild line, so use a
   `startForeground` trace or count batterystats wakeups instead.
2. `adb shell dumpsys batterystats --reset`; connect; screen off for 10 min;
   `adb shell dumpsys batterystats org.todnet.rust` and Android Studio Energy
   Profiler wakeup/lock traces. Expect far fewer wakes than the old 5 s
   cadence (~720 startForeground rebuilds/hour arithmetic).
3. Verify shade still updates within ~15 s on disconnect/error and promptly
   on connect initiation (promoteConnecting wake); background the app for
   10 min and confirm the notification still reflects the true state.

## SPD-W-01 — Latency probe breakdown and edge selection (Windows user machine)

Measurements before/after must be captured on the user's own resolver/edges
(this dev host cannot reproduce the 257–5125 ms locations fetch or 1485 ms
displayed latency).

1. Enable verbose logging, then open the Locations page once and wait for the
   next poll; capture app.log.
2. Confirm `latency probe target=... dns_ms=... tcp_ms=... elapsed_ms=...`
   lines appear (debug level) and that the displayed `latencyMs` matches
   `tcp_ms`, not `elapsed_ms` (a slow resolver must not inflate the number).
3. Start an Auto/Fastest connect and capture the selected-edge log line;
   confirm it picks the lowest fresh `latencyMs`.
4. Open `%APPDATA%\Todnet\locations.json`: it must contain no `latencyMs`
   field. Restart the app and confirm latencies are re-measured rather than
   restoring old values from disk.
5. Take a side-by-side screenshot of `latencyMs` on the Locations list and
   `exitLatencyMs` on the connected line to classify the 1485 ms report.

## REL-A-12 — Consent continuation survives recreation (Android device)

1. Fresh install (clear app data): sign in, tap Connect; grant POST_NOTIFICATIONS
   if asked, then the system VPN consent dialog appears. Rotate the device or
   enable Developer options → "Don't keep activities", press Home during the
   consent dialog, return to Todnet, then tap Allow. Expect exactly one connect
   attempt (service foreground notification, then Connecting → Protected);
   logcat shows no duplicate consent dialogs.
2. Repeat but tap Deny: expect the denial notice, no auto-connect, and no
   pending connect on the next launch.
3. With notification permission undecided, recreate the Activity during the
   notification prompt; grant notifications and then VPN consent. The flow
   should continue into exactly one connect.
4. Force-stop the app while the consent dialog is up, reopen, tap Connect:
   no stuck pending state; a fresh consent request/connect works.

## CQ-A-08 — JNI pending-exception hygiene (Android debug build)

1. Fault-inject an exception in `secretEncrypt` (debug hook): logcat shows
   one `android JNI exception cleared during secretEncrypt` line, and the
   next protect/secret calls on the same worker still succeed (no cascading
   protect failures / crash).
2. Simulate a missing files dir (rename/block `getFilesDir` in a debug
   build): boot fails with `could not resolve persistent app files dir`
   and the "could not start" screen — never silent temp-dir fallback.
3. Tap an external link after a failed open-url attempt: one cleared
   exception log, subsequent links still open.

## CQ-A-07 — Android service threading (Android device)

1. Enable Always-on, reboot with storage loaded/slow boot: status bar VPN
   key appears promptly (synchronous promotion) and logcat shows no ANR /
   `Broadcast of Intent` timeout; `adb logcat | findstr TodnetVpn` logs
   `headless boot` outcome from the `todnet-boot` worker.
2. Connect → disconnect → swipe the app away: `adb shell ps -T -p <pid>`
   shows no lingering `todnet-poll` / `todnet-boot` threads after the
   service is destroyed.
3. First-run login on a fresh install while connecting immediately: no
   Keystore key-invalidation errors in logcat (synchronised `secretKey`).

## CQ-A-05 — JNI outcome surfacing (Android device)

1. Force-stop the app while signed out, then tap the Quick Settings tile:
   the tile ends on the error subtitle ("Connection failed — tap to retry")
   instead of doing nothing; logcat shows the tile connect failure reason.
2. Kill the service while connected and tap the tile: state converges to
   the real Rust state (connecting / disconnected / error), never a stale
   "Protected"; after an error the tile can retry on the next tap.
3. Fault-inject a `startService` failure (or revoke background-start under
   restrictions): the UI shows the denial notice rather than hanging with
   a pending connect.
4. `adb logcat | findstr TodnetVpn`: headless boot failure logs
   `nativeEnsureStarted=-1` and the service demotes (no zombie foreground
   notification); a missing API token logs `status poll skipped` once, not
   a repeating silent 401.

## UX-W-08 — boot / offline honesty (Windows)

1. Start the app with the service slow/stopped: the window shows
   "Starting Todnet…" / "Local service unreachable — retrying…" — never
   the sign-in gate while identity is unknown.
2. Connect, then kill the background service: the state shows the
   last-known label with "· last checked Ns" and the Connect/Disconnect
   CTA is disabled (no 30 s raw timeout toast).
3. Restart the service: the UI recovers to live state on the next poll.

## PLT-A-09 — prompt promotion + battery guidance (Android device)

Tap Connect and immediately lock/background the phone on a slow network:
the FGS notification appears at initiation (not only at establish) and the
attempt survives. Settings → Battery & background row opens app settings.

## PLT-W-03 — autostart reconciliation (Windows VM)

Install matrix (task on/off × prior setting on/off): Run value, in-app
toggle, and logon behaviour must agree after first launch; installer-ticked
fresh installs show the toggle ON. Manually delete the Run value with the
setting on → next launch re-adds it; add the Run value with the setting
off → next launch removes it and logs the divergence.

## PLT-W-04 — unelevated logon TUN auto-connect (Windows VM)

Run entry present, `tunMode=true`, `auto_connect=true`, log on
unelevated: resulting mode must be Error + tray notice naming the
administrator requirement (never a silent proxy-mode connection);
Elevate from the notice restarts TUN.

## PLT-W-06 — competing default routes (Windows, second VPN allowed)

With another VPN client connected, start TUN: log must name the competing
default route (interface name/index, gateway, metric). A second adapter
named "Todnet" must not receive our sinkhole/address configuration
(if_index-addressed paths only).

## PLT-W-09 — session/power events (Windows VM)

Lock/unlock mid-session → probe on unlock (log). Kill Explorer
(`taskkill /f /im explorer.exe`, relaunch) → tray icon re-appears without
relaunching Todnet. Headless: suspend/resume → probe logged (REL-W-20).

## SEC-A-03 — Keystore from first boot (Android device)

Clean install → sign in (no VPN consent yet) → secret blob's first bytes
are `KS1` (debug build / Device File Explorer; never print contents).
Force-stop → relaunch via launcher *and* via QS tile → still signed in
and able to connect. Legacy plaintext blobs re-encrypt on next save.

## SEC-A-04 — blocked handover window (Android device)

Kill switch on, kill the edge session, tap Connect while capturing
`dumpsys connectivity` route changes: expect no interval with a physical
default route while state ≠ disconnected. Repeat with establishment
fault-injected to fail: blocked handle stays draining, no physical leak.

## PLT-W-07 — tray failure surfacing + FA tray (Windows VM)

Unelevated, `tunMode=true`, window hidden to tray: tray Connect must show
the window and an administrator-rights notice (not silence). With the UI
language set to Persian, tray menu/tooltips are Persian.

## REL-W-05 — kill switch must fail closed (proxy mode)

1. Windows VM: make the Internet Settings registry key read-only for the
   user, proxy mode + kill switch: expect `Error`+blocked, **not**
   Connected with an error string.
2. Settings coherence: kill switch on + proxy mode persists
   `setSystemProxy=true` (Windows).
3. Android device: proxy mode + kill switch on → connect refused with the
   "requires All-apps (TUN) mode" message.

## REL-W-12 — live settings application

1. Connect without kill switch, enable it in Settings (expect
   "Saved — reconnect to apply" toast), kill the edge session: expect
   **blocked** teardown, not proxy restore. Details→Kill switch shows the
   live-session value.
2. Add a domain bypass while connected: new flows to it go direct without
   reconnect (OS pin routes still come from connect time — TUN-mode pin
   effect may need reconnect; note what you observe).
3. Change TUN mode while connected: reconnect-required toast + mode hint
   with Reconnect button.
On the user's machine: verbose-log timestamps across two connects (normal +
blocked-reconnect) — warm step must no longer serialise the normal path.

## UX-W-01 / REL-W-03 — silent breakage must look broken

1. Windows TUN: connect, then kill the forwarder's stack path via a debug
   build/fault injection (or block the Wintun adapter) — UI must leave
   "Protected" (engine Error/blocked or degraded warn), never stay green.
2. Degraded display: with `st.error` set while Connected (fault-inject a
   proxy-apply failure), hero must show warn/degraded + mapped reason +
   notice, and screen reader must announce degraded.
3. Android: shade notification in connected / connecting / blocked /
   degraded / error states must match the in-app state text; Error must
   show the problem notification, not vanish or say "connected".

## PLT-A-01 — Android network callback liveness

1. Install fixed APK; `adb logcat | findstr TodnetVpn` must show **no**
   "could not register network callback"; `aapt dump permissions` includes
   `ACCESS_NETWORK_STATE`.
2. Airplane mode on/off mid-session: log shows rebuild pause/resume and a
   forced probe; repeated Wi-Fi↔LTE handovers recover with no manual
   intervention and never stick in `Connecting` (REL-A-03 recipe).
3. Captive portal: authenticate after >60 s; expect automatic recovery to
   Connected without touching the app (REL-A-04 recipe).

## SPD-W-05 - TUN route-install tail (Windows, VM)

1. Configure 0 bypass domains, connect in TUN mode with verbose logging,
   record connect timestamps from `TUN adapter ... up` through the final
   `local ranges` / `NRPT` line (and `Connected`).
2. Configure 5 bypass domains (public domains that resolve; avoid private
   IPs), reconnect, record the same timestamps. Expect the added time roughly
   proportional to the slowest single lookup rather than the sum of all
   lookups, and no `route.exe` per bypass address on the normal path (native
   IpHelper is used; a `route.exe` fallback only appears if the API rejects
   it). Test with/without AV scanning if possible.

## SPD-W-06 - Cold DoH first lookup (Windows + Android device)

1. Connect in TUN mode with verbose logging, wait for Connected, then load a
   fresh site immediately. Expect `Connected` to arrive within ~2 s of the
   tunnel setup finishing even if the handshake is slow; the log shows both
   resolver endpoints warmed up (or still warming in background) and the
   first query's `duration_ms` is near one query RTT rather than a full
   CONNECT+TLS+H2 sequence. Cold vs warm `duration_ms` not measured here.
2. Leave the device idle 2-5 min without DNS traffic, then load a new site:
   expect no repeat cold `DoH tunnel connection starting` for the pooled
   endpoint (idle expiry raised from 90 s to 30 min).
3. Toggle Wi-Fi <-> LTE (Android) or renew DHCP (Windows) while connected:
   log should show background endpoint warm-up after the network callback,
   and the first lookup after handover should find a warm connection when the
   edge session survived.

## REL-W-14 - IPv6 sinkhole ordering, stale warning, TCP-v6 refusal (Windows dual-stack + Android device)

1. Dual-stack Windows host: connect TUN, run `route print -6` - `::/0` via Todnet must be best-metric (GetBestRoute2 verified at install; sinkhole-failure injection must refuse connect with kill switch on and show ipv6Unprotected warning when off).
2. Deliver a late global IPv6 address after connect (DHCPv6/network toggle): ipv6Unprotected warning must appear without reconnect.
3. Android device on dual-stack network: v6-preferring app first connection tunnel-up vs down - expect ICMPv6 unreachable/fast IPv4 fallback rather than silent spin.

## REL-W-18 - Corrupt/failed restore snapshots kept (Windows VM)

1. In a VM appdir, write a corrupt `killswitch-restore.json`, launch: file must remain and an error must be logged (not silently deleted).
2. With a valid snapshot for a nonexistent interface, launch: restore fails, file kept, error logged; next launch retries.
3. Normal path: kill-switch block -> disconnect restores routes and removes the snapshot.

## REL-W-19 - Elevation handover on slow machine (Windows VM)

1. In a VM with AV scanning active (or throttled CPU), trigger TUN connect from the unelevated GUI: expect exactly one elevated instance afterwards, tunnel up, no manual relaunch.
2. Cancel the UAC prompt: old copy stays running unelevated (existing error path), no handover.

## PLT-A-11 - Font scale/locale changes mid-session (Android device)

1. Connect, then change system font size and app locale/RTL in Settings: tunnel stays up, UI does not reload (configChanges absorbs), text reflows.
2. Force-stop relaunch + recreate (rotate is already handled): scroll position/history restored when the loopback server port is unchanged; fresh load otherwise.

## PLT-A-13 - Private DNS strict/opportunistic on device (Android)

1. Settings -> Network -> Private DNS = provider hostname (strict); connect tunnel; browse + DNS-leak test; note whether queries exit via provider, via Todnet DoH relay, or fail. Repeat with Private DNS off. Record result here before considering any 853 handling.
2. Settings screen should show the Private DNS hint row only when the mode is on.

## PLT-W-08 - Tray icon per state (Windows VM screenshot matrix)

1. Capture the tray icon at 100% and 200% scaling for: Disconnected, Connecting, Connected, Error, Kill-switch Blocked.
2. Expect: cold fox (off), bright + amber ellipsis badge, bright plain, cold + red X badge, bright + red ! badge respectively.

## PLT-W-12 - Window geometry across restarts/monitors (Windows VM)

1. Maximize -> quit -> relaunch: expect maximized start; un-maximize lands on the pre-maximize rect.
2. Save geometry on secondary monitor, disconnect it, relaunch: expect saved size with default (centred) position, not 1000x720.
3. Minimize -> quit: geometry unchanged next launch.

## PLT-W-13 - Close behaviour (Windows VM)

1. Default (close hides to tray ON): HTML X, Alt+F4, taskbar Close window all hide to tray with the still-running notice; tray Quit still exits.
2. Turn the setting OFF: same three paths quit the app (tunnel torn down cleanly).
3. Alt+Space / taskbar right-click menu / Snap Layouts hover: record what responds (frameless limitation unchanged).

## PLT-W-14 - Tray/window icon DPI (mixed-DPI hosts)

1. Two monitors at different scaling (e.g. 150% laptop + 100% external): move the Todnet window between them and toggle scaling; tray icon should resize/sharpen without a reconnect, taskbar icon sharp at the window monitor DPI.

## PLT-W-15 - WebView2 gate agreement (Windows VM, network off)

1. VM without WebView2, network off: run installer - expect refusal BEFORE any file copy, with a Yes/No offer to open the download page.
2. Fixture: EdgeUpdate client key present with pv=0.0.0.0 (or empty) - installer and app must both refuse; with a real pv both proceed.
3. Note: ISCC was not available on the dev host, so Todnet.iss was not compiled here.

## PLT-W-16 - Upgrade while running / downgrade (Windows VM)

1. Start Todnet connected (TUN proxy mode is enough), run the newer installer over it: old copy should exit via --quit and the installer proceeds without the application-running prompt (mutex poll, up to 12 s).
2. Install an older version over a newer one: expect the downgrade warning dialog; No aborts.
3. Note: ISCC not available on dev host - Todnet.iss not compiled here; CI smoke now also asserts Run-key/proxy/NRPT cleanliness after uninstall.

## RES-W-06 - Legacy Roaming WebView2 profile cleanup (Windows VM)

1. Fresh VM install -> upgrade path -> check profile dirs: expect one active profile tree; if a legacy Roaming webview2 exists, startup log shows its size and freed cache bytes, legacy Default state intact.
2. Measure with Get-ChildItem -Recurse before/after; disk cache bound 64 MiB via WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS.

## RES-W-10 - Artifact sizes (release build)

Measured 2026-12-22 on this host after a full tools/build-release.ps1 -AllowUnsigned run (ISCC compiles Todnet.iss clean; only the pre-existing HKCU/admin warning):
- Todnet.exe: 9,669,632 bytes (9.22 MiB)
- Todnet-1.3.17-windows-x64.zip: 4,810,840 bytes (4.59 MiB)
- Todnet-1.3.17-setup.exe: 5,313,539 bytes (5.07 MiB)
build-release.ps1 now prints Artifact sizes for all three on every run.

## SEC-A-06 - Cookie credential + rotation (Windows + Android device)

1. Launch app: page loads, DevTools/document shows no token in DOM; Network shows todnet_boot httpOnly cookie on the HTML response and on JS/CSS + /api requests.
2. Port scan from a second app: /, /js/*, /css/* without credential all return identical empty 403 (no asset oracle content).
3. Lockdown regression check: logout -> old token (header) must 401; UI keeps working via refreshed cookie after account switch.
4. Windows WebView2 + Android WebView subresource cookie behaviour is the device-dependent part.

## SEC-A-08 - FLAG_SECURE + logs copy scope (Android device)

1. Recents thumbnail is blank/secure; screenshot attempt (MediaProjection test app or adb screencap) yields black/refused. Bug reports go through Diagnostics copy.
2. Logs view Copy button shows (N) for the filtered rows and is disabled at 0; copying arms exactly N rows.

## SEC-A-10 - Bridge only on trusted origin (Android device)

1. Normal UI: haptics, system bars, VPN consent flow still work (bridge attaches at onPageFinished on the loopback origin).
2. Trigger the error page (kill the loopback server / airplane-mode reload): window.TodnetAndroid is undefined in that document context.

## SEC-W-10 - DACL, legacy migration, FxA revoke (Windows VM)

1. icacls %APPDATA%\Todnet and secrets\*.bin: owner-only (no inherited broad ACEs); cross-user CryptUnprotectData still fails (expected).
2. Legacy fixture: pre-entropy DPAPI blob loads once and is re-saved with entropy (verify by unprotect-without-entropy failing afterwards).
3. Logout with network: FxA refresh token revoked (log line FxA refresh token revoked); sign-out works offline too (best-effort, 5 s bound).

## UX-A-14 - Overscroll glow + pull-to-refresh (Android device)

1. Scroll country/log lists to their ends: native glow shows (no more silent hard stop).
2. On Locations at the top, pull down >72px and release: list force-refreshes (button disables during load).

## UX-A-15 - Cold-start splash (Android device)

1. Cold start x5 (am start -W + screencap timing): first frame shows fox mark on themed background, no blank flash, no sign-in gate flash.

## UX-W-19 - Minimum window topbar (Windows VM)

1. Resize to 760x560 in EN and FA at 100% and 150% text scaling: tab icons (no labels) in the 601-860 band, account pill ellipsises, Min/Max/Close always fully reachable.

## CQ-A-14 - Tile toggle latency regression check (Android device)

1. Toggle from QS tile with tunnel up/down: latency unchanged, no ANR; protect() path exercised via connect/bypass dials.

## SPD-W-07 - Plain-HTTP tunnel reuse timing (device + desktop)

1. Through the system proxy / Android proxy mode, load an HTTP (port 80) page vs HTTPS page: same-host sequential requests should reuse one tunnel (log: requests_served > 1 per flow; second requests must not pay a fresh CONNECT).
2. Verify correctness: chunked + Content-Length + close-delimited responses all render intact; mismatched-host sequential requests redial cleanly.

## Device session 2026-12-23 - moto g84 5G, Android 15 (SDK 35)

Build: current code (1.3.17) release APK installed via adb; debuggable side-build used briefly for app.log (reverted + release reinstall after).

VERIFIED ON DEVICE:
- Cold start ~390-660 ms to first frame; app renders, no crash (logcat clean).
- SEC-A-08 FLAG_SECURE: screencap is 99.9% black (2,585,693/2,592,000 px) - PASS.
- PLT-A-11: font_scale 1.0->1.3->1.0 and rotation 0/1 - PID unchanged (no Activity recreate) - PASS.
- PLT-A-13: system Private DNS = opportunistic/free.shecan.ir read via adb; bridge returns opportunistic (hint row logic fixed to read lazily after SEC-A-10 bridge attach; visual row check blocked by FLAG_SECURE for screencap).
- Tile toggle connect/disconnect works; TUN up validated (tun0 198.18.0.1, DNS 198.18.0.2, ::/0 sinkhole present).
- Splash drawable links (aapt2) but visual check is blocked by FLAG_SECURE screencap-black - needs human eyes at launch.

EGRESS FINDING (not a code regression):
- Through-tunnel CONNECT to many destinations fails with Fastly edge 502 'connection_timeout; next-hop=<ip>' (Google/example IPs), on AR/NL/ES edges AND on stock 1.3.16 baseline build. Proxy-mode CONNECT by hostname works (example.com 200/0.41s, google 204/0.38s); Cloudflare IP works (301/0.34s). DNS-by-name from shell stalls ~5.8s (netd opportunistic Private-DNS DoT to shecan + relay upstream timeouts); relay itself answers (first-query log) and DoH warm succeeds at connect.
- Conclusion: Fastly MASQUE egress to those destinations times out from this network/account right now; client CONNECT/H2/DNS machinery is healthy. User-reported 'nothing loads after connecting' reproduces as edge egress timeouts, identical on baseline.
- Settings were restored to auto/TUN after testing (location pinning during diagnosis reverted).
