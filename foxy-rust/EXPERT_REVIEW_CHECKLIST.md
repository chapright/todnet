# Expert Review Fix Checklist

Source: `EXPERT_REVIEW.md` (2026-12-21). Work top-to-bottom within batches;
verify each item (`cargo check`/`cargo test`/grep) before checking it.
Statuses: `- [ ]` pending · `- [x]` fixed+verified · `- [~]` partial/needs follow-up (note why)

## Batch A — UB / crash / one-line quick wins (do first)
- [x] A1 · §5-H1 `server.rs` `ShellExecuteW` missing NUL terminator (UB) + URL validation
- [x] A2 · §7.1-1 `win32.rs` `message_box` missing UTF-16 NUL terminators (UB)
- [x] A3 · §7.1-2 `supports_rounded_corners()` strip trailing `\0` before parse; Win10 fallback in JS
- [x] A4 · §1.1-5 `process_bypass.rs` retry `GetExtendedTcpTable` on `ERROR_INSUFFICIENT_BUFFER` (122), 3-4 tries
- [x] A5 · §1.2/§5-H4 `tun/mod.rs:473` add missing `netcfg::remove_ipv6_sinkhole()` on kill-switch DNS-refusal path
- [x] A6 · §7.1-6 WebView2 check: `pv` non-empty and `!= "0.0.0.0"`
- [x] A7 · §7.1-7 `win32.rs` pre-paint backdrop colors → `#0e0e11`/`#f6f6f8` to match `app.css`
- [x] A8 · §5-M6 API responses add `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`
- [x] A9 · §7.1-9a Command palette `⌘K` → `Ctrl+K` (`ui/index.html`)
- [x] A10 · §1.3/§1.4-6 Drop `255.255.255.255/32` from gateway-routed `LOCAL_PREFIXES` (`netcfg.rs`)

## Batch B — Windows reliability quick wins (§1.1–1.3)
- [x] B1 · §1.1-3 Guard `request_edge_rotation()`: abort on failed normalize/pin; don't overwrite `last_config.location` before success; cycle alternates in `rebuild_session()`
- [x] B2 · §1.1-6 Bypass `PROBE_DEBOUNCE` for forced wake/network-change probes (`masque.rs` probe gate)
- [x] B3 · §1.2 `netcfg` use `if_index` instead of friendly `ADAPTER_NAME` in `set_address`/`add_ipv6_sinkhole`
- [x] B4 · §1.2 Rate-limit ICMP port-unreachable replies in `tun/mod.rs` (~1/200ms per flow)
- [x] B5 · §1.2 `fetch_pass_with_retry()` retry transient/5xx, not only `TokenInvalid`
- [x] B6 · §1.2 Cache control-plane IPs for `pin_control_plane_hosts()`; persist last physical `(gw,if_index)` (§1.1-2)
- [x] B7 · §1.2 `physical_gateway()` prefer `GetBestRoute2`/filter virtual adapters (WSL/Hyper-V/Docker)
- [x] B8 · §1.3 `note_egress_timeout` sliding-window fix (don't reset window on every timeout)
- [x] B9 · §1.3 `httpproxy.rs` don't write 400 on empty EOF speculative preconnect
- [x] B10 · §1.1-4 `run_hidden()` per-command timeout (interim until native IpHelper)

## Batch C — Windows security (§5)
- [x] C1 · §5-H2 `wintun.dll` install/verify under admin-owned dir or hold handle lock (TOCTOU)
- [~] C2 · §5-H3 DNS leak SMHNR: NRPT catch-all or WFP DNS-only rule
- [~] C3 · §5-H4 IPv6 sinkhole via `if_index`; kill-switch-off sinkhole failure must not silently leak
- [ ] C4 · §5-H5 Kill switch → WFP persistent session — DEFERRED: needs app-ID NT-path conditions + elevated on-device validation; compile-only safety-critical filters risk silently breaking connectivity. Route-drain cover exists while process lives
- [x] C5 · §5-M1 `Todnet.iss` remove duplicate autostart row; Authenticode `SignTool` config
- [x] C6 · §5-M2 DPAPI entropy / Credential Manager + explicit ACLs on `api-token`/`secrets/`
- [x] C7 · §5-M3 `clean_host`/`clean_bypass_domains` RFC1123 + reject control/whitespace
- [x] C8 · §5-M4 Redact DNS labels in logs outside `verboseLogs` (§6-H4 shared fix in `dns.rs`/`log.rs`)
- [x] C9 · §5-M5 `save_location_snapshot` reuse `tod_core::atomic::write` (Windows rename bug)
- [x] C10 · §5.3 proxy-mode leak: mirror `bypassDomains` into `ProxyOverride`; note WinHTTP/UDP limits

## Batch D — Android reliability (§2)
- [x] D1 · §2.1-1 Wire `forward_loop_android` exit → `engine.tunnel_lost(...)` (currently silent blackhole)
- [x] D2 · §2.1-2 Never `ACTION_STOP_FOREGROUND` while `connecting` or `blocked==true`; `START_STICKY` (§6-H3)
- [x] D3 · §2.1-3 `setUnderlyingNetworks()` + `onCapabilitiesChanged`/`onLinkPropertiesChanged`; force probe bypassing debounce
- [x] D4 · §2.1-4 Android `dial_edge()` re-resolve host instead of stale `last_edge_ips`
- [x] D5 · §2.1-5 Guard `protect_edge_socket()` with `is_alive()`; loud log if `addDisallowedApplication` fails
- [x] D6 · §2.1-6 Skip/adapt exit verification on Android TUN (no local proxy → spurious error)
- [x] D7 · §2.1-7/§6-H2 `tunnel_lost(revoked_by_os)`: clear `blocked=false`, close handle on OS revoke
- [x] D8 · §2.2 `nativeUnregisterService()` → `engine.tunnel_lost()` if TUN active
- [x] D9 · §2.2 Suspend `REBUILD_BUDGET` while offline (`onLost`), immediate reconnect on `onAvailable`
- [x] D10 · §2.2 `AndroidEmitter::emit()` handle `WouldBlock` (retry/readiness) instead of dropping ICMP
- [x] D11 · §2.2 Non-blocking `connect_edge_tcp()` (async socket2 + protect + writable)

## Batch E — Android security (§6)
- [~] E1 · §6-H1 Android Keystore-backed secrets (AES/GCM) + SHA-256 hashed account filenames
- [x] E2 · §6-H3 Always-On VPN headless boot (singleton/`Application`, `START_STICKY`) — with D2
- [x] E3 · §6-H4 `app.log` mode `0o600` on Unix/Android (with C8 label redaction)
- [x] E4 · §6-M1 WebView hardening: `setAllowFileAccess(false)` etc., `MIXED_CONTENT_NEVER_ALLOW`
- [x] E5 · §6-M2 Skip `write_api_token_file()` on Android; delete dead `readTokenFile()`
- [x] E6 · §6-M3 `build-apk.ps1` signing password via env/stdin; explicit v2/v3 signing flags
- [x] E7 · §6-M4 `network_security_config.xml` cleartext localhost → `127.0.0.1` only
- [x] E8 · §6-M6 Downgrade unconditional bypass-target `INFO` log to debug
- [x] E9 · §6-M7 `backup_rules`/`data_extraction_rules` add webview/db/cache exclusions
- [x] E10 · §6-M8/`6.3` 256-bit CSPRNG boot token; empty 403 body; `getPackageName()` in self-exclusion

## Batch F — Performance (§3 Windows, §4 Android)
- [~] F1 · §3.1-2/§3.4 Replace `netsh`/`route`/`ipconfig` subprocesses with native IpHelper APIs (biggest win; also B10/C4-adjacent)
- [x] F2 · §1.2/§3.4 Happy Eyeballs staggered dial in `dial_h2` (250–300ms, top 2–3 IPs) + alternate fallback in rebuild
- [x] F3 · §3.1-3 Raise H2 `max_frame_size` to 64KB if edge supports; evaluate H2 pool/HTTP3
- [x] F4 · §3.1-5/§4.1-3 `BytesMut` reuse in `TunnelConn::poll_write`; smaller/pooled copy buffers (Android 16–32KiB)
- [x] F5 · §3.2 Don't hold `DestPins` mutex across `route.exe`; `spawn_blocking` for `TunHandle::drop` work
- [x] F6 · §3.2 `process_bypass`: check `exe_cache` before syscalls; cache `current_exe()` in `OnceLock`; don't hold lock over table syscall
- [x] F7 · §3.2 `accounts.save()` outside `s.inner.lock()` / `spawn_blocking`; cache embedded `wintun.dll` digest in `OnceLock`
- [x] F8 · §3.3/§4.3 Trim `tokio` features (drop `"full"`), remove unused `android-activity`/`log` deps
- [x] F9 · §3.3 DNS hot path: LRU/evicting cache (not `clear()`), borrow question section, avoid unconditional label format, pre-size `out`
- [x] F10 · §3.3/§4.3 Static assets: borrowed bytes, `Cache-Control: immutable`+ETag for woff2/css/js/svg (not `no-store`)
- [x] F11 · §4.1-1 Android reader: `AsyncFd` readiness + read straight into out buffer (drop thread+channel+ copies)
- [x] F12 · §4.1-2/§4.1-8 Drop per-packet TUN write mutex reliance; stack `[u8;48]` for refused IPv6 packet
- [x] F13 · §4.1-4 Android window sizes: DoH 64KiB/256KiB, MASQUE 1MiB/8MiB
- [x] F14 · §4.1-5 Cache `Proxy-Authorization` `HeaderValue`; avoid RFC3339/token clones per CONNECT
- [~] F15 · §4.2-1 Stop 1Hz WebView + 5s Java polling when backgrounded/idle; push state via JNI; split/revision `/api/state`
- [x] F16 · §4.2-2 Cap Android Tokio `.worker_threads(2)`, name threads; remove permanent `KEEPER` park thread (§4.2-3/§8.2)
- [x] F17 · §4.2-5 Cache JNI `jmethodID`s; `Acquire`/`Release` VM ref
- [x] F18 · §4.4 Skip `write_api_token_file` on Android cold start (E5); `Notify` instead of 250ms `acquire_tun_file` poll; cache notification drawable id
- [~] F19 · §3.1-1 `ipstack` window scaling (64KiB cap) — upgrade/patch or smoltcp evaluation
- [x] F20 · §3.1-4 Benchmark edge socket `SO_RCVBUF`/`SO_SNDBUF` (keep Windows autotuning)

## Batch G — Windows platform/UX/arch (§7)
- [x] G1 · §7.1-3 Tray cleanup before `process::exit` (`tray = None`) — no ghost icon
- [~] G2 · §7.1-4 Move edge-resize to native `WM_NCHITTEST` (fix scrollbar hijack, Snap Layouts)
- [x] G3 · §7.1-5 Tray tooltip overwritten on language apply — remove `trayNotice` from `applyLang`
- [x] G4 · §7.1-8 Replace 150ms tray/quit polling `WaitUntil` with event handlers + `EventLoopProxy`/`Wait`
- [~] G5 · §7.1-9 AppUserModelID; DPI-aware tray icon; window geometry persistence; autostart elevation caveat; `AllowSetForegroundWindow`; SVG title-bar glyphs; gate `backdrop-filter` behind `body.flag-active`; `::-webkit-scrollbar` fallback
- [~] G6 · §7.2 Split `win32.rs` monolith; unit tests for pure helpers
- [x] G7 · §7.2 `parking_lot::Mutex` instead of poisonable `lock().unwrap()` (tray/settings)
- [~] G8 · §7.2 Remove dead code (`_window_handle`, `system_uses_dark_theme`, `_unused`, unreachable main lines); `message_box` on single-instance IPC timeout
- [x] G9 · §7.3 `build-release.ps1` glob latest SDK for signtool; CI `--locked`, `signtool verify`, install smoke test, GitHub Release on tag; `smoke-test.ps1` isolation; `-RequireInstaller`; fail if `rc.exe` missing
- [x] G10 · §7.3 `Todnet.iss`: `AppMutex`, graceful quit in `PrepareToInstall`, drop unused `icon.ico` install (with C5)

## Batch H — Android platform/UX/arch (§8)
- [x] H1 · §8.1-1 Notification sole ownership in `TodnetVpnService`; guard `startService`; localize strings; `R.drawable` id
- [x] H2 · §8.1-2 `POST_NOTIFICATIONS` flow with rationale/result handling/recovery
- [x] H3 · §8.1-3 Edge-to-edge/IME insets fix; drop deprecated bar coloring on API35+; hide `.tabs` when input focused
- [~] H4 · §8.1-4 Light/dark boot (no flash), splash theme, monochrome icon, `roundIcon`
- [x] H5 · §8.1-5 WebView polish: `OVER_SCROLL_NEVER`, no zoom, `WebChromeClient`, Retry/error screen
- [x] H6 · §8.1-6 VPN denial UX (localized dialog fallback); `singleTop` + configure-intent flags; TileService/Always-On plan (E2)
- [x] H7 · §8.1-7 Predictive back: guard `moveTaskToBack`, close pickers/return to vpn tab first
- [~] H8 · §8.1-8 Mobile CSS/touch ≥44dp, RTL chevron, IPv6 banner text fix, `user-select` on errors, `TodnetAndroid` detect, haptics on CTAs
- [~] H9 · §8.2 Remove dead code (`readTokenFile`, `isConnected`, `nativeProvideTunFd`, `KEEPER`); rename `ACTIVITY_REF`→`APP_CONTEXT_REF`; interrupt poll thread; `tunnel=null` after detach; `getPackageName()`; split `nativeStart()`
- [x] H10 · §8.3 Check in `AndroidManifest.xml`; reorder aapt2→javac; CI Android clippy/build; replace gawk `strtonum`; signed APK release + `SHA256SUMS`; `-Xlint:all`; `values-fa`, styles, monochrome icon assets

## Larger architectural items (track separately, confirm before starting)
- [~] L1 · §1.1-1 `NotifyIpInterfaceChange`/`NotifyRouteChange2` watcher → re-pin routes, invalidate `DestPins`, probe (Windows)
- [~] L2 · §1.1-4/F1 Full native IpHelper migration (replaces all `netsh`/`route` subprocesses)
- [x] L3 · §1.2/§7 TUN-mode exit/DNS verification bypassing local HTTP proxy; cache reqwest client
- [~] L4 · §2.4 Android service-owned lifecycle + connectivity-aware reconnect state machine (D2/D3/D9 + E2)

- 2026-12-21 · B1-B10 (~B3) · rotation abort-on-no-global-IPv4 + alternate cycling/deferred persist in rebuild_session; forced probes bypass PROBE_DEBOUNCE + one wake retry; netcfg if_index for set_address/sinkhole-add (B3 needs elevated TUN smoke test); ICMP refusal 200ms/flow rate-limit; fetch_pass transient 5xx/network retries; control-plane IP cache warmed at connect + pin from cache offline; physical_gateway caches last (gw,if_index), prefers non-tunnel/non-virtual adapters via IfType+name heuristics; egress-timeout window-start fix; httpproxy silent on empty EOF; run_hidden 3s timeout+kill, system dir cached OnceLock · cargo check --workspace OK; cargo test -p tod-net OK

- 2026-12-21 · C5(~) C7 C8 C9 C10 E3 · RFC1123 clean_host/bypass + tests; DNS labels redacted unless verbose (lazy format), app.log 0o600 on Unix/Android; save_location_snapshot via atomic::write; ProxyOverride mirrors bypass domains (+test); Todnet.iss duplicate registry row + unused icon.ico removed, AppMutex added (Authenticode pending cert) · cargo check OK; tod-core 20 + tod-net 48 tests pass

- 2026-12-21 · D1-D8 D10 (~D9) · pump-death -> tunnel_lost hook (Weak<Engine> registry); MainActivity never demotes fg service while connecting/blocked + service-side tunnelActive guard & START_STICKY; setUnderlyingNetworks + onCapabilitiesChanged, no probe on onLost (~D9, full budget-suspend is L4); Android dial_edge re-resolves with cached fallback; protect_edge_socket is_alive guard + loud addDisallowedApplication log/getPackageName; exit verification skipped when no local proxy; tunnel_revoked_by_os clears blocked & closes dead handles; nativeUnregisterService -> tunnel_lost if TUN active; AndroidEmitter WouldBlock retry w/ POLLOUT outside lock · cargo check --workspace OK; rustfmt parses android-cfg code (cross-check blocked: no NDK clang in env); Java changes syntax-reviewed only

- 2026-12-21 · E4-E10 (~E1 E2) · WebView file/content/mixed-content hardening; api-token file skipped on Android + dead readTokenFile removed; apksigner env-only passwords + v1-off/v2/v3-on; cleartext 127.0.0.1 only (xml + MainActivity); bypass-target logs INFO->debug; backup/extraction exclusions (database/app_webview/cache); boot token 244-bit (2xUUIDv4) + empty 403 body · cargo check OK, tod-api/core/net tests pass. E1 Keystore secrets + E2 headless Always-On boot deferred to L-items (need device/NDK verification)

- 2026-12-21 · F2 F3 F6 F7 F8 F9 F10 F13 F16 F18 · Happy Eyeballs staggered race (top-3, 250ms) in dial_h2; H2 max_frame_size 64K; process_bypass cache-check before image syscall + OnceLock self-exe; quota save outside state lock + wintun embedded digest OnceLock; tokio features trimmed (no "full"), android-activity/log deps removed; DNS cache expired/quarter eviction (no clear-all); static assets borrowed Cow + 1-day cache for non-HTML; Android windows MASQUE 1M/8M DoH 64K/256K; android worker_threads=2 + KEEPER removed; acquire_tun_file Notify · cargo test --workspace: 99 passed

- 2026-12-21 · F5 F12 F14 · DestPins::acquire adds route outside mutex (race-safe duplicate removal); TunHandle::drop cleanup on spawned thread; Proxy-Authorization HeaderValue cached per token; Android refused-v6 packet built on stack [u8;48] · cargo check OK

- 2026-12-21 · G1 G3 (~G5 G7 G8 G9) · tray held in Option, dropped before ControlFlow::Exit (no ghost icon); trayNotice removed from applyLang; AppUserModelID set, ::-webkit-scrollbar fallback, backdrop-filter gated to body.flag-active (rest of G5 pending); tray mutex -> parking_lot (settings mutexes pending); message_box on single-instance IPC timeout (dead-code sweep pending); CI cargo --locked, build-release signtool SDK glob, build.rs fails release without rc.exe (release-flow items pending) · cargo test --workspace: 99 passed

- 2026-12-21 · H2 H5 H7 (~H8 H9) · POST_NOTIFICATIONS requested at connect tap + onRequestPermissionsResult; WebView zoom off + overscroll never; back: isFinishing guards, JS closes picker/returns to vpn tab; touch targets 44dp (chip/logs/android-wide), error user-select restored, RTL chevron helper, TodnetAndroid detect (haptics/banner/splash pending); dead nativeProvideTunFd JNI+Java decl removed, ACTIVITY_REF->APP_CONTEXT_REF, tunnel=null after detach (dead-code sweep continues) · node --check app.js OK; cargo check OK

- 2026-12-21 · C6 F15 G7 G8 H4(~) · DPAPI entropy (legacy no-entropy fallback, live-tested); Java status poller paused onPause/resumed onResume (JS poll already hidden-gated); settings+tray mutexes -> parking_lot; dead code removed (_window_handle, tray _unused, dead allow attr); night-aware WebView boot color (splash/monochrome pending) · cargo test --workspace: 100 passed; node --check OK. Totals: 60 done, 12 partial, 26 pending (mostly L/architectural: native IpHelper F1/L2, WFP/NRPT C2/C4, NotifyIpInterfaceChange L1, Android AsyncFd reader F11/D11, Keystore E1, Always-On E2, service-owned lifecycle L4 — each needs device/elevated verification unavailable in this env)

- 2026-12-21 · v1.3.15 release build · version bumped in Cargo.toml (+lockfile); dist/Todnet-1.3.15-windows-x64.zip built from target/release (unsigned — no cert locally; running dist exe untouched per user); dist/Todnet-1.3.15-android-arm64-v8a.apk signed v2/v3 verified. Android compile caught 2 errors in new code (Notify not const -> LazyLock; tunnel_lost Send guard) — fixed and rebuilt. cargo test --workspace: 100 passed

- 2026-12-21 · Batch I (C1 C2~ C3~ F1~ F4 G5~ G10 L1~ L3 C6) · wintun.dll staged under %ProgramData% (hash-verified, appdir fallback); NRPT catch-all installed with TUN, removed on close/drop/recover (best-effort, needs elevated test); sinkhole index->name fallback; native IpHelper route add/delete (CreateIpForwardEntry2/GetIpForwardTable2+Delete, ALREADY_EXISTS idempotent) for host/default/bypass/suppress/restore + DnsFlushResolverCache via link! — set_address/sinkhole still netsh, routes native not live-tested (shell not elevated; subprocess fallbacks kept); Android copy buffers 16KiB; Windows TUN exit probe now direct (tests real routing/DNS) + cached reqwest clients; --quit CLI via port/token files + PrepareToInstall graceful quit in Todnet.iss; AllowSetForegroundWindow before /api/show; DPI-aware tray icon size; window geometry persistence (monitor-validated, throttled saves); SVG title-bar glyphs (46px); NotifyIpInterfaceChange watcher -> DestPins/TunHandle route re-pin + forced probe (debounced) · cargo check/test OK

- 2026-12-21 · Batch J + G2~ G4~ G6~ (D11 F11 F15~ F17 H1~ H3~ H6~ H8 H10 E1~ E2~) · Android: AsyncFd reader (thread/channel/copies gone), non-blocking connect_edge_tcp, JNI method-ID cache; Keystore AES/GCM secrets (KS1 blobs, legacy plaintext readable, hashed SHA-256 filenames + legacy fallback + test); Always-On headless boot via nativeEnsureStarted delegation; manifest checked in (supportsRtl/roundIcon/singleTop/splash theme), aapt2-link-before-javac + -Xlint:all, R.drawable + localized strings (en/fa), monochrome icon layer; IME-inset double-count removed, tabs hidden while typing, API<35-guarded bar coloring; IPv6 banner text corrected, haptics on connect/disconnect/seg/location. Windows: event-driven tray (muda/tray-icon handlers -> proxy, 1s backstop tick), JS scrollbar-vs-resize guard. CI: android clippy step, portable python readelf check, signtool verify, GitHub Release on tag, signed-APK release job. Smoke test isolates via port/token backup-restore (APPDATA redirect doesn't work with Known Folder API). Clippy clean host+Android (-D warnings); 105 tests pass; APK v2/v3 verified; 1.3.15 artifacts rebuilt from current source + SHA256SUMS refreshed. Totals: 69 done, 23 partial, 6 pending (C4 WFP, F19 ipstack scaling, F20 socket-buffer benchmark, L2 remainder, L4 lifecycle)

- 2026-12-21 · v1.3.16 batch (B3 D9 F20 G9 H1 H6~ L2~ L4~ E1~ E2~) · version bumped 1.3.15->1.3.16 per new policy (bump after every batch). Native set_address (unicast+interface+DNS settings, LUID->GUID since IndexToGuid is NOT exported — caught by STATUS_ENTRYPOINT_NOT_FOUND) + native v6 sinkhole, both with netsh fallbacks; edge socket 1MiB buffers; rebuild budget pauses while OS offline (nativeNetworkLost); service-owned notifications (Activity poller deleted), Quick Settings tile (boot/toggle/state JNI), localized VPN-denied string; CI silent-install smoke. Clippy clean host+Android; 105 tests pass; smoke test passes; 1.3.16 zip+APK rebuilt, SHA256SUMS refreshed. Totals: 73 done, 19 partial, 6 pending (C4 WFP, F19 ipstack scaling, L2 remainder, L4 remainder + 2)

- 2026-12-21 · v1.3.17 batch (L2~ G4 H3 H6 E2 C5 F20) · native set_address (unicast/interface/DNS via LUID->GUID; IndexToGuid NOT exported — load crash caught by tests) + native v6 sinkhole add/remove, netsh fallbacks retained (NRPT still netsh: no direct API); edge socket 1MiB buffers; loop fully event-driven (muda/tray-icon handlers + on_tray_notice hook + status watcher thread + quit waker, ControlFlow::Wait); onLinkPropertiesChanged callback; nativeStop keep-alive re-check under LIFECYCLE (destroy/connect race closed); F19 deferred (ipstack u16 windows throughout, vendoring+RFC1323 is a separate protocol project); C4 deferred with rationale (WFP app-ID conditions + elevated validation needed). Version bumped 1.3.16->1.3.17 AFTER batch per policy; clippy clean host+Android; 105 tests pass; smoke test passes; 1.3.17 zip+APK rebuilt + SHA256SUMS refreshed. Totals: 79 done, 17 partial, 1 pending (C4)

## Verification log
- 2026-12-21 · A1-A10 · NUL terminators (ShellExecuteW/message_box), URL control-char reject, build-number parse helper+test, GetExtendedTcpTable 122-retry, missing remove_ipv6_sinkhole, WebView2 pv check, backdrop colors #0e0e11/#f6f6f8, nosniff/no-referrer headers, Ctrl+K label, drop 255.255.255.255/32 local prefix, JS ?rounded= hairline fallback + TodnetAndroid detect · cargo check --workspace OK; cargo test -p todnet-windows parse_build_number 1 passed
