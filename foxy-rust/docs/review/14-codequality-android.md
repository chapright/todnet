# Todnet — Code Quality / Testing / Release Review 14 (Android lens)

**Scope:** the Android shell as an engineering artifact — JNI panic/unsafe
surface, Java↔JNI↔Rust error handling, Java concurrency, Android test
coverage, and the APK build/sign/release workflow (`tools/build-apk.ps1`,
CI android jobs, keystore handling). Shared-core defects are refiled only
where Android changes the root cause or the blast radius, citing CQ-W
(13), REL-A (02), SEC-A (08), PLT-A (10), RES-A (06), UX-A (12). Review-only;
the only write is this report. No source changed, the tunnel was never
connected, no device/emulator was used, and no signing material was read
(existence only, per 00).

**Tree inspected:** HEAD `895f6d0`, workspace version 1.3.17, dirty tree
(52 `git status --porcelain` entries at review start). CI lives at the
git-root `.github/workflows/ci.yml`, not under `foxy-rust/`.

**Files reviewed (full or targeted reads as noted):**
`apps/android/src/lib.rs` (709 lines, full), `apps/android/src/main.rs`,
`apps/android/AndroidManifest.xml`, `MainActivity.java` (418, full),
`TodnetVpnService.java` (440, full), `TodnetTileService.java` (66, full);
`crates/tod-net/src/tun/android.rs` (642, full), `tun/mod.rs` Android
wrapper (`:923-994`), `crates/tod-core/src/{log.rs:260-339,secrets.rs:140-209,appdir.rs}`;
`crates/tod-api/src/server.rs` (save sites `:1004,1032,1093,1129,1150,1195,2565`,
`ensure_valid_auth_with`, `jni_open_url/init_android_context :1506-1582`,
`maybe_auto_connect :2609-2640`); `crates/tod-net` stringly-error sites
(engine `Result<_,String>` + `.map_err(to_string)`); workspace + android
`Cargo.toml` (release profile), `tools/build-apk.ps1` (243, full),
`.github/workflows/ci.yml` (252, full; android jobs `:43-96,:207-252`),
root + `foxy-rust/` `.gitignore`s.

**Skipped + reason:** `ipstack`/jni-crate internals (external — call sites
only, as in 03–13); `res/` icons/styles beyond manifest-relevant lines;
`ui/` beyond the JS-test inventory (CQ-W-14/UX-A own it); `Cargo.lock`
line-by-line; `dist/` contents (signing-material filenames taken from 00
§Scope by existence only); SEC-A's Keystore crypto internals (registration
lifecycle only here).

**Measured (read-only greps this review; host tests reused from 13, not re-run):**

| Measurement | Result |
|---|---|
| JNI entry points (`extern "system"` in `lib.rs`) | 14 (`:231,240,267,280,293,326,339,352,363,386,416,445,455,632`) |
| Production `catch_unwind` in workspace | **0** (only `log.rs:543` test probe) |
| `unsafe` blocks | `lib.rs` 6 lines (`:50,104,143,175,200,495`); `tun/android.rs` 7 lines, **0 unwrap/expect there** |
| Production `.unwrap()` in `lib.rs` | **1** (`:488`, the `getApplicationContext` fallback) — all other lock sites use `unwrap_or_else(into_inner)` |
| Java `catch` blocks | 22 total (MainActivity 4, TileService 3, VpnService 15); **8 empty/no-log `ignored`** (inventory in CQ-A-04) |
| `TODO/FIXME` in `apps/android` | **0** |
| Tests in Android code | `#[cfg(test)]` in `lib.rs`: **0**; in `tun/android.rs`: **0**; `apps/android/**/*test*` glob: **0 files** (no `test/` or `androidTest/`) |
| `accounts.save()` sites (`server.rs`) | 7: discarded at `:1004,.ok()`, `:1032,1129,1195,2565 let _ =`; checked at `:1093,1150` |
| `log.rs` lock unwraps | 13 production (`:128,139,147,151,159,176,181,186,232,240,328,409,453`) + 4 test |
| Host lib tests (reused from 13, not re-run here) | **91 passed** (tod-api 21, tod-core 22, tod-net 48), host cfg only |
| `.so` size (reused from 06) | 9,287,312 B — not remeasured |

**Explicitly not run:** any aarch64 build (CI's android job cross-compiles;
nothing here claims a local aarch64 result), any emulator/device install,
Android lint, and `cargo test` (13's 91-pass run is reused verbatim).
Gaps are stated per finding with recipes instead of invented numbers.

---

## Agreement / challenge vs CQ-W (13), from the Android side

| CQ-W | Android verdict | One-line why |
|---|---|---|
| 01 Discarded `accounts.save()` (`server.rs:2565/1004`) | **Agree — High stands, Android worse** | Same 5 discarded sites; on Android a "successful" save may be *plaintext* (SEC-A-03 hook-absent fallback) and a failed save is still dropped. CQ-A-02. |
| 02 No lifecycle tests | **Agree — worse** | Zero tests in lib.rs/android.rs/Java; CI android job is compile+clippy only. CQ-A-07. |
| 03 `log.rs` poison unwraps (13) | **Agree; release impact bigger, debug identical** | `panic="abort"` kills the whole Android process incl. the TUN fd (REL-A-01/SEC-A-01), not just a GUI. CQ-A-01. |
| 04 Blocking sync I/O under locks | **Agree; amplified** | 2 workers (RES-A-03) + `accounts.save()` runs a JNI Keystore call under `inner`. CQ-A-02 note. |
| 05 Stringly errors | **Agree; three-layer stringly here** | Rust `String` errors → JNI int/null/false codes → Java `JSONObject` literal state strings. CQ-A-06. |
| 06 Non-hermetic live-OS tests | **Disagree / N-A (inverse problem)** | No live-OS Android tests exist at all — the gap is absence, not hermeticity. |
| 07 No self-update | **Agree** | Sideloaded APK model has the same manual-update loop; an in-place upgrade kills the running process/tunnel (platform-normal, PLT-A Checked-OK). Not refiled; see CQ-A-09 for the release-side half. |
| 08 Smoke depth | **Agree; worse for Android** | Windows smoke asserts 2 things; the PR Android job never assembles/installs an APK and doesn't even compile the tile. CQ-A-07/08. |
| 09 No overflow-checks | **Agree (shared profile)** | Plus one Android truncating cast (`data.len() as i32`, `lib.rs:173` — unrealistic sizes only). Hypothesis, folded into CQ-A-01. |
| 10 `panic="abort"` amplifier | **Agree; Android is the worst case** | A panic on any JNI thread aborts the process that owns the kill-switch fd. CQ-A-01. |
| 11 Fire-and-forget task lifecycle | **Agree in shape** | JNI spawns (`lib.rs:255,305,396`) store no handle; the Java poller thread is never joined (CQ-A-05). |
| 12 Dead `h3` / never-assigned `disconnecting` | **Agree** | Tile maps `Disconnecting→1` (`lib.rs:377`) — the dead branch REL-A noted. Not refiled. |
| 13 Version-source fragility | **Agree + Android sources** | Cargo is the sole source and the manifest is placeholder-substituted, but `build-apk.ps1`'s versionCode derivation silently maps prerelease parts to 0. CQ-A-09. |
| 14 JS tests are source-pattern guards | **Agree; Android delta thinner** | 19 tests, of which the Android-specific guards are 2 CSS checks (UX-A). No WebView/Java/JNI layer is exercised. CQ-A-07. |
| 15 Unsafe/FFI discipline | **Extend: discipline mostly sound, two real defects** | `from_raw_fd`/AsyncFd contracts are documented and sound at audited sites; the `init_android_context` Once + GlobalRef replacement (CQ-A-03) is the exception CQ-W could not see from Windows. |
| 16 Hotspots/duplication | **Agree in kind** | `lib.rs` (709) concentrates 10 statics + all JNI; tunnel constants are duplicated Java↔Rust (CQ-A-11). |

---

## Findings (by severity)

ID: CQ-A-01 | Platform: Android/both | Severity: High
Evidence: `panic="abort"` (`Cargo.toml:64`, no target-specific profile in
`apps/android/Cargo.toml`) + grep: **0 production `catch_unwind`**
workspace-wide (only the `log.rs:543` test probe), so any panic in any of
the 14 JNI entry points (`lib.rs:231…632`) or any Tokio task they spawn
aborts the process — which on Android also owns `TodnetVpnService` and the
TUN fd (REL-A-01/SEC-A-01). Concrete reachable sites:
(1) `lib.rs:488` `env.new_local_ref(&this).unwrap()` — the only production
`unwrap()` in the file, reached when `getApplicationContext` fails, and it
runs **before** `install_panic_hook()` at `:506`, so even the best-effort
log line is lost;
(2) the 13 `log.rs` lock unwraps (CQ-W-03, agree): any panic holding the
log mutex poisons it; the hook's `try_lock` (`log.rs:293`) saves the first
record, but in a debug/unwind build every later log call panics again —
and releases abort anyway;
(3) `jni_open_url` (`server.rs:1540`) calls `ndk_context::android_context()`,
which per its own doc (`:1517-1519`) panics when uninitialised — and init is
skippable (see CQ-A-03);
(4) `data.len() as i32` (`lib.rs:173`) truncates above 2 GiB — Hypothesis
only (token blobs are KiB-class), listed for completeness with CQ-W-09.
Status: Confirmed (profile, absence of catch boundaries, site 1);
trigger rates Likely rare — not measured.
User impact: One unexpected panic in a JNI call (tile tap state read,
`nativeStart` disk loads, status clone on the UI thread) kills the app,
the foreground service, and the tunnel at once; under the kill switch the
fd dies and physical routing reopens (SEC-A-01). The user sees a crash
with, at best, one `eprintln!` line in logcat (`log.rs:315`).
Suggested fix: Move `install_panic_hook()` to the top of `nativeStart`
(before the `:478-501` context block) and replace `:488` with a logged
early `return -1`; treat the shared profile deliberately — either keep
abort and audit-confirm the JNI-entry panic surface stays at the current
near-zero (CQ-W-10 option a), documenting the trade-off at `Cargo.toml:64`
with the Android consequence, or move Android to unwind + a
`catch_unwind` wrapper at each JNI entry returning an error code to Java.
Effort: S (hook move + unwrap fix) / M (wrapper) | Risk: unwind grows the
`.so` (9.29 MB baseline, 06); wrapper must also clear pending Java
exceptions. | Verify: fault-inject a panic in a JNI entry (debug build):
process survives (wrapper) or the audit list is empty (option a);
`cargo test -p tod-core log::` stays green incl. a poison-then-log test.

ID: CQ-A-02 | Platform: both (Android impact) | Severity: High
Evidence: CQ-W-01 verified verbatim on Android: discarded saves at
`server.rs:1004` (`.ok()`, login finalize), `:2565` (post-refresh), plus
`:1032,1129,1195` (`let _ =`). Android amplifiers, all code-verified:
(a) `accounts.save()` encrypts each secret through
`call_service_secret` JNI (`lib.rs:169-205`, attaches the Tokio worker to
the JVM, takes the `SERVICE` lock, calls Java `secretEncrypt`) **while
holding the `inner` lock** (CQ-W-04), so a Keystore/IPC stall freezes the
whole control plane on a 2-worker runtime;
(b) if the hook is absent or returns null, `secrets.rs:168-183` writes
**plaintext** and reports success — a failed *encryption* therefore looks
like a successful save, compounding the discarded-error problem
(SEC-A-03 owns the security half; the CQ half is that neither failure is
ever surfaced);
(c) boot ordering (SEC-A-03): Activity-first boots save before
`TodnetVpnService` registers hooks, so the plaintext path is the common
one — and its failures are discarded identically.
Status: Confirmed.
User impact: Same as CQ-W-01 (rotated refresh token lost, permanent
silent sign-out), plus: a Keystore hiccup silently downgrades saved
credentials to plaintext with no signal, and login/refresh moments stall
every `/api/*` handler behind a synchronous JNI+binder call on one of two
workers.
Suggested fix: CQ-W-01's propagation at `:1004/:2565`; clone-then-save
off-lock (the `:597-638` quota pattern); and make Android `protect()`
fail closed (return Err, keep tokens memory-only) instead of plaintext —
service registration must precede `AccountStore::load` (SEC-A-03).
Effort: S (propagation) + M (off-lock + fail-closed) | Risk: Keystore
outage becomes a visible sign-in failure — intended. | Verify: read-only
appdir fault-inject → persistence error surfaces; secret blob prefix is
`KS1` after a clean-install sign-in without prior VPN consent (device).

ID: CQ-A-03 | Platform: Android | Severity: High
Evidence: `init_android_context` (`server.rs:1526-1533`) is `Once`-guarded
and stores a **raw** context pointer in `ndk_context`; the only keeper is
the `APP_CONTEXT_REF` GlobalRef (`lib.rs:490-499`), which is **never
cleared** in `nativeStop` (`:658-668` clears token/port/service/hooks/
engine/server/runtime, not `APP_CONTEXT_REF`/`VM_PTR`). Two defects:
(1) *Dangling pointer after restart:* each `nativeStart` does
`*APP_CONTEXT_REF.lock() = Some(global)` (`:492`) — assignment drops the
previous GlobalRef (deleting that global ref in the VM) — then calls
`init_android_context` whose `Once` no-ops, so `ndk_context` keeps the
**deleted, possibly reused** jobject handle for the process lifetime.
Stop→start in one process (finish the Activity without keep-alive, then
reopen — the normal swipe-away path) is exactly the trigger.
(2) *Activity-leak fallback:* if `getApplicationContext` fails, `:486-489`
falls back to `env.new_local_ref(&this).unwrap()` and `:490` promotes
**the Activity itself** to the process-lifetime global — reintroducing
precisely the leak the ApplicationContext change (comment `:476-477`)
fixed, with no clear on stop.
(3) *Skippable init:* if `new_global_ref` fails (`:490` `if let Ok` else
nothing), init never runs and the first `jni_open_url` panics via
`android_context()` (`server.rs:1540`) → abort (CQ-A-01).
Status: Confirmed (1)(3) code logic; Confirmed (2) code path, trigger
(JNI failure of `getApplicationContext`) Likely rare. Whether the stale
handle resolves to a wrong object or crashes is VM-dependent — Hypothesis
for the exact failure shape.
User impact: After one stop/start cycle, tapping an external link
(create-account, forgot-password, open-url) can crash the app, call
`startActivity` on the wrong receiver, or silently do nothing — while the
Activity-leak variant pins a finished Activity for the process lifetime.
Suggested fix: Never replace the stored GlobalRef — set it once
(`get_or_insert`) and initialise `ndk_context` with that same pointer;
drop/fail the boot if ApplicationContext cannot be obtained (no Activity
fallback); clear or explicitly-forbid restart of the context on stop.
Effort: S | Risk: low (the pointer becomes genuinely process-stable).
| Verify (device): finish Activity (no keep-alive) → reopen → tap an
external link ×20 cycles; expect the browser every time and no leak
(`dumpsys meminfo` / a leak-canary-style check is overkill — code review
of the single-assignment suffices).

ID: CQ-A-04 | Platform: Android | Severity: Medium
Evidence: **8 empty/no-log `catch (… ignored)` blocks** (grep, labeled):
`MainActivity.java:173` (external `ACTION_VIEW` launch),
`TodnetTileService.java:18` + `TodnetVpnService.java:39`
(`System.loadLibrary`), `TodnetVpnService.java:119` (old tunnel `close()`),
`:138` (Builder `setConfigureIntent`), `:290` (status-poller blanket
catch — keeps last notification text forever, REL-A-14),
`:420` (`unregisterNetworkCallback`), `:435` (`closeTunnel` close).
Shallow log-and-proceed catches (the PLT-A-01 shape proper):
`:357-359` network-callback registration (logs once; the callback is dead
on the shipped build because `ACCESS_NETWORK_STATE` is absent — PLT-A-01,
root cause theirs, pattern ours), `:150-155` `addDisallowedApplication`
failure establishes anyway (REL-A-05), `:102-104` `startForeground`
failure returns to a caller that proceeds as-if-promoted (PLT-A-02),
`:366-368` `setUnderlyingNetworks` failure silent beyond a log.
The subsystem compensations that *do* exist: `lib.rs` clears JNI
exceptions for protect/establish (`:116,155`) and logs them.
Status: Confirmed (inventory).
User impact: Failures whose only trace is logcat (which a release user
never sees) — dead callback, unfired configure intent (notification tap
does nothing extra), stale notifications, double-close surprises masked.
Individually Low; the pattern is what let PLT-A-01 ship unnoticed.
Suggested fix: Log every ignored catch at minimum (`Log.w` with tag), and
surface the two load-bearing ones (callback registration, self-exclusion)
in `/api/diagnostics` and by refusing the connect (REL-A-05/PLT-A-01 fixes).
Effort: S | Risk: none material. | Verify: grep for `ignored` returns 0
or only logged sites; device logcat shows no silent paths.

ID: CQ-A-05 | Platform: Android | Severity: Medium
Evidence: Return-code conflation at the Java↔JNI boundary, each verified:
(a) `nativeToggleConnection` returns `0` unconditionally (`lib.rs:393-409`)
— including no-engine/no-state/no-runtime (`:393-395`) — and the async
connect failure is log-only (`:402-407`); the tile caller also updates
immediately, racing its own toggle (REL-A-14). Java's
`catch (Exception)` (`TodnetTileService.java:60-62`) can never fire for a
Rust-side failure because the JNI function encodes nothing.
(b) `nativeConnectionState` returns `0` for no-engine, disconnected, *and*
error (`lib.rs:368-380`); error ≡ disconnected to every Java reader.
(c) `nativeStart`'s `-1` is honoured by MainActivity (`:207-236`, error
page + toast — the good path) but **ignored** by
`TodnetVpnService.onStartCommand` (`:380`, result discarded) and by the
tile (`TodnetTileService.java:57`).
(d) Java proceeds as-if-success: `onActivityResult(RESULT_OK)` catches
`startService` failure to a log then still reports `true` to JS
(`MainActivity.java:343-352` — REL-A-12's wedge; the re-entered
`ensureVpnPermission` then fails at `:90-95` and re-arms a pending-connect
with no future callback).
(e) Poller: an empty/null `nativeApiToken()` sends an unauthenticated
request whose 401 is swallowed by CQ-A-04's `:290` catch, freezing the
notification (REL-A-14).
(f) Rust→Java: `promoteForeground` failure is logged inside Java
(`:102-104`); `establishTunnel` still returns a live fd, so Rust believes
the service is foreground-promoted (PLT-A-02's deadline exposure).
Status: Confirmed (code); (d) trigger frequency Likely rare.
User impact: Tile taps that did nothing, consent grants that connect
nothing, services that believe they are foreground — each indistinguishable
from success on its surface, recoverable only by reopening the app.
Suggested fix: Encode outcomes: `nativeToggleConnection` returns
1/2/3 (connecting/connected/error) or throws a Java exception the tile
catches into a subtitle/toast; distinguish no-engine in
`nativeConnectionState` (e.g. −1); check `nativeStart`'s return in
service/tile and surface failure; report `startService` failure from
`onActivityResult` as denial (REL-A-12). Effort: S–M | Risk: low (codes
are internal). | Verify: force-stop→tile tap shows a reason; consent with
`startService` fault-injected shows denial in the UI; `nativeStart`
failure in the service path logs + demotes instead of zombie-running.

ID: CQ-A-06 | Platform: Android/both | Severity: Medium
Evidence: Stringly-typed state crosses three boundaries with drops at each:
(1) Rust `Result<_,String>` throughout the dial/connect paths
(`engine.rs:238,255,301,365,383,411,427` `.map_err(to_string)`) — CQ-W-05,
agree — so `connect_default`'s failure reaching the tile is one string,
log-only at `lib.rs:405`;
(2) JNI tile codes are magic ints `0..3` documented only in a Rust comment
(`lib.rs:359-360`) and re-decoded as a Java ternary
(`TodnetTileService.java:38-39`), with `connecting→UNAVAILABLE`,
`blocked→ACTIVE`, `error→INACTIVE` (PLT-A-10/UX-A-03 — cited, not refiled);
(3) the Java poller parses untyped JSON with literal state strings
(`status.optString("state")` vs `"connected"/"connecting"`,
`TodnetVpnService.java:265-283`) — `disconnecting`, `verifying`, and
`error` all fall into the demote branch, and a schema rename on either
side fails silently via the `:290` catch;
(4) the Rust→Java secret layout (`KS1‖IV‖ct` with 12-byte IV) is split
across `secrets.rs:165` and `TodnetVpnService.java:176-177,203-205` with
no shared constant — changing either side breaks all saved secrets.
Status: Confirmed.
User impact: Every failure mode degrades to "inactive/stale" rather than a
named error (UX-A-01/03's three-surface divergence starts here), and a
one-line rename in Rust silently breaks the notification surface.
Suggested fix: CQ-W-05's typed `ConnectError` with a `code()` rendered at
the API boundary, mapped once at the JNI boundary to a small enum
(incl. error/blocked/connecting as distinct tile states per PLT-A-10);
define the secret prefix/IV length in one place each side with a
cross-reference comment + a known-answer test vector. Effort: M |
Risk: low (additive). | Verify: forcing quota/auth/pass failures yields
distinct codes at API, tile subtitle, and notification; secret round-trip
vector test passes on both sides.

ID: CQ-A-07 | Platform: Android | Severity: Medium
Evidence: Concurrency/lifecycle from the CQ angle (mechanics in REL-A-02/
06/07, PLT-A-04/09 — cited):
(a) *Synchronous native boot on the service main thread:*
`TodnetVpnService.onStartCommand` (`:372-384`) calls `nativeEnsureStarted`
inline — i.e. `nativeStart`'s full boot (`lib.rs:551-611`: runtime build,
settings/accounts disk loads incl. Keystore decrypts, loopback bind) runs
on the service's main thread, the exact thread the platform's
startForeground deadline watches (PLT-A-02). The Activity path does this
correctly on a worker thread (`MainActivity.java:201-202`); the service
path does not. `nativeStop` is likewise correctly threaded (`:414`).
(b) *Synchronous JNI short calls on UI/main threads:* `nativeShouldKeepAlive`
(`MainActivity.java:412`, in `onDestroy` on the main thread — locks the
ENGINE mutex and clones full status), `nativeApiToken` (`:209`, on the UI
thread post-boot), `nativeConnectionState` via `updateTile` from
`onStartListening` (`TodnetTileService.java:34,47`). Each is a mutex +
status clone; none is huge, all contend with the same locks the
`LIFECYCLE`-holding boot path holds for seconds.
(c) `pollStatusLoop`'s daemon thread (`TodnetVpnService.java:308-310`) is
interrupted in `onDestroy` (`:409-412`) but **never joined**: if it is
blocked inside `nativeEnsureStarted` (waiting on `LIFECYCLE`,
`lib.rs:461`) or a 3 s HTTP read, it outlives the service holding an
implicit `this` reference, and its next iteration re-boots Rust
(RES-A-02/REL-A-06 — the resurrection face: `tunnelActive` stuck true
means the poller calls `nativeEnsureStarted` every 5 s forever, and after
a `nativeStop` dropped the runtime it silently creates a new one).
(d) Rust-side fire-and-forget spawns with no stored handle:
`lib.rs:255` (unregister→tunnel_lost), `:305` (revoke), `:396` (tile
toggle) — CQ-W-11's shape; a wedged engine leaks the Arc indefinitely.
(e) `secretKey()` (`TodnetVpnService.java:179-194`) is unsynchronized:
two concurrent Rust threads can race the generate-if-absent branch
(both see no alias → double `generateKey`, one invalidating the other's
in-flight cipher → caught → plaintext fallback via CQ-A-02(b)).
Status: Confirmed (code); ANR incidence Likely (needs a slow boot on the
service main thread) — not measured, no device.
User impact: Always-On/system-start boots risk the platform killing the
service mid-boot *because* the boot blocked its main thread; a destroyed
service can linger as a thread + resurrected runtime; UI-thread JNI calls
add jank exactly at destroy/tile-open moments.
Suggested fix: Run the service boot on a worker thread and promote
foreground first (PLT-A-02); cache `nativeShouldKeepAlive`/connection
state off the UI thread or accept-and-document the sub-ms lock hold
(measure first); join (bounded) the poller thread in `onDestroy` and drop
its per-iteration `nativeEnsureStarted` (RES-A-02); synchronize
`secretKey()`; store spawn handles per CQ-W-11. Effort: S–M | Risk:
lifecycle-touching — keep `LIFECYCLE` serialization. | Verify (device):
Always-On reboot on a slow/flash-loaded phone — service promotes within
the platform window, no ANR trace; connect→disconnect→swipe-away leaves
no `todnet-rt` threads (`dumpsys`).

ID: CQ-A-08 | Platform: Android | Severity: Medium
Evidence: Pending Java exceptions are cleared inconsistently in Rust JNI
call sites. Cleared+logged: protect/establish (`lib.rs:116,155`),
`getApplicationContext` (`:487`), `VpnService.prepare` (`:547`).
**Not cleared:** `call_service_secret` — every failure is `.ok()?`
(`:173,176,189-191,196,198`) leaving any pending Java exception pending
on that thread's JNIEnv when the function returns; `cached_method_id`
(`:81-82`, get_object_class/get_method_id failures); `app_files_dir`
(`:691-705`, all `.ok()?`, and the whole function returns `None` silently
→ `nativeStart` proceeds with `appdir` unset → `appdir.rs:34` falls back
to `temp_dir()/todnet`, i.e. settings/accounts land in ephemeral storage
with no log line); `jni_open_url` (`server.rs:1544-1580`, `map_err` to
String leaves exceptions pending). Returning to Java with a pending
exception is defined behaviour only for a short allowlist of JNI calls;
further JNI use on that thread (the next `protect`/`secret` call on the
same Tokio worker, which is pooled and reused) operates under a pending
exception — at best spurious failures, at worst an ART abort
(Likely/Hypothesis for the abort; the pending state itself is Confirmed).
Status: Confirmed (code paths omit clearing); abort consequence Hypothesis.
User impact: Intermittent, unactionable failures of secret encryption
(→ plaintext fallback, CQ-A-02) or protect (→ refused connects) after an
early JNI error poisons a pooled worker thread; a silent temp-dir data
location reads as "sign-in lost every restart".
Suggested fix: Route every JNI failure through `clear_jni_exception`
(already written, `:56-64`) before returning; log `app_files_dir`
failures and fail the boot loudly instead of temp-dir fallback on
Android. Effort: S | Risk: none material. | Verify: fault-inject a Java
exception in `secretEncrypt` (debug build) — subsequent protect calls on
the same worker still succeed and logcat shows one cleared exception.

ID: CQ-A-09 | Platform: Android | Severity: High
Evidence: Test coverage is compile-only for everything Android-specific
(CQ-W-02, agree — worse here):
(1) **No tests exist:** `#[cfg(test)]` count 0 in `lib.rs` (709 lines) and
0 in `tun/android.rs` (642 lines); no `test/`/`androidTest/` directories
under `apps/android` (glob-verified); the Java host has no unit or
instrumented tests. The parked-fd path (`provide_tun_fd`,
`tun/android.rs:37-45` + re-export `tun/mod.rs:936-938`) has **no Java
caller anywhere** (workspace grep: definition + re-export only) — dead
code that no test exercises.
(2) **Host tests never compile Android cfg:** the 91 passing tests
(13's run) build the five default-members on Windows; `Cargo.toml:11-17`
excludes `todnet-android` from default-members, and host builds compile
`lib.rs`'s non-Android stub (`:708-709`) and the non-Android `start_tun`
stub — `tun/android.rs`, the JNI glue, the Android `secrets` hooks
(`secrets.rs:146-194`), `jni_open_url`, and `masque.rs`'s protect path
are never even type-checked by `cargo test`.
(3) **CI's Android job is compile+clippy:** debug `.so` build + 16 KB
alignment python check (`ci.yml:77-78`), clippy `-D warnings` on the lib
(`:87`), and `javac` of **only two of the three Java files**
(`:91-96` — `TodnetTileService.java` is missing; MAP §7.10's suspicion
confirmed). No APK assembly, no install/launch smoke, no emulator, no
signature verification in the PR job — the first end-to-end APK build is
the tag-gated release job.
(4) JS suite (19 pass, UX-A) covers the shared bundle as source-pattern
guards (CQ-W-14); the Android WebView host, bridge, and JNI paths are
entirely outside it.
Status: Confirmed.
User impact: Every High Android finding (REL-A-01/02/06/07, PLT-A-01/02,
SEC-A-03) lives in code with zero regression coverage — fixes land
unguarded, and a broken tile compile or a JNI regression passes PR CI.
Suggested fix: Add the tile to CI's javac line (1 line); add a PR-level
APK assembly (`build-apk.ps1` with a throwaway CI keystore, as the
release job already proves works) + an emulator install/launch smoke
(asserts `MainActivity` reaches `loadUrl`/port>0); extract pure logic
(tile state mapping, tunnel constants, secret layout) into host-testable
fns and test them; delete or wire the dead `provide_tun_fd` path.
Effort: S (javac line) + M (APK smoke) + M (seams) | Risk: emulator smoke
flakiness — keep assertions to launch+version, not tunnel behaviour.
| Verify: deliberately break `TodnetTileService.java` → PR job red;
break the release APK's manifest version → smoke red; host test count
grows with Android-cfg pure functions named.

ID: CQ-A-10 | Platform: Android | Severity: Medium
Evidence: Tag-gated release job (`ci.yml:207-252`, `needs: release`):
after `build-apk.ps1` it hashes the APK by appending one line to
`./dist/SHA256SUMS.txt` (`:249-251`) — a file that does **not** exist in
this fresh runner (the Windows job's `SHA256SUMS.txt` was an uploaded
asset, not checked into `dist/`) — then
`gh release upload … ./dist/SHA256SUMS.txt --clobber` (`:252`). `--clobber`
**replaces the existing release asset of the same name**: the final
`SHA256SUMS.txt` contains only the APK's hash; the Windows entries the
release job published are silently dropped (the Windows artifacts
themselves remain). Secondary: `Get-ChildItem ./dist/Todnet-*-android-*.apk
| Select-Object -First 1` (`:249`) picks an arbitrary match if a stale APK
survived — impossible in a fresh runner today, fragile if the job changes.
Status: Likely (`gh --clobber` asset-replacement semantics are standard;
not executed here — no release was run).
User impact: Users verifying the Windows download against the release's
`SHA256SUMS.txt` find no Windows entries after the Android job runs —
a broken integrity story for exactly the artifacts the Authenticode/
apksigner verification exists to vouch for.
Suggested fix: Download the existing `SHA256SUMS.txt` asset in the Android
job, append, re-upload; or publish a separate `SHA256SUMS-android.txt`;
assert the APK filename equals what `build-apk.ps1` just wrote.
Effort: S | Risk: none. | Verify: dry-run the two jobs' asset steps
against a test release — final `SHA256SUMS.txt` lists both platforms.

ID: CQ-A-11 | Platform: Android | Severity: Medium
Evidence: `tools/build-apk.ps1` (full read) — the enforced core is good
(keystore-required `:28-30`, password presence `:31`, version==Cargo
`:44-46`, minor/patch ≤99 `:54`, NDK/build-tools/android.jar/d8/javac/jar
presence throws, cargo/javac/d8/aapt2/zipalign/apksigner exit-code throws,
STORED via `jar uf0` `:182`, `apksigner verify` + `zipalign -c` enforced
`:231-238`). Fragilities:
(a) *versionCode derivation* (`:47-55`): `Get-Part` returns 0 for any
non-`^\d+$` part. A prerelease Cargo version (`1.3.17-beta.1`) passes the
exact-match check (`:44`) but maps part 2 → 0, yielding versionCode 10300 —
a collision with `1.3.0` and a **downgrade** vs `1.3.17` (10317) that
Android refuses; a 2-part version collides likewise; the major part is
unbounded (aapt2 would reject >2,100,000,000 late, with a worse error).
(b) *Alignment check silently skipped* when `llvm-readelf.exe` is absent
(`:106-117`, `if (Test-Path …)` with no else/warning) — the 16 KB guarantee
then rests solely on zipalign.
(c) *zipalign fallback:* if the newest build-tools lacks `-P`, the script
falls back to `-p` (old 4 KB alignment) without printing a warning
(`:204-209`) — the resulting APK loads on pre-15 devices but not on
16 KB-page devices (the build's stated purpose, `:92`).
(d) *Tool selection is lexical:* NDK and build-tools are picked by
`Sort-Object Name -Descending` (`:69,124`) — correct for today's
`27.x`/`35.0.0` names, wrong the day a `9.x`/`100.x` directory sorts first;
CI pins exact versions (`ci.yml:66,235`) but local builds float.
(e) *Version regex* `(?m)^version\s*=\s*"…"` (`:39`) takes the first
top-level match — safe today only because `[workspace.package]` precedes
dependencies (same fragility as CQ-W-13).
Status: Confirmed (code); (a) trigger requires a prerelease version —
Hypothesis for when, Confirmed for the mapping.
User impact: A prerelease-tagged Android release either collides with an
older versionCode or fails to upgrade in place (users must uninstall,
losing nothing thanks to backup exclusions — but re-sign-in); a
readelf-less or old-build-tools machine silently produces an APK that
fails to install on 16 KB devices.
Suggested fix: Throw on any non-numeric part or part-count ≠ 3; warn-or-
throw when readelf is missing and when zipalign falls back from `-P`;
sort tool dirs by `[version]`; anchor the regex to `[workspace.package]`.
Effort: S | Risk: none. | Verify: `-Version` is exact-match-gated already,
so test via a scratch Cargo version `1.3.17-beta.1` in a copy — script
must throw before linking; remove readelf from PATH → explicit warning.

ID: CQ-A-12 | Platform: Android | Severity: Low
Evidence: Credential handling is *mostly* right — CI passes passwords via
env secrets only (`ci.yml:215-218,239-242` decodes the keystore into
`RUNNER_TEMP`, never argv), and the script signs with
`--ks-pass env:… --key-pass env:…` (`build-apk.ps1:225`, comment
`:213-215`). Residuals:
(a) The script's own parameters `-StorePass/-KeyPass` (`:15,17`) accept
plaintext on the PowerShell command line — visible in process listings
and PSReadLine history for anyone who uses them instead of env vars (the
header `:8-9` documents env as the alternative but the param path invites
the mistake);
(b) param-supplied passwords are copied into `$env:TODNET_ANDROID_*`
(`:216-221`) and never cleared — an interactive `pwsh` session that ran
the script retains them for its lifetime and every child process;
(c) `.gitignore` coverage: root ignores `*.keystore`, `*.jks`,
`*-password.txt` and `foxy-rust/dist/` (verified), and `foxy-rust/.gitignore`
ignores `dist/*.keystore` — but `*.p12`/`*.pfx` keystores are **not**
covered by either file; a PKCS12 export under a non-ignored path would
not be caught by `git status` hygiene.
Existence note (00, not re-read): `dist/` has historically held
`debug.keystore`/`release.keystore`/`release-password.txt` filenames —
all covered by the root patterns above while they stay in `dist/`.
Status: Confirmed (code/patterns); (a)(b) trigger requires local misuse.
User impact: Local-only credential exposure (history/process list/session
env); repo risk only if a `.p12` export is ever created outside `dist/`.
Suggested fix: Drop the password params (env-only, throw with a pointer to
env vars); clear the env vars in a `finally` after signing; add
`*.p12`/`*.pfx` to the root `.gitignore`. Effort: S | Risk: none (CI
already env-only). | Verify: script with `-StorePass` errors; `git check-ignore`
hits a dummy `x.p12`; env empty after a local run.

ID: CQ-A-13 | Platform: Android | Severity: Low
Evidence: Duplication and dead code (grep-verified):
(a) Tunnel constants duplicated Java↔Rust with no shared source:
`198.18.0.1/32`, `fd00:198:18::1/64`, DNS `198.18.0.2`, MTU 1500 in Java
(`TodnetVpnService.java:140-145`) vs Rust `adapter_ip: "198.18.0.1/32"`
(`tun/android.rs:366`), `stack_config.mtu = 1500` (`:337`), and the
resolver-subnet refusal literals `198,18,0,2` / `198 & 0xfe == 18`
(`:484-485`, echoing `addressing.rs:41`'s fake-IP range). Changing the
subnet in one place silently desyncs Builder, stack config, and refusals.
(b) Dead Java: `MainActivity` imports `JSONObject/BufferedReader/
InputStreamReader/HttpURLConnection/URL` (`:27,29-32`, leftovers of the
pre-service poller — grep: import lines only) and the copied constants
`NOTIFICATION_ID`/`CHANNEL_ID` (`:56-57`, zero other references).
(c) Dead Rust: the parked-fd path `provide_tun_fd` (CQ-A-09(1));
`@JavascriptInterface` bridge is attached before any origin exists and
never removed (SEC-A-10 — cited).
(d) `loadLibrary` boilerplate triplicated with three different failure
policies: MainActivity unguarded (`:42-44` — an ABI mismatch kills class
init), VpnService/TileService catch-and-ignore (`TodnetVpnService.java:39`,
`TodnetTileService.java:18`) deferring the failure to a later
`UnsatisfiedLinkError` — an `Error`, which the tile/poller
`catch (Exception)` blocks do **not** catch.
Status: Confirmed (a)(b)(c); (d) Confirmed code, crash shape Hypothesis.
User impact: (a) is a future-desync hazard, not a today's bug; (b)(c) are
review noise that hides the live paths; (d) turns a packaging error into
an opaque crash on exactly the mismatched-ABI devices a sideload sees.
Suggested fix: Single-source the constants (generate the Java literals
from one Rust/const definition at build time, or at minimum cross-ref
comments + a CI grep-assert); delete dead imports/constants and the
parked-fd path (or wire it); unify the loadLibrary policy (catch,
log, and fail with a diagnosable message). Effort: S | Risk: none
material. | Verify: greps above return 0; APK still builds byte-identical
in structure (dex may shrink).

ID: CQ-A-14 | Platform: Android | Severity: Low
Evidence: Secondary concurrency/maintainability notes, each code-verified:
(a) `cached_method_id` (`lib.rs:69-87`) poisons-silently: `if let Ok(guard)`
else re-resolves on every call — harmless but masks a poisoned slot
forever; method IDs are cached per-function-statics (`:92,131`) for the
process lifetime (sound for app classes, per the `:66-67` comment).
(b) `with_service_env` (`:45-53`) attaches the calling Tokio worker to
the JVM **per protect/secret call** and holds the `SERVICE` lock across
the Java call (`:94-95` guard lives through `:112`) — a slow Java
`protect()` (binder call into `system_server`) blocks
`register/unregister` on the service main thread (CQ-A-07(b)).
(c) `TileService` allocates a fresh `Handler` per tap
(`TodnetTileService.java:63`) — one-shot and harmless, but the pattern
invites a leaked-field variant later; the `post` lambda captures `this`
whose `getQsTile()` null-check (`:29-31`) covers the destroyed case.
(d) Java fields `tunnelActive/isForeground/statusPolling` are `volatile`
but mutated from three threads (main, poller, JNI blocking thread) with
no happens-before beyond volatility — benign for booleans, but
`promoteForeground`'s check-then-act (`:92-105`) can double-post;
`underlyingNetwork` is written on callback threads and read on the JNI
binder thread (`:53,364`).
(e) `MainActivity.TodnetBridge` is a non-static inner class (implicit
outer reference) registered with the WebView and never removed
(SEC-A-10) — lifetime correct while the WebView lives (`onDestroy`
destroys it, `:405-409`), a leak only if a future change retains the
WebView past the Activity.
Status: Confirmed (code); all Likely-benign today.
User impact: None demonstrated; (b) is the only one with a plausible
user-visible stall (seconds-long protect under OID lockup).
Suggested fix: Attach-once per worker or drop-cached-env; clone the
service GlobalRef under the lock and release it before the JNI call;
make the bridge `static` with a `WeakReference<MainActivity>` (or
document the lifetime); leave (c)(d) with a comment. Effort: S |
Risk: low. | Verify: code review + device tile-toggle latency unchanged.

---

## Checked and OK (verified sound — do not re-investigate)

- **JNI lock discipline in `lib.rs`:** every production std-mutex
  acquisition uses `.lock().unwrap_or_else(|e| e.into_inner())` (grep: all
  lock sites; the file's single `.unwrap()` is CQ-A-01's `:488`). Poisoning
  cannot cascade through the Android host statics the way it can through
  `log.rs` (CQ-W-03).
- **Panic hook design:** `try_lock` best-effort recording with the correct
  deadlock rationale (`log.rs:273-277,293-315`); installed before any
  fallible settings/store work in the boot path (`lib.rs:506`) — placement
  caveat is CQ-A-01(1) only.
- **Exception clearing where it matters most:** protect/establish clear +
  log + fail closed (`lib.rs:113-125,152-164`); `VpnService.prepare` and
  `getApplicationContext` failures are cleared before fallback
  (`:487,547`) — the gaps are CQ-A-08's list, not these.
- **fd ownership:** Java `detachFd()` + null-field (`TodnetVpnService.java:
  161-163`) → Rust `from_raw_fd` with documented ownership
  (`tun/android.rs:82-85`); `AndroidDevice::drop` deregisters both AsyncFds
  before the Files close (`:124-130`, explicit Drop impl — field drop order
  alone would be wrong); the `WriteFd` borrow-safety argument is written
  at `:306-327` and holds via that Drop impl. No double-close found.
- **No static Activity/Context leaks in Java:** grep over all three Java
  files finds zero static `Context`/`Activity` fields (only `int`/`String`
  constants, CQ-A-13). The Rust primary path promotes
  `getApplicationContext()`, not the Activity (`lib.rs:478-492`) — the
  fallback branch is CQ-A-03(2), not the normal path. `SERVICE` GlobalRef
  is cleared on unregister/stop (`:244,662`).
- **Threading done right where it counts:** `nativeStart` on a worker
  thread from MainActivity (`:201`), tile taps on a worker thread
  (`TodnetTileService.java:54`), `nativeStop` on a new thread
  (`MainActivity.java:414`), establish hook via Rust `spawn_blocking`
  (`tun/android.rs:82`), emitter/`poll` quirks are RES-A-05's. UI-thread
  JNI calls that remain are short lock+clone reads (CQ-A-07(b)).
- **Lifecycle registration symmetry:** network callback registered once,
  unregistered in `onDestroy` (`TodnetVpnService.java:355,413-423`);
  `backCallback` unregistered (`MainActivity.java:401-404`); WebView
  destroyed in `onDestroy` (`:405-409`); `establishTunnel`/`closeTunnel`
  are `synchronized` against each other (`:115,430`).
- **build-apk.ps1 enforced core:** keystore/password/version gates throw
  (`:28-46,54`), every external tool's exit code is checked, the ELF
  16 KB LOAD check (`:106-117`, caveat CQ-A-11(b)) and `zipalign -P 16`
  (`:206`) are applied, the `.so` is STORED (`jar uf0`, `:182`, required by
  `extractNativeLibs="false"` — RES-A-08), and **both**
  `apksigner verify` and `zipalign -c` are enforced post-sign (`:231-238`).
  Build-tools/NDK/android.jar absence throws (`:70,125,151`).
  `debuggable=false` is hard-coded in the checked-in manifest
  (`AndroidManifest.xml:22`, measured false in the shipped APK by SEC-A)
  and the script has no debug variant — a debuggable release cannot be
  produced by this pipeline (CI's debug `.so` is never packaged).
- **CI Android job strengths:** `--locked` builds (`ci.yml:77,87`),
  clippy `-D warnings` on the Android target (`:87`), javac `-Xlint:all`,
  pinned NDK/build-tools (`:66`), 16 KB alignment assertion on the built
  `.so` (`:78`). Gaps are CQ-A-09's (tile file, no APK, no emulator).
- **Signing-secret hygiene in CI:** passwords only via env secrets,
  keystore decoded to `RUNNER_TEMP` (`ci.yml:238-242`), apksigner reads
  `env:` only (`build-apk.ps1:225`); no password is echoed by the script.
- **`.gitignore` for signing material (existence-checked, contents never
  read):** root `.gitignore:5,12-14` covers `foxy-rust/dist/`, `*.keystore`,
  `*.jks`, `*-password.txt`; `foxy-rust/.gitignore:2-6` covers
  `dist/*.keystore` + artefacts. Residual gap is CQ-A-12(c) only.
- **Manifest/merger risk is minimal:** hand-rolled `aapt2 compile/link`
  over the checked-in manifest with version substitution
  (`build-apk.ps1:140-142,154-162`) — no library manifests exist to merge;
  any new `res/` file is picked up by the `--dir` compile.
- **TODO/FIXME inventory is clean:** 0 hits in all `apps/android` sources
  (grep) — known-debt is in the review docs, not buried in code comments.
- **Unused-import debt is cosmetic:** `javac -Xlint:all` in CI/script
  (`ci.yml:91`, `build-apk.ps1:168`) does not fail on the dead imports
  (CQ-A-13) — they cost nothing at runtime (dex-verified tiny by 06).

## Cross-references (one line each, outside this lens)

- REL-A-01/SEC-A-01: `panic="abort"` process death evaporates the kill
  switch — CQ-A-01 is the engineering root; the marker fix is theirs.
- REL-A-02/PLT-A-10/UX-A-03: tile cold-start + state mapping — CQ-A-05/06
  are the return-code halves; their fixes compose.
- REL-A-06/RES-A-02: poller resurrection + stuck `tunnelActive` —
  CQ-A-07(c) is the thread-lifecycle face; one fix serves both.
- REL-A-12: consent wedge — CQ-A-05(d) is the same site from the
  error-handling side.
- SEC-A-03: Keystore boot-ordering/plaintext fallback — CQ-A-02(b)(c) is
  the CQ face (discarded errors + silent success).
- SEC-A-10: bridge lifetime — CQ-A-14(e) concurs, no new claim.
- PLT-A-01: swallowed callback registration — CQ-A-04 inventories the
  pattern it belongs to (8 empty + 4 shallow catches).
- PLT-A-02: system-start promotion deadline — CQ-A-07(a) adds that the
  boot itself blocks the main thread the deadline watches.
- RES-A-08: STORED `.so` tradeoff — packaging verified here (CQ-A-11
  Checked-OK); the size decision stays theirs.
- UX-A-01/03: three-surface divergence — CQ-A-06(3) is the data-flow
  root (literal JSON strings + magic codes).
- CQ-W-13: version regex fragility — CQ-A-11(e) is the Android instance.

## Open questions (need owner/device input — exact recipes)

1. **CQ-A-01 profile decision:** keep `panic="abort"` for the `.so`
   (documented trade-off + JNI-entry panic audit, CQ-W-10 option a), or
   move the Android target to unwind + `catch_unwind` wrappers? Needs a
   size measurement on device (06's 9.29 MB baseline) and an owner call.
2. **CQ-A-03 stale-context:** after one no-keep-alive finish→reopen cycle,
   does the first external-link tap crash, misbehave, or work (VM handle
   reuse may make it *appear* to work)? Device recipe in the finding
   settles the shape; the fix (single-assignment) is wanted either way.
3. **CQ-A-07(a) ANR reality:** on the user's OEM, Always-On reboot with a
   cold cache — time from process start to `startForeground` (`dumpsys
   activity services`); does the main-thread boot ever approach the
   platform window?
4. **CQ-A-09 emulator smoke hosting:** is an Android emulator acceptable
   in PR CI (cost/flake), or should the APK smoke run only on the
   tag-gated job with a manual checklist? Owner decision; the javac-tile
   fix is free either way.
5. **CQ-A-10 asset semantics:** confirm on the next test release that the
   live `SHA256SUMS.txt` lost its Windows entries (validates the Likely);
   check the currently published release asset before fixing forward.
6. **CQ-A-11(a) prerelease policy:** will Cargo versions ever carry a
   prerelease suffix? If yes, define the versionCode mapping now
   (e.g. strip+offset); if no, the throw-on-non-numeric fix suffices.
7. **Dead-code intent (CQ-A-13):** is the parked-fd path (`provide_tun_fd`)
   a planned Java-side API or abandoned? Decides delete vs wire.

*End of report 14. All line references verified against the working tree
this review. Counts are labelled grep outputs from this review (host
tests and `.so` size reused from 13/06 as cited); nothing above invents a
number, and no device measurement is claimed.*
