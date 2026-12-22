# Todnet review findings — fix checklist

Canonical findings from `FINAL_REPORT.md` (120 merged from 192 raw). Tree: branch `fix/review-findings`, checkpoint `e9aad6f` (pre-existing v1.3.17 tree + review reports; no secrets/build outputs — staged-file and secret-pattern scan clean).

## Baseline (before any fix, checkpoint `e9aad6f`)

- Rust host lib tests: `cargo test -p tod-core -p tod-api -p tod-net --lib --locked` — **91 passed** (22 tod-core / 21 tod-api / 48 tod-net), 0 failed.
- JS tests: `node --test ui/tests/regressions.test.mjs` — **19 passed**, 0 failed.
- Windows build: `cargo build --release -p todnet-windows --locked` — **passes**.
- Android build: `cargo check -p todnet-android --target aarch64-linux-android --locked` — **passes** with NDK 26.1 clang on PATH (fails without it: `failed to find tool clang.exe` — environment, not code). Full APK (`tools/build-apk.ps1`) not run: signing env vars (`TODNET_ANDROID_*`) absent in this shell; password files were not read.
- Nothing already failing in tests/builds above.

## Work order

First, in order: **SEC-W-01, REL-W-01, REL-W-02, REL-W-03, PLT-A-01** (REL-W-03 is an alias inside canonical UX-W-01, so that canonical is done at that slot). Then Phase 0 → 1 → 2 → 3. Within a phase: severity, then priority area (REL>PLT>SPD>RES>SEC>UX>CQ), then dependencies noted in the area report.

Statuses: TODO / DONE / DONE-NEEDS-DEVICE-TEST / NOT-REPRODUCED / BLOCKED / NEEDS-DECISION. `commit` column records the commit **message** (per instructions), not the hash.

## Phase 0

| # | Finding | Sev | Plat | Short title | Status | Commit | How verified |
|---|---|---|---|---|---|---|---|
| 1 | REL-W-04 | High | W | Second `--headless` runs recovery before single-instance mutex, strips live tunnel's protections | DONE-NEEDS-DEVICE-TEST | fix(REL-W-04): headless claims single-instance mutex before recovery | windows release build passes; mutex/recovery order code-verified (acquire_single_instance_wait ZERO at run_headless top, guard held for lifetime); refusal test in MANUAL_TESTS (not run live: headless recovery must not touch this machine) |
| 2 | SPD-W-02 | High | Both | Serial connect phases; Windows warm-cache loop every connect is pure overhead normally; unguarded edge DNS | DONE-NEEDS-DEVICE-TEST | fix(SPD-W-02): background control-plane warm; 5s edge DNS cap | 94 Rust tests pass (new normalize/resolution-cap test); windows release + android check build; live connect timing not measured (code-derived before/after in MANUAL_TESTS) |
| 3 | RES-W-01 | High | Both | Flag background: 30 fps canvas + backdrop blur continuously while visible and connected | DONE-NEEDS-DEVICE-TEST | fix(RES-W-01): 12fps flag cap, integer shade keys, single DPR, no flag-active blur | JS 21/21 (new regression, red before); windows release + android check build; before/after code-derived in MANUAL_TESTS, CPU% not measured |
| 4 | CQ-A-03 | High | A | `ndk-context` `Once` + GlobalRef replacement → dangling context after stop/start; Activity-fallback leak | DONE-NEEDS-DEVICE-TEST | fix(CQ-A-03): single-assignment context GlobalRef; no Activity fallback; open-url readiness guard | android cargo check passes (android cfg compiled); tod-api 21 host tests pass; device cycle test in MANUAL_TESTS |
| 5 | CQ-W-01 | High | Both | `accounts.save()` discarded after FxA token rotation (login/refresh) → silent permanent sign-out; Android encrypt-failure silently plaintext | DONE-NEEDS-DEVICE-TEST | fix(CQ-W-01): propagate token-save failures; Android protect fails closed when hook present | 95 Rust tests pass (new save-failed mapping test); windows release + android check build; hooks-absent boot window remains SEC-A-03 (Phase 1); fault-inject steps in MANUAL_TESTS |
| 6 | REL-W-07 | Medium | Both | `Disconnecting` declared/handled but engine never assigns it; teardown shows Connected | DONE | fix(REL-W-07): publish Disconnecting at disconnect entry; gate rejects it | 96 Rust tests pass (new deterministic multi_thread test, red before: Disconnecting never published); windows release + android check build |
| 7 | RES-W-02 | Medium | Both | 1 s `/api/state` poll ships all ~33 locations every second; second independent session timer | DONE-NEEDS-DEVICE-TEST | fix(RES-W-02): omit unchanged locations by revision; drop duplicate session timer | 97 Rust tests pass (new state_omits_locations_when_revision_matches, red before); JS 21/21; windows release + android check build; live payload/GUI check in MANUAL_TESTS |
| 8 | CQ-A-11 | Medium | Both | `build-apk.ps1` fragilities: prerelease versionCode collision, silent readelf/zipalign fallback, lexical tool sort (+ CQ-W-13 regex) | DONE | fix(CQ-A-11): strict version validation, anchored version regex, version-sorted tools, readelf/P16 required | both scripts parse; scratch-copy run: 1.3.17-beta.1 throws at version gate, 1.3.17 passes gate (fails later at scratch cargo as expected); no Rust change |
| 9 | REL-W-16 | Low | W | Quit 8 s timeout exits regardless; proxy/DNS recovery deferred to next launch | DONE-NEEDS-DEVICE-TEST | fix(REL-W-16): synchronous proxy/DNS recovery on quit timeout | windows release build passes; recovery calls mirror WM_ENDSESSION handler; live VM test in MANUAL_TESTS (not run here: recovery must not touch this machine) |
| 10 | REL-W-17 | Low | Both | Stale exit IP/country/latency shown during rebuild verification (copyable) | DONE-NEEDS-DEVICE-TEST | fix(REL-W-17): clear stale exit fields at death and publication | 98 Rust tests pass (new clear_stale_exit_fields test); windows release + android check build; poll-during-rebuild recipe in MANUAL_TESTS |
| 11 | PLT-W-10 | Low | W | Tray 6 s notice expiry never scheduled → tooltip sticks indefinitely | DONE-NEEDS-DEVICE-TEST | fix(PLT-W-10): schedule delayed TrayWake at notice expiry | windows tests 6/6 pass (new notice_expired boundaries); windows release build; VM hover test in MANUAL_TESTS |
| 12 | SEC-A-07 | Low | A | Foreground notification defaults public on lockscreen (shows connected + exit country) | DONE-NEEDS-DEVICE-TEST | fix(SEC-A-07): private lockscreen visibility with generic public version | Java compiles (aapt2 R + javac); lockscreen rendering needs device (MANUAL_TESTS) |
| 13 | UX-W-15 | Low | Both | Signed-out Settings/Logs tabs silently reroute to VPN view | DONE-NEEDS-DEVICE-TEST | fix(UX-W-15): locked signed-out tabs with explanatory toast | JS 22/22 (new regression); windows release + android check build; signed-out click check in MANUAL_TESTS |
| 14 | CQ-A-12 | Low | A | Signing passwords accepted on command line/retained in env; `.gitignore` misses `*.p12`/`*.pfx` | DONE | fix(CQ-A-12): env-only signing passwords, cleared after signing; ignore *.p12/*.pfx | script parses; -StorePass now NamedParameterNotFound (CmdletBinding); git check-ignore hits dummy.p12/.pfx; CI unaffected (env-only already) |

## Phase 1

| # | Finding | Sev | Plat | Short title | Status | Commit | How verified |
|---|---|---|---|---|---|---|---|
| 1 | SEC-W-01 ⬆FIRST | Critical | W | API token served via `GET /` (any local/cross-user process) + plaintext `api-token` file; same token authorises elevated instance | DONE-NEEDS-DEVICE-TEST | fix(SEC-W-01): boot-header gate on all platforms; no GUI token file | unit: served_page_requires_the_boot_header (failed before: 200 vs 403; passes after); 91 Rust tests pass; windows release + android check build; GUI launch/focus/quit in MANUAL_TESTS |
| 2 | UX-W-01 ⬆FIRST | Critical | Both | Silent broken tunnel: `st.error` invisible while Connected; Windows forwarder death unnotified; Android shade says "connected" for every state | DONE-NEEDS-DEVICE-TEST | fix(UX-W-01): forwarder death notifies engine; degraded UI + truthful Android shade | JS 20/20 (new connErr regression, red before); Rust 93 pass; windows release + android check build; Java compiles via aapt2-generated R + javac; fault-injection steps in MANUAL_TESTS |
| 3 | REL-A-01 | High | A | Intended-connected not persisted: process death / system Always-on start never reconnects; revoke can false-publish blocked | DONE-NEEDS-DEVICE-TEST | fix(REL-A-01): persisted intended-connected marker, Always-on prompt promotion, revoke dedup | 99 Rust tests pass (new marker round-trip); Java compiles (javac); android cargo check passes; windows host check warning-free; device recipes in MANUAL_TESTS |
| 4 | REL-A-02 | High | A | QS tile cold-start cannot connect (never starts service/requests consent), silent 6 s failure; tile state mapping wrong | DONE-NEEDS-DEVICE-TEST | fix(REL-A-02): tile starts service + consent path, honest state/subtitle, delayed refresh | Java compiles (aapt2 R + javac all 3 files); no Rust change; force-stop tile test in MANUAL_TESTS |
| 5 | REL-W-01 ⬆FIRST | High | Both | Guardian pass fetch through dead TUN in rebuild/renewal (Windows pins only initial blocked connect; Android variant if self-exclusion fails) | DONE-NEEDS-DEVICE-TEST | fix(REL-W-01): pin control plane across rebuild/renewal; Android fail-closed self-exclusion | 92 Rust tests pass (new has_blocked_tun predicate); windows release + android cargo check pass; Java edit reviewed (standalone javac needs generated R, pre-existing); VM rebuild test in MANUAL_TESTS |
| 6 | REL-W-02 ⬆FIRST | High | W | `network_available` never set on Windows; >60 s outage/captive portal burns rebuild budget, no auto-retry | DONE-NEEDS-DEVICE-TEST | fix(REL-W-02): derive network availability on Windows; intended-config auto-retry | 93 Rust tests pass (new physical-availability predicate test); windows release + android check build; Wi-Fi off 70s + portal test in MANUAL_TESTS |
| 7 | REL-W-05 | High | Both | Kill-switch fail-open in proxy mode (apply failure stays Connected; Android proxy mode protects/routes nothing) | DONE-NEEDS-DEVICE-TEST | fix(REL-W-05): proxy-apply failure fails closed; Android kill requires TUN; settings coherence | 100 Rust tests pass (new settings coherence test); windows release + android check build; VM/device recipes in MANUAL_TESTS |
| 8 | REL-W-12 | High | Both | Settings snapshot at connect; kill-switch/bypass/etc. inert until reconnect while UI says "Saved" | DONE-NEEDS-DEVICE-TEST | fix(REL-W-12): live kill/bypass apply + requireReconnect surfacing + effective kill in status | 102 Rust tests pass (new requireReconnect HTTP test red-before + live-override precedence); JS 22/22; windows release + android check build; device recipes in MANUAL_TESTS |
| 9 | PLT-A-01 ⬆FIRST | High | A | `ACCESS_NETWORK_STATE` absent → network callback never registers (swallowed); `onLost` latch + no VALIDATED handling dormant behind it | DONE-NEEDS-DEVICE-TEST | fix(PLT-A-01): ACCESS_NETWORK_STATE, guarded onLost, VALIDATED budget-hold, 5m pause self-heal | Java compiles (aapt2 R + javac all 3 files; caught+fixed pushAvailability scope); Rust 93 pass; windows release + android check build; device recipes in MANUAL_TESTS |
| 10 | PLT-A-07 | High | A | First-connect dialogs stacked (notifications + VPN consent) with no priming; denial has no recovery path | DONE-NEEDS-DEVICE-TEST | fix(PLT-A-07): sequence notification-then-consent dialogs; denial notice + priming | JS 23/23 (new regression); Java compiles (javac); windows release + android check build; pending-persistence remains REL-A-12; device steps in MANUAL_TESTS |
| 11 | UX-W-02 | High | Both | Raw English engine/FxA strings reach toasts/UI (incl. FA); no stable error codes (stringly Rust→API→JNI→Java) | DONE-NEEDS-DEVICE-TEST | fix(UX-W-02): stable connect/FxA error codes localised at the JS boundary | 103 Rust tests pass (new connect_errors_carry_stable_codes, red before); JS 24/24 incl coded-error localisation EN+FA stubbed-fetch test; Java compiles; windows release + android check build; FA GUI check in MANUAL_TESTS |
| 12 | UX-W-04 | High | Both | Connecting shows no phase/elapsed; rebuild indistinguishable from first connect; possible 120 s hang | DONE-NEEDS-DEVICE-TEST | fix(UX-W-04): engine phase/reconnecting/connectingSince + elapsed/urgent-Cancel UI | 103 Rust + 25 JS tests pass (new phase rendering regression); windows release + android check build; blackhole-resolver recipe in MANUAL_TESTS |
| 13 | CQ-A-01 | High | Both | `panic="abort"` + log-mutex poison unwraps + JNI unwrap before panic hook → process (and TUN fd) death | DONE-NEEDS-DEVICE-TEST | fix(CQ-A-01): hook first, poison-tolerant log lock + hook recovery, documented abort trade-off | 104 Rust tests pass (new poison-then-log test; pre-existing hook test initially failed under poison, fixed by hook recovery); windows release + android check build; unwind-wrapper deferred per DECISIONS.md |
| 14 | REL-A-06 | Medium | A | Java `tunnelActive` never cleared by Rust disconnect → zombie sticky service, poller resurrects runtime | DONE-NEEDS-DEVICE-TEST | fix(REL-A-06): Rust-to-Java tunnel-closed callback; poller observes without booting; intent-based stickiness | 104 Rust tests pass; Java compiles (javac); windows release + android check build (caught+fixed PORT Option type); device recipe in MANUAL_TESTS |
| 15 | REL-A-08 | Medium | A | Android TUN bypass inert (process + domain); no platform split tunnelling (its UI-offers claim is outdated — see Adjudication) | DONE-NEEDS-DEVICE-TEST | fix(REL-A-08): Android domain-bypass pins + Builder package exclusion + manual package entry UI | 104 Rust + 26 JS tests pass (new bypass UI regression); Java compiles (javac); windows release + android check build; device exit-IP recipes in MANUAL_TESTS |
| 16 | REL-W-06 | Medium | Both | 502 Destination-IP/Port-Prohibited: no rotation counting, no surfacing, no negative cache | DONE-NEEDS-DEVICE-TEST | fix(REL-W-06): count + rotate-once + surface + 60s negative cache for Destination-Prohibited | 105 Rust tests pass (new prohibited_refusals_count_surface_and_cache, red before); windows release + android check build; edge-vs-destination device test in MANUAL_TESTS |
| 17 | REL-W-09 | Medium | Both | No overall connect deadline; cancel not raced vs TUN-start/DNS; cancel-teardown generation race | DONE-NEEDS-DEVICE-TEST | fix(REL-W-09): 100s connect budget with named phase, start_tun raced vs cancel, generation-scoped teardown | 106 Rust tests pass (new scoped_teardown_only_closes_owner_generation); windows release + android check build; blackhole-resolver recipe in MANUAL_TESTS |
| 18 | REL-W-10 | Medium | Both | Renewal ignores `Retry-After`, no offline gate; quota/429 surfaces later as generic edge error | DONE-NEEDS-DEVICE-TEST | fix(REL-W-10): honour Retry-After, offline-gated renewal, fail-fast rebuild with surfaced Guardian reason | 107 Rust tests pass (new guardian classification/delay test, red before); windows release + android check build; fake-Guardian recipe in MANUAL_TESTS |
| 19 | REL-W-11 | Medium | Both | Edge-rotation cooldown stamped before resolve (burned on abort); per-authority counter fragments in TUN | DONE | fix(REL-W-11): stamp rotation cooldown at close; aggregate egress-timeout counter | 108 Rust tests pass (new aggregate counter test; existing per-authority test still green) |
| 20 | PLT-A-09 | Medium | A | No prompt FGS promotion on connect initiation; pre-tunnel window killable by platform/OEM | DONE-NEEDS-DEVICE-TEST | fix(PLT-A-09): promote at connect initiation via Rust-to-Java hook; battery guidance row | 108 Rust + 27 JS tests pass (new battery-row regression); Java compiles (javac); windows release + android check build; lock-phone recipe in MANUAL_TESTS |
| 21 | PLT-W-03 | Medium | W | Autostart: installer Run value, in-app setting, headless hook three writers disagree | DONE-NEEDS-DEVICE-TEST | fix(PLT-W-03): reconcile autostart both directions; installer first-run seeding; headless hook | windows tests 6/6 + release build pass; installer marker code reviewed (ISCC not run here); VM matrix in MANUAL_TESTS |
| 22 | PLT-W-04 | Medium | W | Logon autostart is unelevated; TUN silently downgraded to proxy at auto-connect | DONE-NEEDS-DEVICE-TEST | fix(PLT-W-04): refuse unelevated TUN auto-connect with Error + tray notice (no silent downgrade) | 109 Rust tests pass (new unelevated auto-connect test; skips when elevated); windows release + android check build; VM logon recipe in MANUAL_TESTS |
| 23 | PLT-W-06 | Medium | W | Competing default route never checked at TUN start; sinkhole/teardown fallbacks resolve adapter by name | DONE-NEEDS-DEVICE-TEST | fix(PLT-W-06): warn on competing default routes at TUN start; if_index-addressed sinkhole/address paths | 109 Rust tests pass; windows release + android check build; two-VPN recipe in MANUAL_TESTS |
| 24 | PLT-W-07 | Medium | W | Tray Connect failures log-only/silent; tray strings English-only | DONE-NEEDS-DEVICE-TEST | fix(PLT-W-07): tray-connect failures surface (notice + window); Persian tray strings | windows tests 7/7 (new FA/failure-text tests); cargo check clean; release build passed pre-cleanup under old routine; VM tray recipe in MANUAL_TESTS |
| 25 | PLT-W-09 | Medium | W | Session/power events unhandled (WTS, `TaskbarCreated`, `QUERYENDSESSION`); headless has no wake hook | DONE-NEEDS-DEVICE-TEST | fix(PLT-W-09): WTS session events, TaskbarCreated tray re-assert, QUERYENDSESSION, bounded ENDSESSION, headless watcher | cargo check clean (fixed wndproc shim/CreateWindowEx/atoms); windows tests 7/7; VM recipes in MANUAL_TESTS |
| 26 | SEC-A-03 | Medium | A | Keystore plaintext fallback + boot-ordering gap → saved tokens commonly at rest in cleartext | DONE-NEEDS-DEVICE-TEST | fix(SEC-A-03): fail-closed Keystore protect, hooks registered at boot with static fallback | Java compiles (javac); tod-core 24 host tests pass; android cargo check passes; KS1-prefix device recipe in MANUAL_TESTS |
| 27 | SEC-A-04 | Medium | A | Blocked→reconnect handover closes old TUN before new establish (physical window ≤ ~6 s + failure) | DONE-NEEDS-DEVICE-TEST | fix(SEC-A-04): pre-establish replacement TUN before closing blocked fd (Android) | tod-net check clean + 59 tests pass; android aarch64 check passes; dumpsys route-capture recipe in MANUAL_TESTS |
| 28 | SEC-W-05 | Medium | Both | Direct-fallback during rebuild egresses physical (≤~60 s) with no "unprotected" surfacing | DONE-NEEDS-DEVICE-TEST | fix(SEC-W-05): surface direct-fallback egress as unprotected status + UI warning | tod-core 24 + tod-net 60 tests pass (new fallback-hook test, red before); JS 28/28; tod-api check + android check pass; kill-edge recipe in MANUAL_TESTS |
| 29 | SEC-W-07 | Medium | Both | Loopback endpoint env overrides inherited across elevation → Bearer token to local listener | DONE-NEEDS-DEVICE-TEST | fix(SEC-W-07): ignore endpoint env overrides while elevated; strip them on relaunch | tod-auth 10 + tod-core 24 tests pass (new elevation-aware endpoint test); todnet-windows check clean; capture-server recipe in MANUAL_TESTS |
| 30 | UX-W-08 | Medium | Both | Offline/boot renders signed-out gate or stale fake-Connected from last poll | DONE-NEEDS-DEVICE-TEST | fix(UX-W-08): booting surface, last-checked offline marking, offline CTA disable | node --check + JS 29/29 (new boot/offline guard test); boot/offline recipe in MANUAL_TESTS |
| 31 | CQ-A-04 | Medium | A | 8 empty/no-log Java `catch (ignored)` blocks; shallow log-and-proceed pattern | DONE | fix(CQ-A-04): log every previously-silent Java catch block | grep 'ignored' returns 0 in apps/android/java; javac compile clean (R + 3 Java files); poller failure logged once per streak, all load-bearing paths already surfaced by PLT-A-01/REL-A-05 |
| 32 | CQ-A-05 | Medium | A | JNI return-code conflation: toggle/state/boot failures indistinguishable from success | DONE-NEEDS-DEVICE-TEST | fix(CQ-A-05): encode JNI tile/boot outcomes; fail closed on promote; guard poller token | todnet-android android target check clean; javac clean; nativeConnectionState -1/0/1/2/3/4 + toggle -1 + tile error subtitle + poller token skip + startForeground fail closes tunnel + service boot demote + startService failure reported; device recipe in MANUAL_TESTS |
| 33 | CQ-A-07 | Medium | A | Service boot synchronous on main thread; poller thread never joined; unsynchronised `secretKey()` | DONE-NEEDS-DEVICE-TEST | fix(CQ-A-07): boot off main thread; join service threads; synchronize secretKey | javac clean; service boot on todnet-boot daemon worker; bounded interrupt+join for poller and boot threads in onDestroy; static synchronized secretKey; nativeApiToken moved off UI thread; UI-thread JNI holds documented; Rust spawn-handle storage remains CQ-W-11; device recipe in MANUAL_TESTS |
| 34 | CQ-A-08 | Medium | A | Pending Java exceptions not cleared on secret/appdir/open-url JNI paths | DONE-NEEDS-DEVICE-TEST | fix(CQ-A-08): clear pending JNI exceptions on all Android paths; fail boot on missing app dir | cargo check -p tod-api host + todnet-android aarch64-linux-android clean; call_service_secret/cached_method_id/app_files_dir/jni_open_url/nativeApiToken/nativeBypassPackages/register_service/get_java_vm/new_global_ref all clear+log; app_files_dir failure returns -1 with log instead of temp-dir fallback; fault-injection recipe in MANUAL_TESTS |
| 35 | CQ-W-04 | Medium | Both | Blocking synchronous saves under `inner`/settings locks stall the whole control plane | DONE | fix(CQ-W-04): move account/settings file writes off state lock and async workers | tod-api 27 tests pass incl. state_poll_does_not_wait_for_slow_account_save; all server account saves serialized by accounts_lock, re-snapshotted under lock, written via spawn_blocking; /api/state quota save uses same path; settings.save via spawn_blocking under settings_lock; no disk IO under inner or on Tokio worker; before/after request latency not measured in release, deterministic test proves state poll answers while save is blocked |
| 36 | REL-A-12 | Low | A | Pending-connect-after-consent lives only in JS; recreate loses it; `startService` failure reports success | DONE-NEEDS-DEVICE-TEST | fix(REL-A-12): persist pending connect across Android recreation and resume once | javac clean; node --check app.js clean; UI tests 30/30 pass incl. pending-connect recreation guard; pending-connect intent + notification->consent handoff stored in Java SharedPreferences; onPageFinished/maybeResumePendingConnect replays when consent granted; JS resume callback waits for first state load, connects exactly once, clears stored flag on consume/denial/sign-out; startService failures already report denial; device recipe in MANUAL_TESTS |

## Phase 2

| # | Finding | Sev | Plat | Short title | Status | Commit | How verified |
|---|---|---|---|---|---|---|---|
| 1 | SPD-W-01 | High | Both | Latency probe fidelity: DNS inside timed sequential probe, stale persisted snapshots, no dial-style race/filter/min-of-N | DONE | fix(SPD-W-01): split DNS from latency, race/min-of-2 probes, TTL-only latency at connect, strip persisted latency | before (review log): locations fetch 257-5125 ms (n=26), probe elapsed absent at default log; after: not measured on user resolver/edge paths (requires user machine) - unit: local probe returns >=1ms, race/global ordering tests, snapshot TTL/revision tests, persisted locations has no latencyMs and legacy file values discarded; tod-net 64 + tod-api 29 tests pass; verbose capture recipe in MANUAL_TESTS |
| 2 | RES-A-02 | High | A | Service poller does JNI + HTTP + unconditional `promoteForeground` rebuild every 5 s while connected | DONE-NEEDS-DEVICE-TEST | fix(RES-A-02): gate notification rebuilds, cache endpoint, adaptive service poll cadence | javac clean; JS 31/31 incl. poller guard test; promoteForeground skips unchanged title/text (isForeground gate), channel created once; poller caches port/token (no per-poll JNI), polls 15s connected / 5s transition / 30s idle with wake on lifecycle callbacks; on-device wakeup/startForeground count not measured here - recipe in MANUAL_TESTS (before arithmetic ~720 rebuilds/hour from review) |
| 3 | SPD-A-08 | Medium | Both | Android UDP refusal unthrottled + blocking emitter poll; TCP/IPv6 sinkhole refusal silent (Windows fast-fail OK) | DONE-NEEDS-DEVICE-TEST | fix(SPD-A-08): throttle Android UDP refusals to 200ms/flow and make emitter non-blocking | tod-net 65 tests pass (shared RefusalThrottle unit test incl. 200ms boundary); Android aarch64 cargo check clean; Windows path now uses same throttle helper; blocking 20ms x5 poll() removed from AndroidEmitter (single non-blocking write, drops on WouldBlock); on-device QUIC fallback/refusal-count measurement not measured here - recipe in MANUAL_TESTS |
| 4 | SPD-W-04 | Medium | Both | Peer `MAX_CONCURRENT_STREAMS` never read (local 128 queues to timeout); per-write `Bytes` copy | DONE | fix(SPD-W-04): clamp CONNECT stream gate to peer MAX_CONCURRENT_STREAMS, fail fast at limit | tod-net 68 tests pass (+3: gate peer-limit clamp/wake/zero, h2 driver mirrors server SETTINGS=2, open_tunnel StreamLimit fail-fast ~1s vs 5s session timeout); todnet-windows + tod-api + Android aarch64 cargo check clean; per-write Bytes copy remains (h2 0.4.20 SendStream<B:Buf> requires owned Bytes, no borrowed send_data; eliminating it needs owned-buffer relay split, not measured); edge SETTINGS value on real Mozilla edge not measured |
| 5 | SPD-W-05 | Medium | W | TUN route-install tail sequential (`route.exe` per pin/bypass domain) | TODO | | |
| 6 | SPD-W-06 | Medium | Both | Cold DoH serialises first lookup (CONNECT+TLS+H2+query); 90 s idle expiry re-colds it | TODO | | |
| 7 | SPD-W-07 | Medium | Both | Proxy-mode per-connection userspace hop; plain HTTP = one request per tunnel | TODO | | |
| 8 | RES-A-04 | Medium | Both | 30 s H2 PING = ~120 radio wakeups/hour idle (bytes negligible, radio tail is not) | TODO | | |
| 9 | RES-A-06 | Medium | Both | Unbounded per-flow tasks and default Tokio blocking pool; no caps (Android-shaped RES-W-09) | TODO | | |
| 10 | RES-W-03 | Medium | Both | Log `push`: `metadata()`+`flush()` per record under global mutex; eager `format!` at debug sites | TODO | | |
| 11 | SPD-W-08 | Low | Both | Exit probe systematically overstates RTT (cold DoH+TLS+HTTPS) and is unlabelled | TODO | | |
| 12 | RES-A-08 | Low | A | APK `.so` STORED uncompressed (measured 9.29 MB in 9.11 MiB APK): ~2× download for faster load | TODO | | |
| 13 | RES-W-05 | Low | W | Traywatch thread wakes 2×/s forever (status clone) even hidden/disconnected | TODO | | |
| 14 | RES-W-07 | Low | W | Per-flow full TCP-table snapshot + `OpenProcess` syscalls when process-bypass configured | TODO | | |
| 15 | RES-W-08 | Low | W | Synchronous pre-window recovery subprocesses can delay first paint on slow/AV machines | TODO | | |

## Phase 3

| # | Finding | Sev | Plat | Short title | Status | Commit | How verified |
|---|---|---|---|---|---|---|---|
| 1 | PLT-A-03 | High | A | Android lockdown ("Block connections without VPN") blocks unprotected control-plane/probe sockets | TODO | | |
| 2 | PLT-W-01 | High | W | Uninstall strands system proxy / NRPT / suppressed routes; no uninstall-time cleanup | TODO | | |
| 3 | PLT-W-02 | High | W | Different-admin elevation lands in wrong profile (signed-out app, wrong HKCU hive) | TODO | | |
| 4 | SPD-W-03 | High | Both | ipstack 64 KiB window ceiling (u16, no scaling) caps single-flow TUN throughput at ~window/RTT | TODO | | |
| 5 | SEC-W-04 | High | W | Elevation via `runas` from a writable path with no path/signer verification | TODO | | |
| 6 | UX-A-04 | High | A | Host disables pinch zoom; font-scale change recreates Activity and loses UI state (Windows half remains Hypothesis) | TODO | | |
| 7 | UX-A-05 | High | A | Touch targets <48 dp; landscape/tablet widths fall back to 26 dp desktop sizes | TODO | | |
| 8 | CQ-W-02 | High | Both | No tests for connect/rebuild/renewal/TUN lifecycle, Android cfg, JS DOM, or smoke depth | TODO | | |
| 9 | PLT-W-05 | Medium | W | System-proxy apply clobbers PAC/per-protocol/ProxyOverride; restore overwrites mid-session drift | TODO | | |
| 10 | SEC-W-06 | Medium | Both | Unauthenticated loopback SOCKS5/HTTP listeners (Android: proxy-mode residual) | TODO | | |
| 11 | SEC-W-08 | Medium | Both | Destination authorities + exit IP persisted in default-level logs | TODO | | |
| 12 | SEC-W-09 | Medium | W | Bypass pins punch session-long physical holes for shared IPs; stale pins after CDN moves | TODO | | |
| 13 | UX-A-06 | Medium | A | Back handling desyncs JS view from WebView history → a dead back press | TODO | | |
| 14 | UX-A-08 | Medium | A | Native surfaces follow OS locale, UI follows in-app language; English literals in Java | TODO | | |
| 15 | UX-A-10 | Medium | A | IME/OTP: no `one-time-code` autocomplete, tab bar can stick hidden, no enterkeyhint | TODO | | |
| 16 | UX-A-11 | Medium | Both | Phone captcha: cannot enlarge, IME covers centred modal, wrong-answer copy promises a new image | TODO | | |
| 17 | UX-W-05 | Medium | Both | Locations loading rendered as empty; client 20 s timeout vs server 45 s fetch | TODO | | |
| 18 | UX-W-07 | Medium | Both | Error-notice actions offer wrong remedies (quota→Locations; not-signed-in→no Sign-in) | TODO | | |
| 19 | UX-W-09 | Medium | Both | Contrast: light accent 4.30:1 and hover 3.56:1 fail AA (computed); flag-glass secondary text worst-case ~3.42:1 | TODO | | |
| 20 | UX-W-10 | Medium | Both | Screen-reader/keyboard: form errors unannounced, danger-button pre-focused, no selected-state semantics, account name collapses (A) | TODO | | |
| 21 | UX-W-11 | Medium | Both | Quota reset date / as-of time never shown; no low-quota warning | TODO | | |
| 22 | UX-W-17 | Medium | Both | Theme flash at boot; Android OS night flip never re-syncs system bars/background | TODO | | |
| 23 | CQ-A-10 | Medium | A | Release job `--clobber` of `SHA256SUMS.txt` silently drops Windows hash entries | TODO | | |
| 24 | CQ-A-13 | Medium | A | Tunnel constants duplicated Java↔Rust; dead Java/Rust code; triplicated `loadLibrary` policies | TODO | | |
| 25 | CQ-W-06 | Medium | W | Non-hermetic live-OS tests (adapters, gateway, live PID attribution) | TODO | | |
| 26 | CQ-W-07 | Medium | W | No self-update and no in-app update prompt; manual zip/setup replacement only | TODO | | |
| 27 | REL-W-14 | Low | Both | IPv6 sinkhole: Windows installs after IPv4 route + stale `ipv6Unprotected`; Android TCP-v6 refusal silent | TODO | | |
| 28 | REL-W-15 | Low | Both | Rebuild budget overruns by up to ~35 s (checked after attempt); no jitter; sleep not cancel-selective | TODO | | |
| 29 | REL-W-18 | Low | W | Restore snapshots fail oppositely: killswitch file deleted on failure; proxy file kept forever, no repair UI | TODO | | |
| 30 | REL-W-19 | Low | W | Elevation handover fixed 2 s sleep; slow machines can bounce the new copy off the mutex | TODO | | |
| 31 | PLT-A-11 | Low | A | `configChanges` gaps (fontScale/locale recreate); no WebView state save/restore | TODO | | |
| 32 | PLT-A-13 | Low | A | Private DNS (DoT) neither handled nor detected; strict-mode outcome OEM-dependent | TODO | | |
| 33 | PLT-W-08 | Low | W | Tray icon binary: blocked/connecting/error all show the disconnected fox | TODO | | |
| 34 | PLT-W-12 | Low | W | Window geometry: maximized state not persisted; off-monitor centre discards saved size | TODO | | |
| 35 | PLT-W-13 | Low | W | Frameless window: no Snap Layouts/Alt+Space; OS Close hides to tray instead of quitting | TODO | | |
| 36 | PLT-W-14 | Low | W | Tray icon sized by system DPI only; no `WM_DPICHANGED` refresh | TODO | | |
| 37 | PLT-W-15 | Low | W | WebView2 gate mismatch: installer checks key-exists, app requires `pv` value; offline dead-end | TODO | | |
| 38 | PLT-W-16 | Low | W | Installer upgrade `Sleep(1000)` vs 8 s quit budget; silent downgrade over newer exe | TODO | | |
| 39 | RES-W-06 | Low | W | Two WebView2 profiles on dev host (~107 MB measured); no size bound or cleanup | TODO | | |
| 40 | RES-W-10 | Low | W | Binary lean (measured 8.71 MB exe / 4.36 MB zip); current installer size unmeasured | TODO | | |
| 41 | SEC-A-06 | Low | A | Android token residuals: boot secret = API token (no rotation), unauthenticated assets fingerprint the port | TODO | | |
| 42 | SEC-A-08 | Low | A | No `FLAG_SECURE` (screenshots/Recents leak UI); bulk logs copy arms clipboard with destinations | TODO | | |
| 43 | SEC-A-10 | Low | A | JS bridge attached unconditionally, incl. data/error pages | TODO | | |
| 44 | SEC-W-10 | Low | Both | DPAPI decryptable by same-user code by design; logout retains valid secrets on disk, no FxA revoke | TODO | | |
| 45 | SEC-W-12 | Low | Both | Router has no explicit body limit or login-attempt throttle | TODO | | |
| 46 | SEC-W-13 | Low | Both | Guardian pass JWT signature unverified locally; Hawk construction failure degrades to empty header | TODO | | |
| 47 | UX-A-14 | Low | A | Overscroll glow disabled; no pull-to-refresh | TODO | | |
| 48 | UX-A-15 | Low | A | Cold start is a blank themed screen with no mark/progress | TODO | | |
| 49 | UX-W-19 | Low | W | 760 px minimum window: topbar overflow arithmetic puts controls at risk | TODO | | |
| 50 | CQ-A-14 | Low | A | Minor JNI/threading notes (per-call attach, volatile check-then-act, inner-class bridge) | TODO | | |
| 51 | CQ-W-09 | Low | Both | Release profile lacks `overflow-checks`; httpproxy length sites not fully audited | TODO | | |
| 52 | CQ-W-11 | Low | Both | Renewal spawns before aborting predecessor; watcher/exit tasks fire-and-forget unstored | TODO | | |
| 53 | CQ-W-12 | Low | Both | `transport="h3"` passes settings validation but can never connect | TODO | | |
| 54 | CQ-W-15 | Low | W | DPAPI/registry `from_raw_parts` zero-length corners unaudited (discipline sound at audited sites) | TODO | | |
| 55 | CQ-W-16 | Low | Both | 3.3k-line hotspots (`engine.rs`, `server.rs`); `windows` crate features declared ×4 | TODO | | |

## Notes / engineering choices

- (recorded as work proceeds)
- **Gate #40 (after SEC-A-03):** `cargo test --workspace --locked` — 125 passed
  (26 tod-api incl. windows-crate tests counted separately: tod-api 26,
  tod-auth 9, tod-core 24, tod-net 59, todnet-windows 7), JS 27/27,
  Windows release build OK. APK build stops at the keystore-required gate
  (signing env absent in this shell — identical to baseline; password
  files were not read). No failure attributable to any fix commit.
- **Gate #50 (after REL-A-12, Phase 1 end):** `cargo test --workspace --locked` — 128 passed
  (tod-api 27 incl. CQ-W-04 test, tod-auth 10, tod-core 24, tod-net 60, todnet-windows 7),
  JS 30/30, `node --check` + javac clean, Android aarch64 `cargo check` OK,
  Windows release build OK (`cargo build --release -p todnet-windows`, 7m41s).
  APK build attempt (`tools/build-apk.ps1` with `ANDROID_HOME` set) stops at the
  release-keystore-required gate (`TODNET_ANDROID_KEYSTORE` absent in this shell —
  identical to baseline; password files were not read). No failure attributable
  to any fix commit. Phase 1 complete; next: Phase 2 `SPD-W-01`.
- Build routine (from fix #39): scoped check/test per touched crate,
  Android aarch64 check for cfg(android) code, javac-only for Java,
  node checks for UI-only; full gate every 10 fixes and at phase ends.
