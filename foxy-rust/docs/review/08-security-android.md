# Todnet — Security & Privacy Review 08 (Android lens)

**Scope:** Android shell and the shared Rust core judged from the Android
threat model — malicious other app on the device, network attacker on
LAN/Wi-Fi, device thief/forensics, compromised WebView content, and
QS-tile/notification surfaces. Security/privacy only; reliability mechanics
are 02's (REL-A), speed 04's (SPD-A), resources 06's (RES-A) — interactions
are cross-referenced in one line each. Builds on `00-architecture-map.md` …
`07-security-windows.md`; every line reference below was verified against
the working tree this review, not inherited. Review-only: the only write is
this report. No device/emulator was used, no tunnel was connected, no
network settings were changed, and no exploitation was attempted.
Real tokens/IPs/accounts are never reproduced (code constants such as
`127.0.0.1` and the `198.18.0.0/15` tunnel subnet are cited as code).

**Android threat model (assumptions stated once):**
1. *Malicious other app* = a different-UID (or different-profile) app,
   with at most ordinary permissions such as `INTERNET`. It can scan
   loopback ports, launch exported components with crafted intents, read
   the clipboard when focused, and shoulder-surf the lockscreen. It cannot
   read Todnet's app-private files, Keystore keys, or another app's
   WebView memory without a platform break.
2. *Network attacker* = LAN/Wi-Fi operator, captive portal, evil twin.
   TLS (webpki, §Checked-OK) is the boundary; DNS spoofing must fail
   closed, and connection metadata (SNI to Mozilla/FxA/DoH hosts) is
   inherently visible.
3. *Device thief/forensics* = locked device (file-based encryption at
   rest) vs. unlocked device (app data live). `adb`/`run-as` against a
   release build is assumed denied; root on the device is sandbox-broken
   and out of scope except where plaintext-vs-Keystore changes the
   forensic delta.
4. *Compromised WebView content* = script running inside Todnet's own
   WebView (XSS in the embedded UI, or a future navigation primitive).
   The embedded bundle itself is trusted code; the question is what a
   script in that origin inherits (API token in the DOM, JS bridge).
5. *Tile/notification surfaces* = system-mediated; readable by any human
   holding the phone (including on the lockscreen) and by the system UI,
   not by other apps.

**Headline verdicts:**
- **No Critical finding on Android.** SEC-W-01's Windows token-via-`GET /`
  hole is genuinely mitigated on Android by the boot-header gate (§
  agreement table) — with residual Low issues only (SEC-A-06).
- The serious Android privacy failures are **fail-open tunnel lifetimes**:
  the kill switch lives only inside the live process/fd (SEC-A-01), a
  blocked→reconnect handover briefly removes the TUN (SEC-A-04), and
  proxy mode protects nothing system-wide (SEC-A-02).
- Credential storage is **not reliably Keystore-backed in practice**:
  a plaintext fallback and a boot-ordering gap mean tokens are commonly
  written in cleartext to app-private storage (SEC-A-03).

**Files reviewed (full or targeted reads as noted):**
`apps/android/AndroidManifest.xml` (full);
`apps/android/java/org/todnet/rust/MainActivity.java` (full),
`TodnetVpnService.java` (full), `TodnetTileService.java` (full);
`apps/android/res/xml/{network_security_config,backup_rules,data_extraction_rules}.xml`
(full); `apps/android/src/lib.rs` (full), `src/main.rs` (full);
`crates/tod-api/src/server.rs` (token gate, router, `serve_static`/boot
gate, `serve`/token file, settings validation, open-url/JNI, logs/
diagnostics/metrics, state/status handlers); `crates/tod-core/src/{secrets,accounts,appdir,atomic,log,types,settings}.rs`
(full/targeted); `crates/tod-auth/src/{tls,endpoints}.rs` (full);
`crates/tod-net/src/engine.rs` (Dialer/fallback, connect/TUN swap,
teardown/tunnel-lost, listener binds, exit probe);
`crates/tod-net/src/masque.rs` (Android edge dial, CONNECT rejection);
`crates/tod-net/src/tun/android.rs` (full), `tun/mod.rs` (Android wrapper,
`TunHandle` drain/close, `ipv6_unprotected`), `tun/dns.rs` (upstreams,
redaction, TLS), `process_bypass.rs` (non-Windows stubs),
`socks5.rs`/`httpproxy.rs` (auth greps + handshake), `sysproxy.rs`
(non-Windows stub); `tools/build-apk.ps1` (full);
`.github/workflows/ci.yml` (Android/signing jobs);
`ui/js/app.js` (connect/bridge, proxy/kill toggles, logs/diag copy —
targeted), `ui/js/i18n.js` (proxy/kill strings), `ui/js/api.js` (open-url).

**Skipped + reason:** `fastly.rs` solver internals (SEC-W skimmed it; only
the logging/TLS posture is shared — grepped workspace-wide for dangerous
TLS flags instead); `ipstack` internals (external — assessed from call
sites, as in 03–06); Chromium/WebView-provider internals (black box —
recipes given); `ui/app.css` and bulk of `app.js` (UX expert 11);
binaries/flags/fonts/`Cargo.lock`; `dist/` artifact contents (the shipped
1.3.17 APK's manifest/permissions/signer were measured read-only via
`aapt`/`apksigner` — see Measured — no keystore/password contents read,
per 00's never-contents rule).

**Measured (read-only, this review):**
- `cargo test -p tod-api --locked`: **21 passed** (token gate, Host/Origin
  rejection, static-Host refusal, injection escaping). `cargo test -p
  tod-core --locked`: **22 passed** (DPAPI round-trip on the host build,
  legacy-migration erasure, atomic-write cases). The `cfg(target_os =
  "android")` paths were **not** compiled or run by these host builds —
  Android-cfg behaviour below is code-read, marked accordingly.
- Shipped `dist/Todnet-1.3.17-android-arm64-v8a.apk` via `aapt dump
  permissions`/`xmltree` + `apksigner verify`: permissions exactly
  `INTERNET`, `POST_NOTIFICATIONS`, `FOREGROUND_SERVICE`,
  `FOREGROUND_SERVICE_SPECIAL_USE`; `debuggable=false`,
  `allowBackup=false`; MainActivity exported=true (launcher),
  TodnetTileService exported=true with `BIND_QUICK_SETTINGS_TILE`,
  TodnetVpnService exported=false with `BIND_VPN_SERVICE` +
  `foregroundServiceType=specialUse`; verifies under v2+v3 with a single
  non-debug signer (no digest reproduced here).
- Greps this review: 0 hits workspace-wide for accept-invalid/dangerous
  TLS verifiers; 0 hits in `apps/android` for `FLAG_SECURE`,
  `setVisibility` on notifications, `WakeLock`/`PARTIAL_WAKE_LOCK`,
  `QUERY_ALL_PACKAGES`, external-storage APIs, `SharedPreferences`;
  `addJavascriptInterface` exactly once (`MainActivity.java:138`);
  `android:process` absent from the manifest (single process).

---

## Agreement / challenge vs SEC-W (07-security-windows.md)

| SEC-W | Android verdict | One-line why |
|---|---|---|
| 01 Token fetchable via `GET /` (Critical, Windows) | **Agree on Windows; Android mitigated — challenge the severity transfer** | Boot gate + JNI-only token + no token file close all three Windows paths (detail below); residuals are SEC-A-06 (Low). |
| 02 `--headless` strips live protections | **Disagree / N-A** | No second-process/headless copy on Android (single process, no `android:process`); the off-device `apps/android/src/main.rs` test binary is not shipped in the APK. The Android analog is service-lifecycle, filed as SEC-A-01/03. |
| 03 Proxy-mode kill-switch fail-open | **Agree, worse shape** | Android proxy mode installs no system proxy at all (`sysproxy.rs:104-111` no-op, engine gated `cfg!(windows)` `:1653`), so "kill switch + proxy" blocks nothing OS-wide — SEC-A-02. |
| 04 UAC elevation from writable path | **Disagree / N-A** | No elevation concept; the equivalent consent is the system VPN dialog mediated by `VpnService.prepare` (`MainActivity.java:85-97`). |
| 05 Direct-fallback during rebuild | **Agree mechanism, moot in TUN** | Shared `Dialer` fallback (`engine.rs:402-427`) exists, but Android TUN flows use `dial_tunnel_flow` (`:458-499`), which never falls back or bypasses. In Android *proxy* mode it can fire — but proxy mode is already unprotected (SEC-A-02). |
| 06 Unauthenticated loopback proxies | **Agree; Android default mitigated** | TUN mode deliberately skips both binds (`engine.rs:1376-1394`), so the default Android configuration is closed; proxy mode retains the hole — SEC-A-05. |
| 07 Endpoint env overrides + elevation | **Disagree / N-A** | Android app processes get no attacker-settable environment (zygote-fixed); nothing analogous to `runas` env inheritance exists. Loopback-only acceptance (`endpoints.rs:21-27`) is shared and sound here. |
| 08 Destination authorities in default logs | **Agree (shared), Android-residual** | Same WARN/INFO authority lines (`tun/android.rs:533-545`); Android deltas are a private 0600 file, no easy share path, but logcat `eprintln`/panic output — SEC-A-09. |
| 09 Bypass pins punch physical holes | **Disagree / N-A today** | No pins on Android; process/domain bypass is inert in TUN (REL-A-08), which fails *closed*. Latent risk if implemented: the Android-only `dial_direct_bypass` omits `direct_dial`'s private-IP refusal (`engine.rs:240-305` vs `:507-544`) — fix before enabling (see Checked-OK). |
| 10 DPAPI/log-out-retains-secrets | **Agree on logout; DPAPI part N-A** | Logout keeps saved accounts' secrets (shared `server.rs`/`accounts.rs` semantics). Android's store is SEC-A-03; no `setUserAuthenticationRequired` on the Keystore key (`TodnetVpnService.java:185-191`) makes unlocked-device access immediate — noted inside SEC-A-03. |
| 11 Stale `ipv6Unprotected` warning | **Agree, stronger suppression** | Android hard-codes the flag false at publication (`engine.rs:1625-1626`) — there is no recomputation to go stale, and nothing to warn with if an OEM ever drops the `::/0` route (device question Q2). |
| 12 No body limit / login throttle | **Agree (shared)** | Same router (`server.rs:395-434`); on Android the token is now unobtainable remotely (SEC-W-01 row), so the practical exposure shrinks to the app's own UI. Low either way. |
| 13 Unverified pass JWT / empty Hawk header | **Agree (shared)** | Identical control plane; TLS to `vpn.mozilla.org` (webpki) is the trust root and the edge verifies the pass authoritatively. No Android delta. |

### SEC-W-01 from Android's side — exactly how the boot-header mitigation works

Verified chain, end to end:

1. **Token birth and custody.** The 244-bit token is generated per
   `AppState` (`server.rs:349-355`), stored only in Rust memory
   (`AppState.api_token`), and copied once into the Android JNI static
   at boot (`apps/android/src/lib.rs:617`). Java reads it via
   `nativeApiToken` (`lib.rs:326-346`) — never from disk: `serve()`
   publishes `api-token` to a file only under `#[cfg(not(target_os =
   "android"))]` (`server.rs:2650-2653`, writer at `:2666-2677`), and
   no port file is written on Android (grep: 0 hits in `apps/android`).
   The port itself travels only as the JNI return value of
   `nativeStart` (`lib.rs:455-466,616-625`) into `MainActivity`.
2. **Boot presentation.** `MainActivity` sends the token as the
   `X-Todnet-Boot` header on the initial `WebView.loadUrl`
   (`MainActivity.java:209-214`). The token is *not* in the URL
   (`/?native=1` only), so it cannot leak via history/clipboard/referrer.
3. **Server gate.** `serve_static` first applies the Host check to
   everyone (`server.rs:2372-2381`), then — for HTML responses only,
   only when `platform == "android"` — requires `x-todnet-boot` to
   constant-time-equal the API token, else an empty-body 403
   (`:2393-2405`). Token injection into the HTML meta tag happens
   strictly after that check (`:2409-2410`).
4. **Windows bypasses do not transfer.** The unknown-path→`index.html`
   fallback (`:2386-2388`) is exactly what made SEC-W-01 exploitable on
   Windows (any path, including `/api` itself, which misses the
   `/api/` middleware prefix at `:501`). On Android that same fallback
   lands on HTML and hits the boot gate, so `/api`, `/anything`, and
   `/` are all 403 for a token-less loopback caller. The `/api/*`
   middleware itself is unchanged and sound (`:500-532`, constant-time
   compare `:534-543`, tests pass — Measured).
5. **Completeness limits (honest):** (a) the boot credential *is* the
   API token — possession of either is possession of both, for the
   process lifetime, with no rotation; (b) non-HTML embedded assets
   are served unauthenticated to any caller with the right `Host`
   (fingerprinting only — SEC-A-06); (c) a WebView reload loses the
   boot header and fails closed (403 blank page — availability, not a
   bypass); (d) the gate keys on the `platform` string, which the
   Android host sets to `"android"` (`lib.rs:580`) — a future host
   that mislabels its platform silently reopens SEC-W-01.
6. **Does the fix pattern apply to Windows? Yes — with two upgrades.**
   The Windows shell is in-process like Android, so it can obtain the
   token from `AppState` in memory and present it as a boot header on
   the WebView2 navigation (the wry/WebView2 equivalent of
   `loadUrl(url, headers)`), serving the HTML unauthenticated-rest as
   a token-less shell. Android additionally proves the other two
   required halves: stop publishing the token to disk (the
   `api-token` file, `server.rs:2666-2677`) and replace the
   second-instance channel with an authenticated native IPC. The
   upgrade Android does *not* model: use a **separate, short-lived
   boot secret** distinct from the long-lived API token, so that
   "can fetch the page once" ≠ "holds control-plane authority
   forever". SEC-W-01's suggested fix stands; Android is its
   existence proof, not its final form.

### Lead verdicts (Android angle)

- **(a) 502 `Destination IP/Port Prohibited`:** No Android-specific
  credential leak. The rejection path is shared and fail-closed
  (capped/flattened body, `ConnectRejected` never falls back —
  `masque.rs:1089-1153`, `engine.rs:589-595`; SEC-W Checked-OK
  transfers). Android's only surfacing is a throttled INFO/WARN line
  carrying the destination authority into the private `app.log`
  (`tun/android.rs:533-545` — part of SEC-A-09) and a `failed` route
  event with the reason string inside token-gated `/api/state`
  (`engine.rs:480-484`). The TLS-authenticated edge is the only
  possible author of that text; a LAN/destination attacker cannot
  spoof it. Rotation UX stays REL-A-09's.
- **(b) IPv6 `::/0` sinkhole:** *Code-proven while the TUN is
  established:* `0.0.0.0/0` and `::/0` plus the ULA address and DNS
  server install in one `Builder.establish()` (`TodnetVpnService.java:
  140-156` — no sequential window, challenging nothing in REL-A-14's
  Windows ordering concern); TCP sinkhole refusals drop locally
  (`tun/android.rs:474-481`), UDP gets ICMPv6 unreachable
  (`:597-620`), unknown networks get ICMPv6 via the emitter
  (`:441-445`); `ipv6_sinkhole` is hard-coded true on successful
  Android start (`tun/android.rs:371`) and `ipv6_unprotected` is
  hard-coded false off-Windows (`engine.rs:1625-1626`,
  `tun/mod.rs:175-180`) — i.e. the Android equivalent of the Windows
  flag suppression is *total*: it cannot warn even in principle.
  *Device-provable remainder:* that the OEM's netd honours `::/0` as
  best route for every UID (incl. secondary users/work profile,
  multicast, and apps binding specific v6 sources), and that no
  interface bypasses the TUN — recipe in Open Q2. Outside the TUN's
  lifetime (SEC-A-01/04) none of this applies.
- **(c) Latency/state exposure:** Readers of `/api/state` on Android
  are exactly two: Todnet's own WebView (boot header → meta token →
  `x-todnet-token` fetches) and Todnet's own service poller, which
  reads the narrower `/api/status` with the JNI token
  (`TodnetVpnService.java:249-264`). A foreign app can scan the
  ephemeral port range and will learn only that *something* answers
  403/401 (SEC-A-06); a foreign browser origin learns nothing
  (token + Host + Origin, `server.rs:500-532`). `latencyMs`/
  `exitLatencyMs` alone are low-sensitivity (edge distance,
  `types.rs:40,83`); the sensitive payload bundled beside them is
  emails + quota (`server.rs:573-588,660-672`), exit IP/location and
  route-event targets (`types.rs:58-126`) — reachable only with the
  token, which on Android a foreign app cannot obtain by any
  code-visible path (no file, no intent extra, no tile/notification
  content — see Checked-OK).

---

## Findings (by severity)

ID: SEC-A-01 | Platform: Android | Severity: High
Evidence: The kill-switch block exists only while the one app process
and its TUN fd live: all components declare no separate process
(`AndroidManifest.xml:24-58` — grep-verified), `panic="abort"`
(`Cargo.toml:64`) makes any Rust panic a whole-process death, and the
fd is Rust-owned (`tun/android.rs:301-305`), so the kernel drops the
TUN interface and both default routes with the process. Restart does
not reliably restore protection: `onStartCommand` returns
`START_STICKY` only when the Java `tunnelActive` flag is set
(`TodnetVpnService.java:395`), the sticky boot calls
`nativeEnsureStarted` (`:377-384`), and auto-connect still requires
the user's `auto_connect` opt-in (`server.rs:2609-2612`; default
false, `settings.rs:84`). Revoke sub-case: `onRevoke` →
`tunnel_revoked_by_os` correctly publishes `blocked=false`
(`engine.rs:2560-2562,2580-2589`), but the follow-on
`onDestroy`→`nativeUnregisterService`→`tunnel_lost` transition
recomputes the block from the never-cleared `last_config` and can
re-publish `blocked=true` over a dead handle (`engine.rs:2564-2613`
never clears `last_config`/`last_pass`; REL-A-07). Those retained
fields also keep the live proxy pass (`last_pass`, incl. the
access token it was minted from) in process memory after tunnel loss
until the next connect/disconnect.
Status: Confirmed (code); restart-delivery timing on the user's OEM
is Likely device-dependent.
User impact: With the kill switch on, an OEM battery kill, crash,
force-stop, or another VPN taking over silently reopens physical
routing — IPv4, IPv6, and DNS all leave direct — for exactly the
threat the switch exists to stop; after a sticky restart the user is
simply disconnected until they reopen the app. In the revoke
sub-case the UI/tile can claim "blocked" while traffic flows
physical (tile maps state 3 = blocked, `lib.rs:372-373`). A network
attacker on the local LAN sees the real IP and all DNS within
seconds of the kill.
Suggested fix: Persist an "intended connected (+kill switch)" marker
at publication (cleared only on explicit disconnect); on
sticky/Always-On restart with the marker set, auto-reconnect
regardless of `auto_connect` (REL-A-01's fix). Dedup the
revoke/destroy transitions by handle/generation, clear
`last_config`/`last_pass` in `tunnel_lost_inner` after reading the
kill flag, and never publish `blocked=true` without a live draining
handle. Effort: M | Risk: surprise reconnect on metered links after
a crash — bound by the existing rapid-death rules. | Verify (needs
user's device): kill switch on, connect, force-stop the app from
Settings, then relaunch — expect automatic reconnect with no
physical-only window in a `dumpsys connectivity` capture; repeat
×5 with revoke-via-another-VPN expecting final `blocked=false`
every time.

ID: SEC-A-02 | Platform: Android | Severity: High
Evidence: `tun_mode` defaults true on Android (`settings.rs:75`),
but the mode switch offers "Local proxy" (`ui/js/app.js:1102,1146`)
whose only protection is two loopback listeners bound on manual
configuration (`engine.rs:1378-1394` skips them only in TUN mode).
Everything else is unrouted: the system-proxy apply is a non-Windows
no-op that explicitly warns callers not to conclude protection
exists (`sysproxy.rs:104-111`), the engine additionally gates it
`cfg!(windows)` (`engine.rs:1653`), and no Java code configures any
proxy (grep: no proxy setters in `apps/android`; the sole
`openConnection` is the loopback status poll,
`TodnetVpnService.java:250-251`). The kill-switch toggle is **not**
disabled in Android proxy mode (`ui/js/app.js:1339,1542-1545` —
only direct-fallback disables), validation only forces
`direct_fallback` off (`settings.rs:300-302`, `server.rs:
1830-1838`), and teardown's proxy-mode "blocked" branch
(`engine.rs:1971-1979`) sets an in-memory flag while the no-op
sysproxy restore (`:2600-2602`) changes nothing on the device.
Status: Confirmed (code). Mitigations that lower likelihood, not
impact: TUN is the default, the Balanced preset keeps the kill
switch off (`app.js:1332`), and the connected hint honestly says
"Local proxy only (127.0.0.1). Switch to All apps for system VPN."
(`i18n.js:20`, rendered `app.js:1040`).
User impact: A user who switches to Local proxy (e.g. to avoid the
VPN consent dialog) and enables the kill switch — promised as
"Block traffic if the tunnel drops" (`i18n.js:104`) — gets a UI
saying Connected (and, after an edge failure, "blocked") while
every app that is not manually proxy-configured, plus all UDP and
all IPv6, uses the physical network. The LAN/Wi-Fi operator sees
their real IP and unencrypted DNS metadata immediately; apps that
*are* proxy-configured fail closed when listeners die, which makes
the unprotected remainder harder to notice.
Suggested fix: On Android, treat kill-switch-on as requiring TUN
mode (enforce in `validate_settings_patch`/`connect_impl` using the
platform, as the engine already special-cases Android elsewhere),
and label proxy mode's status persistently as unprotected
("local apps only — this device is not routed") whenever connected
in that mode. Effort: S–M | Risk: users who intentionally run
kill+proxy lose the combination — that is the intent. | Verify
(device): proxy mode + kill switch on, connect — expect refusal or
a persistent unprotected banner; a second app's exit-IP check must
not be able to read as "protected".

ID: SEC-A-03 | Platform: Android | Severity: Medium
Evidence: (1) *Plaintext fallback:* Android `protect()` returns raw
plaintext when no Keystore hook is registered **or** the hook
returns None, logging only a warning (`secrets.rs:168-183`);
`unprotect()` likewise returns any non-`KS1` blob verbatim
(`:186-194`). The hook exists only between `TodnetVpnService.onCreate`
registration (`TodnetVpnService.java:307` → `lib.rs:223-226`) and
`nativeUnregisterService` teardown (`lib.rs:248`); `nativeStop`
clears the protect/establish hooks but not the crypto hooks
(`lib.rs:662-668`). (2) *Boot ordering:* the Activity-first path
runs `new_state` → `AccountStore::load()` (`server.rs:303`) inside
`nativeStart` **before** the service is ever started — the service
starts only after `loadUrl`, if consent pre-exists
(`MainActivity.java:201,218-224`), or later via the bridge
(`:90-96`). A cold launcher/tile boot therefore loads accounts with
no crypto hook: `KS1` blobs fail to decrypt (`secrets.rs:189`
returns None → `load()` logs and drops the pair, `:42-51`), and any
save in that window (login `server.rs:1004`, token refresh `:2565`,
60 s quota snapshot `:562`) — including legacy-plaintext migration
(`accounts.rs:145-149`) — writes plaintext instead. The Always-On
path is the exception: `onCreate` registers hooks before
`onStartCommand` boots Rust (`TodnetVpnService.java:307,377-384`).
(3) *Key parameters:* alias `todnet_secrets_v1`, AES-256-GCM, one
key for all accounts (`TodnetVpnService.java:176-194`) with no
`setUserAuthenticationRequired`/`setInvalidatedByBiometricEnrollment`
— any code running as the app UID can decrypt while the device is
unlocked, and a keystore invalidation silently re-keys to an empty
store (fail-closed, re-login) via the generate-if-absent branch
(`:182-192`).
Status: Confirmed (code); how often real boots take the plaintext
path is Likely common on the Activity-first flow, unmeasured
without a device.
User impact: FxA access+refresh tokens for every saved account land
in `files/todnet/secrets/<sha256(email)>.bin` (`secrets.rs:111-119`)
as cleartext JSON in the common first-run flow (sign in before ever
granting VPN consent → service never started → plaintext), despite
"Keystore-backed" being the documented design (00 §4.13). App-private
+ `0600` (`secrets.rs:92-99`, `atomic.rs:41-45`) + backup-excluded
(Checked-OK) keep other apps out, so the attacker is forensic: an
unlocked-device extraction (root-assisted dump, chip-off with FBE
keys, or a future same-UID exploit) recovers live refresh tokens
directly, whereas a `KS1` blob would additionally require the
hardware-bound key. The same ordering, inverted, means `KS1` tokens
written on the Always-On path can read as "signed out" on the next
Activity-first cold boot until re-login.
Suggested fix: Fail closed — `protect()` must return Err (keep the
token memory-only and retry) when the hook is absent/failing, never
plaintext; register the crypto provider from a component that
exists before `nativeStart` boots (move the Keystore methods off
`TodnetVpnService`, e.g. a static registrar called from
`MainActivity`/`TileService` onCreate, or load accounts only after
registration); re-encrypt any legacy plaintext blob opportunistically
once a hook is present; clear crypto hooks symmetrically in
`nativeStop`. Effort: M | Risk: a Keystore outage becomes a
sign-in failure instead of silent plaintext — intended. | Verify
(device): clean install → sign in (no VPN consent yet) → check the
secret blob's first bytes are `KS1` (debug build / Device File
Explorer; never print token contents); force-stop → relaunch via
launcher *and* via QS tile → still signed in and able to connect.

ID: SEC-A-04 | Platform: Android | Severity: Medium
Evidence: Within one `establish()` the Builder is atomic (REL-A-14
correctly credits this), but the blocked→reconnect handover is
close-then-establish: `connect_inner` takes the blocked handle and
closes it (`engine.rs:1431-1438` — on Android `TunHandle::close`
shuts the pump and the fd dies with the task, `tun/mod.rs:343-391`
non-Windows path, `tun/android.rs:301-305`), publishes the session
(`:1439`), and only then calls `start_tun` (`:1445-1452`), whose
fd acquisition can wait up to 6 s for the Java hook
(`tun/android.rs:72-97`) before the new `Builder.establish()`
(`TodnetVpnService.java:156`) installs routes atomically. The
Windows counterpart explicitly transfers suppressed routes first to
close this exact window (`engine.rs:1422-1437` comment);
`take_suppressed_routes` is a no-op off-Windows (`tun/mod.rs:
332-341`) and there is no Android equivalent — route removal on fd
close *is* the gap. The Java-side close-old-field branch
(`TodnetVpnService.java:115-122`) is largely dead (the field is
nulled at detach, `:161-163`), so the live window is the Rust-side
close→establish sequence above.
Status: Confirmed (code sequence); window duration device/OEM
dependent (normally the establish latency, up to ~6 s + failure
teardown).
User impact: Reconnecting from a kill-switch-blocked state (edge
died, user taps Connect) drops every route to the physical network
— all apps, DNS and IPv6 included — for the establish latency, and
for the full acquire+failure period if establishment fails while
the UI shows Connecting. A LAN observer gets a clean physical-IP
window with in-flight app traffic (push sync, telemetry, OCSP)
flowing exactly when the user believes the kill switch is holding.
Suggested fix: Establish the replacement TUN before closing the
blocked fd (park the new fd, then close old + swap pump), or keep
the old fd draining until the new `establish()` returns — mirroring
the Windows transfer-suppressions-first ordering. Effort: M |
Risk: two established TUN fds briefly coexist; Android replaces
the active VPN on second establish (device-verify the ordering).
| Verify (device): kill switch on, kill the edge session, tap
Connect while capturing `dumpsys connectivity` route changes —
expect no interval with a physical default route while state ≠
disconnected; repeat with establishment fault-injected to fail.

ID: SEC-A-05 | Platform: Android | Severity: Medium
Evidence: In proxy mode the engine binds SOCKS5 and HTTP listeners
on `127.0.0.1` at the configured ports (defaults 1080/8080,
+1/ephemeral fallbacks, `engine.rs:3029-3071`) with no credential
check: SOCKS5 accepts method `0x00` no-auth (`socks5.rs:199-215`)
and the HTTP proxy requires no `Proxy-Authorization`
(`httpproxy.rs:236-272` per SEC-W-06). TUN mode skips both binds
explicitly "so other apps cannot tunnel through the VPN"
(`engine.rs:1376-1394`), which is why this is residual rather than
default-exposed. Literal-private destinations are still refused
(`socks5.rs:144-154`), so the abuse is tunnelled egress, not LAN
reachability.
Status: Confirmed (code); whether a zero-permission app may connect
to loopback on the user's Android version is Likely (device
question Q5).
User impact: In proxy mode, any local app that can connect to
loopback and find/scan the well-known default ports (or the
token-gated `socksAddr` is irrelevant — scanning is trivial) routes
its traffic through the victim's Mozilla tunnel: quota theft,
traffic attributed to the victim's exit IP, and silent strategy
circumvention (e.g. a "direct-only" banking process bypass rule is
void for an attacker process that simply uses the proxy). No
credential exists to steal or rotate.
Suggested fix: Require a per-session random credential in the
SOCKS5/HTTP handshake (surfaced in the UI for manually-configured
apps), or bind these listeners only on explicit opt-in with a
warning — never as a side effect of a mode the user may not
understand (SEC-A-02). Effort: M | Risk: breaks third-party tools
configured for unauthenticated 1080/8080 — document migration. |
Verify (device): proxy mode connected; from a second test app (and
a no-INTERNET-permission variant) `curl --socks5 127.0.0.1:1080
https://…` must fail without the credential.

ID: SEC-A-06 | Platform: Android | Severity: Low
Evidence: Residuals of the (working) boot gate: (1) the boot
credential and the API credential are the *same* 244-bit token for
the whole runtime lifetime (`server.rs:349-355,2398`; one token is
copied to the JNI static at `lib.rs:617`), with no rotation on
account switch, logout, or service restart short of a full
`nativeStop`/`nativeStart` cycle; (2) a loopback port scan
distinguishes Todnet reliably — HTML paths return an empty 403
(`server.rs:2401-2403`) vs. connection-refused elsewhere, and
non-HTML embedded assets (JS/CSS/fonts/flags) are served
unauthenticated to any caller presenting the correct `Host`
(`:2411-2451` serves them with `public, max-age=86400` and no boot
check — only `text/html` is gated, `:2393`); (3) the token then
lives in the WebView DOM as a meta tag (`:2486-2488`) readable by
any script executing in the trusted origin (see SEC-A-10 for what
such script can additionally reach); (4) `constant_time_eq`
early-outs on length mismatch (`:534-537`) — benign here (fixed
64-hex length is public, equal-length comparisons are full-loop).
Status: Confirmed (code).
User impact: A malicious neighbour app gains a reliable
" Todnet is running on this phone, on this port, at this time"
oracle by scanning loopback — useful targeting for SEC-A-05-style
abuse and traffic-analysis timing — but no control-plane access:
every `/api/*` route still demands the unknown token. If the token
*is* ever disclosed (XSS in the UI, a future bridge bug, a debug
build), it is valid until the runtime restarts and authorises
everything including settings rewrites and `/api/open-url`.
Suggested fix: Split the boot secret from the API token (one-time
or short-lived boot value kept native-side; inject the API token
via `evaluateJavascript` after load rather than in served HTML);
serve a token-less HTML shell; rotate the API token on logout/
account switch. Effort: M | Risk: touches both shells' bootren;
Android's current flow is the template. | Verify (device): port
scan from a second app — asset fetches must still not yield a
token; token from a previous runtime must 401 after restart.

ID: SEC-A-07 | Platform: Android | Severity: Low
Evidence: The ongoing notification is built with no visibility
setting (`TodnetVpnService.java:75-90` — grep: 0 `setVisibility`/
public-version calls in `apps/android`), so it takes the platform
default (public on the lockscreen). Its text is the exit country
name when connected (`:269-276`, from `/api/status` `location.
countryName`), else "Protected"/"Connecting…" (`res/values/
strings.xml:6-7`), under the fixed title "Todnet connected"
(`strings.xml:5`). The channel is `IMPORTANCE_LOW` with badge off
(`:64-73`), which limits prominence, not lockscreen readability.
Status: Confirmed (code); exact lockscreen rendering is
device/ROM-dependent.
User impact: Anyone holding or glancing at the locked phone learns
that Todnet is running/connected and which exit country the user
chose — a small but real disclosure for a user whose threat model
includes a border search, an abusive partner, or a shared-device
shoulder-surf. No email, exit IP, host, or quota is ever placed in
the notification or the QS tile (tile carries only a 0–3 state
code, `lib.rs:363-381` — Checked-OK), so this is metadata, not
identity.
Suggested fix: `setVisibility(Notification.VISIBILITY_PRIVATE)`
with a generic public version ("Todnet — Protected"), keeping the
country text on the unlocked shade only if desired. Effort: S |
Risk: none material. | Verify (device): lock the phone with the
tunnel connected to a non-domestic exit — lockscreen must not show
the country; unlock shade may.

ID: SEC-A-08 | Platform: Android | Severity: Low
Evidence: (1) `MainActivity.onCreate` (`:110-239`) never sets
`FLAG_SECURE` (grep: 0 hits in the tree) and never calls
`filterTouchesWhenObscured` — the WebView UI (account email +
quota in `/api/state` views, exit IP pill, Logs view, image
captcha surface) is therefore screenshot-able by any
MediaProjection-consented app and is captured verbatim into the
system Recents thumbnail. (2) The Logs view's Copy button places
every visible record (up to 1,000 rows, `app.js:1741-1744`) on the
clipboard (`app.js:1656`); at default level those rows include
destination authorities (SEC-A-09), and with verbose logging full
DNS names — clipboard content is then readable by whichever app
next takes focus / the IME. Diagnostics copy (`app.js:1519`) and
exit-IP copy (`app.js:1059`) are single-purpose and user-invoked;
the logs copy is bulk by default.
Status: Confirmed (absence + code paths).
User impact: On an unlocked/shared phone, a casual glance at
Recents or a screenshot-harvesting app obtains the user's email,
exit IP, and browsing-destination history that the rest of the
design works to keep out of logs; a single Copy tap arms the
clipboard with the same history for the next app the user pastes
into. Requires physical access or a consenting user action — hence
Low.
Suggested fix: `window.setFlags(FLAG_SECURE, FLAG_SECURE)` in
`onCreate` (accepting the loss of support screenshots — standard
for VPN/password apps), `filterTouchesWhenObscured(true)` for
overlay resistance, and scope the logs Copy to the filtered view
with a count in the button label. Effort: S | Risk: users can no
longer screenshot the UI for bug reports; route them to the
diagnostics copy instead. | Verify (device): Recents thumbnail is
blank; screenshot attempt via a test MediaProjection app yields
black; logs copy reports its row count.

ID: SEC-A-09 | Platform: Android | Severity: Low
Evidence: Shared-core default-level logging persists destination
authorities: Android TUN refusal lines at throttled INFO/WARN carry
`{authority}` and client (`tun/android.rs:533-545`), connect INFO
carries the edge host (`engine.rs:1370-1372`), and `/api/state`
route events carry targets (`engine.rs:482`). DNS names are the
correct exception — redacted unless verbose (`tun/dns.rs:
402-411,444-452`). Android deltas: the file sink is the *only* Rust
sink (no `add_sink` call on Android — Windows registers the UI
drain, `apps/windows/src/main.rs:303`; Android enables only the
file at `lib.rs:561-569`), written `0600` (`log.rs:189-206`) under
the backup-excluded `files/todnet/`; but Rust `eprintln!` sites
(`lib.rs:529,556,590`) and the panic hook's `eprintln!`
(`log.rs:315`) go to stderr → logcat, and Java `Log.e/w` calls with
throwables (e.g. `secretEncrypt failed`, `TodnetVpnService.java:
208,224`; startForeground `:103`) likewise. Other apps cannot read
another app's logcat on modern Android, but a user-shared
bugreport bundles all of it.
Status: Confirmed (code).
User impact: Sharing a bugreport — the natural support flow when
something breaks — discloses recent destination IPs, edge hosts,
timing, and any panic payloads, even though credentials/emails stay
out (SEC-W Checked-OK transfers for those). The `app.log` file
itself is hard for an unprivileged user to extract from a release
build (private dir, `debuggable=false`), which mitigates versus
Windows; verbose mode additionally persists full DNS names by
design.
Suggested fix: Gate authority strings in default WARN/INFO flow
logs behind the verbose flag exactly like DNS labels (log flow-id
+ status only); drop the Android `eprintln!` sites in favour of
the log ring/hook (keep stderr only for the pre-logging fatal
paths, with sanitised messages). Effort: S | Risk: poorer default
diagnostics; flow-ids still correlate. | Verify: default-level run
against a refusing destination — `app.log` must contain no
authority; `adb logcat` during boot faults shows no token-shaped
payloads.

ID: SEC-A-10 | Platform: Android | Severity: Low
Evidence: `webView.addJavascriptInterface(new TodnetBridge(),
"TodnetAndroid")` is attached unconditionally at creation
(`MainActivity.java:138`), before any origin is established, and is
never removed. The bridge surface itself is small
(`setLightSystemBars`, `ensureVpnPermission`, `haptic` —
`:62-108`; none returns the token, connects, disconnects, or reads
state), and navigation is now tightly gated: only
`http://127.0.0.1:<serverPort>` loads in-frame, external http(s)
main-frame navigations leave via `ACTION_VIEW`, everything else is
blocked (`:159-179` — the prior CODE_REVIEW P2 shape is fixed).
Residual exposure: the bridge remains callable in the
`loadData` error pages (`:148-154,227-232`, data-origin documents
with an escaped error description) and in any future document the
WebView is made to load; `ensureVpnPermission` from any script in
the WebView can raise the system VPN-consent dialog and start the
service (`:85-97`), i.e. consent-dialog spam plus haptic/bar
nuisance from compromised content, though the system dialog itself
still requires a human tap.
Status: Confirmed (code); exploitable impact requires a separate
XSS/navigation bug — defence-in-depth only.
User impact: Today: none directly (trusted embedded UI only,
`innerHTML`-free per SEC-W's grep + the node regression test).
If UI XSS ever ships, the attacker inherits bridge-driven consent
prompts on top of the DOM API token (SEC-A-06) — the bridge must
never grow a connect/token method without origin re-validation.
Suggested fix: `removeJavascriptInterface("TodnetAndroid")` on
error/data pages and re-attach only from `onPageFinished` when the
URL is exactly the trusted loopback origin. Effort: S | Risk:
none (bridge methods are already no-ops off the trusted page in
practice). | Verify (device): trigger the error page; from its
context `window.TodnetAndroid` is undefined; normal UI bridge
(haptics/bars/permission) still works.

---

## Checked and OK (verified sound — do not re-investigate)

- **Local API gate (shared, effective on Android):** loopback-only
  bind (`server.rs:2647`), 244-bit per-runtime token (`:349-355`),
  constant-time compare (`:534-543`), exact Host + Origin-when-present
  (`:514-530`); no CORS, no WebSocket/SSE routes (router `:395-434`).
  Android adds the boot gate and removes the token file (§SEC-W-01
  detail). Tests pass (Measured). No unauthenticated or cross-origin
  read of `/api/*` was found on either platform.
- **No token/port on disk or in URLs on Android:** no `api-token`
  file (`server.rs:2650-2653` cfg), no port file (grep 0), JNI-only
  transport (`lib.rs:326-346,617`), URL carries only `?native=1`
  (`MainActivity.java:214`). The Java poller sends the token as a
  header to loopback only (`TodnetVpnService.java:254-256`).
- **TUN routing while established (code-proven):** atomic
  `0.0.0.0/0` + `::/0` + ULA + DNS `198.18.0.2` + MTU in one
  `establish()` (`TodnetVpnService.java:140-156`); self-exclusion
  via `addDisallowedApplication` (`:148-155` — failure is logged and
  establishment proceeds, which fails *closed* for control traffic:
  unprotected Guardian/probes would loop into the TUN and be
  tunnelled/refused, never egress physically; the edge socket is
  protect-or-fail regardless — REL-A-05 agreed); during rebuild the
  TUN, listeners and sysproxy are untouched and flows fail closed
  in `dial_tunnel_flow` (`engine.rs:1988-1991,458-499`); DNS port-53
  (any dest) is relayed in-tunnel (`tun/android.rs:494-497,
  621-626`), non-DNS UDP refused with ICMP, tunnel-subnet
  destinations refused (`:482-493`), TCP/IPv6 sinkholed locally
  (`:474-481`). No RFC1918 exclusion routes exist, so LAN traffic is
  tunnelled (availability cost), never leaked direct.
- **Bypass inertness fails safe on Android:** process attribution
  returns empty off-Windows (`process_bypass.rs:214-217,328-331`),
  so `exe_for_tuple` never matches and TUN bypass never fires
  (REL-A-08); the settings UI hides both bypass blocks on Android
  (`app.js:1553-1554`). Latent warning filed in the SEC-W table:
  Android's dedicated `dial_direct_bypass` (`engine.rs:240-305`)
  lacks `direct_dial`'s any-private-answer refusal — must be fixed
  before any future attribution implementation enables it.
- **TLS everywhere, fail-closed (shared stack, Android deltas
  checked):** control plane webpki roots + ALPN `http/1.1` +
  `no_proxy` + 30 s timeout (`tls.rs:17-32`, `tod-auth/src/lib.rs:
  30-36` — and, as SEC-W-07 notes in reverse, Android app processes
  have no attacker-settable proxy/env); MASQUE edge webpki + TLS
  1.2/1.3 + ALPN `h2` enforced (`masque.rs:374-393,609-614`); DoH
  same + ALPN enforced (`tun/dns.rs:1069-1107`); **user-installed
  CAs are not trusted by the Rust stack** (bundled webpki roots
  only) — a portal/evil-twin with a user CA cannot MITM Guardian,
  FxA, edge, or DoH. No pinning (normal). Java/WebView side:
  `network_security_config.xml` permits cleartext to `127.0.0.1`
  only, base config denies (`res/xml/network_security_config.xml:
  4-9`), no user-cert anchors declared; WebView mixed content is
  `NEVER_ALLOW` (`MainActivity.java:133`). A captive portal can
  spoof DNS answers for control hosts but TLS verification fails
  the connection closed (REL-A-04's availability bug, not a leak).
- **WebView hardening (current tree):** JS on, DOM storage on
  (localStorage holds theme/lang/favourites only — SEC-W),
  `allowFileAccess`/`allowContentAccess`/
  `allowFileAccessFromFileURLs`/`allowUniversalAccessFromFileURLs`
  all false, mixed content never, zoom off
  (`MainActivity.java:124-137`); navigation confined to the exact
  loopback origin (`:159-179`); error descriptions HTML-escaped
  (`:145-154`); `setWebContentsDebuggingEnabled` gated on the
  `FLAG_DEBUGGABLE` application flag (`:121-123`) **and** the
  manifest hard-codes `debuggable=false` (`AndroidManifest.xml:22`,
  measured false in the shipped APK) — a debug-signed/debuggable
  release cannot be produced by `build-apk.ps1` (release keystore
  required `:28-32`, passwords via env never argv `:212-225`,
  v2+v3 signing + verify `:225-238`; CI `android-release` decodes
  the keystore from secrets, `ci.yml:207-252`). No
  `innerHTML`/`document.write` in `ui/` (node regression test).
- **Exported-component and intent posture:** MainActivity exported
  (launcher) but reads no intent extras/action and has no
  `onNewIntent` — a foreign app launching it only foregrounds the
  user's own UI; no external trigger for connect/disconnect exists.
  TileService exported with `BIND_QUICK_SETTINGS_TILE` (system-only
  binding; `onClick` reachable only via QS). VpnService
  `exported=false` + `BIND_VPN_SERVICE` (`AndroidManifest.xml:
  49-58`, measured in APK) — other apps cannot start/stop it, and the
  `ACTION_STOP_FOREGROUND` action string (`TodnetVpnService.java:
  46,385-393`) is unreachable externally (and self-ignores while a
  tunnel is active anyway). Both `PendingIntent`s (notification,
  Builder configure-intent) are explicit + `FLAG_IMMUTABLE`
  (`:78-80,134-136`). Permission set is minimal (4 permissions,
  Measured) — no `QUERY_ALL_PACKAGES`, no `WAKE_LOCK`, no boot
  receiver, no alarms; `POST_NOTIFICATIONS` is requested at connect
  time via the bridge, not at boot (`MainActivity.java:72-83`), and
  denial is non-fatal (`:332-334`). FGS type `specialUse` with the
  required subtype property (`AndroidManifest.xml:51-55`), runtime
  type passed on API 34+ (`TodnetVpnService.java:96-100`).
- **Credential-at-rest (outside SEC-A-03's windows):** tokens never
  in `accounts.json` (blanked on save, secrets first,
  `accounts.rs:210-233`; legacy plaintext migrated+erased incl. the
  crash-mid-migration case, `:116-156`, tests pass); secret
  filenames are SHA-256(email) (`secrets.rs:109-119`); atomic writes
  are `0600` *before* rename on Unix/Android (`atomic.rs:41-45`);
  `app.log` is `0600` from creation (`log.rs:189-206`); data dir is
  `getFilesDir()/todnet` app-private (`lib.rs:510-512,683-706`,
  `appdir.rs:29-37`) — no external-storage/sharedpref paths used
  (grep 0). `service` unregistration clears hooks before use-after-
  free (`lib.rs:244-260` ordering is correct, modulo SEC-A-03).
- **Backup posture:** `allowBackup=false` (manifest `:17`, measured
  in APK) plus belt-and-braces exclusions of `todnet/`, `app_webview`,
  sharedpref, database, cache in *both* `backup_rules.xml` and
  `data_extraction_rules.xml` (cloud **and** device-transfer) — all
  Rust state (accounts, KS1/plaintext secrets, settings, logs)
  lives under `files/todnet/` and is excluded twice over. Keystore
  keys are device-bound and non-migratable regardless, so even a
  hypothetical blob leak via D2D would be inert on the new device.
  Caveat, not a finding: whether `domain="file" path="app_webview"`
  matches the provider's actual data path needs one device
  `bmgr`/D2D check (Open Q4); residual contents there are
  low-value (no-store HTML, public assets, theme/favourites).
- **Secrets hygiene in logs/errors (shared, transfers):** pass log
  redacted, `Debug` impls redact tokens, API request log excludes
  bodies/queries (`server.rs:477-494`), `/api/metrics` excludes
  emails/tokens/hosts (`:2216-2239`), `/api/diagnostics` emits
  paths/versions/endpoints only (`:2242-2269` — the full private
  `app.log` path it prints is the mildest disclosure, inside the
  token gate). No password/token/email found in any log call site
  reviewed. `/api/open-url` is scheme/control-char/length validated
  (`server.rs:1456-1481`) and the Android JNI opener uses the
  ApplicationContext global ref (`lib.rs:478-501`, `server.rs:
  1526-1582`) — token-gated, so on Android it cannot be reached by
  a foreign origin/app (contrast SEC-W-01's elevated Windows case).
- **Guardians/edge binding (shared):** the proxy pass is sent only
  to an edge host exactly matching the Mozilla snapshot
  (`server.rs:1374-1385` per SEC-W); edge socket protect-before-connect
  + re-protect after TUN-up/rebuild (`masque.rs:331-339`,
  `engine.rs:1455-1458,2156`). DoH queries travel *inside* the
  tunnel to Mozilla/Cloudflare (fallback Google) with names
  redacted at default log level; a user-configured custom DoH host
  is hostname-validated (`settings.rs:327-335`) and TLS-verified
  like the defaults (`tun/dns.rs:1069-1107`) — operator choice is
  the user's explicit setting.
- **502 handling (Lead a, security slice):** covered above — no
  credential/body leak to the requesting app (generic failure),
  capped reason capture from the TLS-authenticated edge only, no
  direct fallback on refusal (`masque.rs:1118-1153`,
  `engine.rs:589-595`).

## Cross-references (one line each, outside this lens)

- REL-A-01 → SEC-A-01: process-death kill-switch evaporation (the
  security consequence of the reliability shape); REL-A-07's retained
  `last_config`/`last_pass` in memory is folded into SEC-A-01.
- REL-A-04 (captive portals invisible to `network_available`): availability
  only — TLS/webpki makes portal impersonation fail closed (Checked-OK).
- REL-A-05 (self-exclusion failure establishes anyway): fails closed
  for privacy (control traffic loops into the TUN), availability cost
  only — agreed, no security finding.
- REL-A-08 → bypass inertness fails safe (Checked-OK) + latent
  private-IP warning for any future implementation.
- REL-A-09 / REL-W-06 (502 rotation/surfacing): Lead (a) — no leak;
  surfacing stays theirs.
- REL-A-13 / SPD-A-08 (TCP-v6 refusal shape): Lead (b) — refusal is
  local and leak-free; timing is theirs.
- RES-A-02 (5 s poller + JNI token per iteration): the token crosses
  JNI every 5 s into a fresh Java String (`TodnetVpnService.java:
  249`) — same-process only, no new exposure; caching it (their fix)
  must not persist it to disk.
- SPD-A-05 → SEC-A-02: proxy mode routing nothing is their speed
  fact; the kill-switch-expectation gap is this report's half.
- SEC-W-05 → Android TUN immune (`dial_tunnel_flow`); SEC-W-06 →
  SEC-A-05 (proxy-mode residual); SEC-W-08 → SEC-A-09;
  SEC-W-10 (logout retains secrets) applies unchanged — "sign out"
  on Android likewise leaves KS1/plaintext secrets on disk until
  account removal, with no biometric gate (inside SEC-A-03).

## Open questions (need user's device — exact recipes)

1. **SEC-A-03 prevalence:** clean install → sign in *without*
   granting VPN consent → connect (grant consent) → force-stop →
   relaunch via launcher, then via QS tile, then with Always-On
   enabled. Record signed-in/connect state each time, and (debug
   build only) whether the secret blob begins `KS1` or `{`. This
   decides whether plaintext-at-rest is the common case or a corner.
2. **IPv6 sinkhole on this OEM (Lead b):** dual-stack Wi-Fi, connect
   TUN, then (user-run) `ip -6 route`/`dumpsys connectivity`
   capture showing `::/0` via the VPN interface for the personal
   profile; visit an IPv6-test page (expect IPv4-only result);
   repeat from the work profile / a second user, and after a
   Wi-Fi→LTE handover. Any physical v6 egress = a new finding.
3. **SEC-A-01 window:** kill switch on + connected; force-stop;
   timestamp (logcat/`dumpsys`) the interval until routes return /
   service restarts; repeat with Always-On on and off. Also ×5
   revoke-by-another-VPN to confirm SEC-A-01's false-blocked shape.
4. **Backup/D2D proof:** `bmgr backupnow org.todnet.rust` (or a
   cable D2D transfer to a second device): confirm no `todnet/`
   files and no `app_webview` payload arrives; confirm
   `run-as org.todnet.rust` is denied on the release build.
5. **Loopback reachability (SEC-A-05/06):** from a minimal test app —
   (i) with `INTERNET`, (ii) with *no* permissions — scan
   `127.0.0.1` ephemeral ports for the 403-empty/401 signature,
   fetch a JS asset unauthenticated, and (proxy mode) attempt an
   unauthenticated SOCKS CONNECT. Record which succeed.
6. **SEC-A-04 handover:** from blocked state, tap Connect while the
   user captures `dumpsys connectivity` — measure any physical-
   default-route interval; repeat with a second `establish()`
   fault-injected (debug build) to size the failure window.
7. **Metered/validated deltas:** on cellular, check whether the VPN
   network reports metered (Data Saver treatment) despite the
   no-`setMetered` comment (`TodnetVpnService.java:126-127`), and
   whether `setUnderlyingNetworks(null)` during handover
   (`:345-348,362-369`) ever routes protected sockets via a
   non-default network. Privacy impact expected Low either way.
8. **Notification/lockscreen (SEC-A-07)** and **Recents (SEC-A-08):**
   lockscreen capture with a foreign-country exit connected;
   Recents thumbnail check. One screenshot each (redact account
   identifiers before sharing) settles both severities.

*End of report 08. All line references verified against the working tree
this review. Claims needing a handset are marked Likely/Hypothesis with
recipes; nothing above invents a device measurement.*
