# Todnet v1.3.10 — Complete Codebase Review (Windows + Android)

**Scope:** `foxy-rust` at commit `c8eea7d` (v1.3.10), read-only; no code changed, no builds/tests/network run.

**Method:** 14 specialist reviews — 7 areas × separate Windows and Android experts — validated against source. I re-read the highest-impact claims myself; those are marked **[verified]**. Runtime behaviour is untested unless stated.

**Path note / correction:** the git root is `C:\Users\Expertbook\Desktop\projects\foxy`; CI lives at `.github/workflows/ci.yml` in the parent, not inside `foxy-rust`. Two subagents therefore wrongly reported "CI missing": CI **does exist** (Rust fmt/clippy/tests, UI node tests, headless smoke, cargo audit, signed Windows release) — but it has **no Android job**, and several Android/Windows shell findings stand.

**Legend:** P0 critical · P1 high · P2 medium/polish. Effort: S < 1 day, M a few days, L week+.

---

## 1. Highest-priority actions

1. **Windows — remove the TUN rebuild deadlock.** Rebuild re-resolves the edge through the dead TUN DNS relay (`engine.rs:1852-1940, 2049-2085`); pin resolved edge IPs and reuse them. (S–M)
2. **Android — make VPN revoke/TUN death reach the engine.** Currently UI/notification stay "Connected" while traffic goes direct (`TodnetVpnService.java:164-169`; `lib.rs:120-129`; `tun/android.rs:44-46, 440-446`). (S–M)
3. **Android — move runtime ownership from Activity to `TodnetVpnService`.** A ≤5–8 s stale poller flag decides tunnel teardown, lifts kill-switch blocks on swipe-away, demotes FGS during rebuild, and always-on/process-death are broken (`MainActivity.java:438-441, 272-379`). (M–L)
4. **Windows — fix teardown vs exit, shutdown cleanup, and kill-switch route persistence.** Quit races `process::exit` (`win32.rs:68-96, 925-944`); shutdown skips cleanup; suppressed physical default routes live only in memory (`tun/mod.rs:195-229`). (M)
5. **Windows — load Wintun only after verifying its signature and stop elevating user-writable binaries.** `wintun-bindings` calls `LoadLibraryW` before `verify_signature`; app trusts `%APPDATA%` DLL by size; per-user install is elevated by path. Local user → admin. **[verified]** (M–L)
6. **Android — stop serving the API token on `GET /` unauthenticated.** Only `Host` is checked; any app can extract the token and control the VPN. **[verified]** (S)
7. **Both — raise H2 flow-control windows (1 MB → 4–8 MB per stream), cache the TLS config/resumption, fix Android `poll_write` blocking and Windows 8 KiB proxy copies.** (S–M)
8. **Android — 16 KB page alignment + backup exclusion.** Shipped APK has `p_align=0x1000`; `allowBackup` is on with plaintext tokens. (S/M)
9. **Both — add Android CI and lifecycle tests**; Windows CI currently compiles an empty Android stub. (S–L)
10. **Both — add OS power/network-change hooks** (no such hooks exist anywhere) to cut 25–55 s detection/recovery. (M)
11. **UI — tell the truth about protection and make kill-switch block escapable.** "Protected" shows before/without exit verification; blocked-error screen has no Disconnect. **[verified]** (S)
12. **Windows — install machine-wide/admin-only and split elevated operations out of the UI process.** (S–M)

---

## 2. Connection consistency & reliability

### Windows

- **P0 — TUN rebuild routes its control plane through the tunnel being rebuilt.** `rebuild_session`/`dial_edge` re-resolve the edge via system DNS while the TUN adapter/routes are up and `session=None`; DNS hits the TUN DoH relay, which needs a tunnel session → 60 s budget → Error/blocked (`engine.rs:1852-1940, 2049-2085`; `masque.rs:133-145, 356-359`; `tun/mod.rs:594-604`; `dns.rs:390-406`). Two reviews independently flagged this; rotation already pre-pins alternates for the same reason. **Fix:** persist/pin edge IPs with config, pin control-plane hosts for the TUN lifetime, re-pin on gateway change. (S–M)
- **P1 — No power/network-change hooks.** No `WM_POWERBROADCAST`, `NotifyIpInterfaceChange`, or `NotifyAddrChange`; probes rely on 30 s ping/25 s timeout; rebuild fails after 60 s and never retries when networking returns; edge pins stay bound to the old gateway/if_index (`tun/mod.rs:169-190, 594-604`; `masque.rs:511-516`; `engine.rs:685-693, 1892-1900`). **Fix:** event hooks → immediate probe, re-pin, supervisor retry with capped backoff while network is up/blocked. (M)
- **P1 — Crash while kill-switch-blocked deletes physical default routes tracked only in memory** (`netcfg.rs:123-151, 735-738`; `tun/mod.rs:214-228`; startup recovery only clears IPv6; `panic="abort"`). Persist `killswitch-restore.json` before deletion and restore at startup. (S–M)
- **P1 — Reconnect from a blocked TUN can only dial an already-pinned edge IP;** choosing a new location/DNS change routes the dial into the draining adapter → 20 s fail and stays blocked (`engine.rs:1218-1220, 1246-1251, 1256-1259, 1273-1292, 1342-1352`). Pre-pin resolved edge IPs via `physical_gateway` before dial; prefer last-good pinned IP. (S)
- **P2 — Idle liveness is slow (30 s tick + 25 s timeout ≈ 55 s); 8 s probe escalation can kill a recovering session; only `TCP_NODELAY`, no TCP keepalive** (`masque.rs:381-384, 511-516`). Add keepalive, shorter ping when traffic flows, probe on read-stall, distinguish TCP vs H2 timeout. (S)
- **P2 — Autostart silently downgrades TUN mode to proxy mode:** `tun_mode = tun_mode && is_elevated()` (`server.rs:2490-2491`; HKCU Run launch in `win32.rs:408-416`); start-minimized gives no feedback. (M)
- **P2 — System-proxy drift invisible; restore clobbers user changes** (`sysproxy.rs:165-197, 310-323`). Periodically/event-driven check; restore only values still matching what we wrote. (S)
- **P2 — Cancel during rebuild drops kill-switch block in proxy mode without system proxy** (`engine.rs:1135-1139, 1149-1155, 904-909`); stale `next_rebuild_location`/rotation state not cleared (`engine.rs:776` vs `1005/1008`). Include kill switch from `last_config` in `still_blocked`; clear rotation state on connect/disconnect. (S)
- **Verified solid:** generation guards around publication/cancel/disconnect/teardown; session-death identity check + rapid-death cap; pass renewal loop with live token push; rotation pre-pins alternates; TUN kill-switch drain via writer handle + suppressed-route transfer; proxy crash snapshot/restore; single-instance focus via loopback + `no_proxy`.

### Android

- **P0 — VPN revocation/TUN death never reaches the engine.** `onRevoke` → `nativeTunnelRevoked` → `clear_tun_fd()` only drops a parked fd; live pump owns its own `File`; Java closes an already-detached PFD; pump exits silently and engine state stays `Connected` (`TodnetVpnService.java:136, 163-169`; `lib.rs:120-129`; `tun/android.rs:44-46, 55-66, 236-239, 440-446`). **Fix:** revoke/pump-exit triggers generation-guarded `tunnel_lost()` (block if kill switch on, else Error + teardown) and Java demotes/stops the service. (S–M)
- **P1 — Activity `finish()` decides tunnel ownership from a 5 s-stale boolean.** `isConnected` set only by the poller; `onDestroy` calls `nativeStop` + `stopService` iff `isFinishing() && !isConnected` (`MainActivity.java:51, 307, 320, 373, 438-441`). Swipe-away within 5 s of connect kills a healthy tunnel; finishing during rebuild kills TUN; a blocked/kill-switch `Error` state counts as "not connected" so swiping lifts the kill switch; disconnect-then-finish within 5 s leaks runtime. **Fix:** service-owned runtime; synchronous tunnel truth; never infer from poller. (S–M)
- **P1 — FGS/notification flipped off at rebuild start and never restored.** Poller cancels `NOTIFICATION_ID` (same ID as FGS) and sends `ACTION_STOP_FOREGROUND` when `connected==false`; rebuild never calls `establishTunnel`; promotion failures swallowed (`TodnetVpnService.java:30, 71-84, 135`; `MainActivity.java:307, 336-370`). **Fix:** drive FGS from "TUN up/blocked/reconnecting"; distinct IDs; log/retry promotion. (S–M)
- **P1 — No network-change/screen-on awareness; `protect()` binds edge sockets to the current underlying network** (`masque.rs:304-313`). Handover leaves edge dead; idle recovery 25–55 s; active recovery ~29 s. **Fix:** `NetworkCallback` + `ACTION_SCREEN_ON` → JNI `nativeRequestProbe()` / forced rebuild. (M)
- **P1 — Tunnel cannot survive process death; always-on VPN broken.** `START_NOT_STICKY`, intent ignored; runtime only created from Activity `nativeStart`; system always-on start registers hooks but no Rust/TUN; destroyed service leaves stale `SERVICE`/hooks so `protect` fails closed (`TodnetVpnService.java:156-161, 171-176`; `lib.rs:134-261`). **Fix:** service-owned runtime, sticky/always-on path, clear hooks on destroy. (L)
- **P2 — `AndroidDevice::drop` can deadlock on a full 128-packet channel** (reader in `blocking_send`, `Drop` joins before dropping `rx`; 2 s abort can't stop sync drop) → leaked TUN fd/blackhole + pinned worker; wake write after reader closed may SIGPIPE (uncertain) (`tun/android.rs:97-112, 262, 305, 313-319`). Drop/take `rx` before join or `try_send`; dedicated writer. (M)
- **P2 — Stale Activity `GlobalRef`/`ndk_context` on relaunch; `setMetered(false)` and stale underlying-network metadata** (`lib.rs:142-144`; `TodnetVpnService.java:105-107`). (S)
- **Verified solid:** `detachFd`/`from_raw_fd` ownership; protect fail-closed + re-protect after establishment/rebuild; 6 s hook-wait loop; self-pipe reader wake; rebuild correctness shared with Windows; manifest targetSdk 35 + `specialUse` FGS.

---

## 3. Performance & speed

### Windows (plus shared)

- **P0 — H2 stream window caps throughput per flow** (`masque.rs:277-285`; DoH `dns.rs:739-742`): 1 MB stream / 16 MB conn / 16 KB frames (default, no-op). Ceiling ≈ window/RTT: ~80 Mbps @100 ms, ~53 @150 ms, ~40 @200 ms, ~20 @400 ms; aggregate ≈16 MiB/RTT. **Fix:** 4–8 MB stream window, 16–32 MB connection, optionally larger frames if the edge SETTINGS allow. (S)
- **P1 — Proxy path copies 8 KiB vs TUN's 64 KiB** (`stats.rs:251-271`; `socks5.rs:183`; `httpproxy.rs:316`); `TunnelConn::poll_write` heap-allocates `Bytes` per chunk (`masque.rs:1093`). Use 64 KiB counted copies. (S)
- **P1 — Edge dials are serial and TLS config is rebuilt per dial, no resumption** (`masque.rs:329-342, 371-434`; `dns.rs:1002-1017`); one blackholed IP consumes the 20–30 s budget (`engine.rs:1273-1276, 2076-2079`). **Fix:** staggered Happy Eyeballs (~250 ms), 3–4 s per attempt inside the deadline, cached `Arc<ClientConfig>` per ALPN. (M)
- **P1 — TUN connect fully serial with ~10 subprocess spawns** (`engine.rs:1192-1358`; `tun/mod.rs:360-427`; `netcfg.rs:80, 561-584`). Overlap adapter setup with Guardian/dial, parallelize route adds, faster polling. Est. 0.3–1.5 s saved (unmeasured). (M, medium risk)
- **P1 — ipstack TCP windows are u16 with no scaling** → TUN TCP ≈ 5 Mbps/direction at 100 ms RTT (`tun/mod.rs:489-499`; `ipstack 1.0.1 tcb.rs:199-200`). Patch/fork for window scaling or replace stack. (L)
- **P2 — Logging hot path:** eager `format!`, timestamp built before verbose gate, per-record `metadata()` + unbuffered write + flush under a global `std::sync::Mutex` on Tokio workers (`log.rs:229-231, 301-327, 360-366`); callers eagerly format. Add an `enabled(layer)` gate, defer timestamp, track length, buffered background writer. P1 only with verbose/file logs. (S)
- **P2 — Per-flow allocation:** `Dialer::record` builds 5 strings + timestamp under a mutex on every tunnel flow into a 12-entry ring (`engine.rs:306-324, 391`); bearer `String` per CONNECT (`masque.rs:738, 819`). (S)
- **P2 — 1 Hz full-state snapshot:** clones settings + locations, reserializes every poll (`server.rs:521-553`); UI rebuilds topbar/details `<dl>` each second (`app.js:330-338, 1102-1109, 1944`). Split `/api/status`, ETag/304, skip unchanged DOM. (S)
- **P2 — Process-bypass lookup cost (only when list non-empty):** `OpenProcess`/`GetProcessTimes`/`QueryFullProcessImageNameW` before cache check; `GetExtendedTcpTable` snapshot under global lock every 300 ms (`process_bypass.rs:110-111, 212-243, 259-271`). (M)
- **P2 — Latency probes:** failures never cached; 6-way × 3 s; DNS re-resolved per probe (`latency.rs:13, 130, 162-186, 251+`). (S)
- **Verified solid:** DNS relay (coalescing 256, TTL cache, singleflight setup, failure bench + half-open, separate budgets, warm-up, semaphores); per-flow TUN JoinSet with 64 KB counted copies; proxy `set_nodelay`; shared control-plane TLS client with webpki roots; keepalive/probe debounce; live-pass reuse.

### Android

- **P0 — `poll_write` blocks a Tokio worker up to 5 ms inside async poll and self-wakes** (`tun/android.rs:137-175`); ipstack's single `select!` runs reads and `write_all` sequentially (`ipstack lib.rs:320-339, 437`). Under backpressure: worker pin, ~200 Hz spin, TUN unread for all flows. **Fix:** `AsyncFd` readiness or dedicated bounded writer thread. (M)
- **P0 — 1 MB H2 stream window caps mobile throughput** (same numbers as Windows); DoH shares the limit. (S)
- **P1 — TLS config rebuilt per dial/DoH → full handshake RTT + verify CPU, no tickets.** (S)
- **P1 — 30 fps per-dot canvas underneath 22 px `backdrop-filter` panels** (`flagbg.js:249-252, 280-288, 309-326`; `app.css:205-206, 594-595, 796-797, 1037-1038`): sustained GPU/CPU/battery, scroll jank on mid/low-end phones. Pause during scroll/battery saver, DPR cap 1–1.25, batch dots/sprite/shader, drop blur while animating. (M)
- **P1 — Permanent Java 5 s poller + heavyweight 1 Hz `/api/state`:** poller runs while backgrounded, re-reads token file, opens a connection + `disconnect()` each round, parses full JSON; WebView clones full `locations` each second. Add `/api/status` (state + country) for Java, slow/event-drive in background, ETag/`locationsRevision`. (S)
- **P1 — Per-flow buffers and packet copies:** 64 KB × 2 per flow (~128 KB/flow; ~13 MB at 100 flows; `stats.rs:168-173`; `tun/android.rs:556-577`); ≥3 outbound copies per packet (`to_vec()` `tun/android.rs:305`, ipstack `packet.rs:71`, `Bytes::copy_from_slice` `masque.rs:1093`; inbound `to_bytes()` Vec `ipstack lib.rs:425`). Smaller/reusable buffers; pool into h2 `Bytes`. (S/M)
- **P1 — IPv6 advertised but sinkholed** (`TodnetVpnService.java:119-124`; `tun/android.rs:465-472, 588-609`): IPv6-preferring apps fail/fail over on NAT64/464XLAT carriers. (M/L)
- **P1 — `setMetered(false)` marks cellular VPN unmetered**, bypassing Data Saver/JobScheduler (`TodnetVpnService.java:105-107`). Remove or derive from active network. (S)
- **P2 — 30 s H2 PING keepalive while idle** (`masque.rs:514`) can hold the cellular RRC tail active; 60–120 s idle / skip while data flows. (S)
- **P2 — APK packaging:** compressed `.so`, `extractNativeLibs="true"`, `zipalign -f 4` (`build-apk.ps1:130, 197, 218`); measured ≈4.5–4.8 MB APK, ≈8.9–9.3 MB `.so`. Uncompressed lib + `extractNativeLibs=false` + proper alignment (see 16 KB item). (S/M)
- **P2 — Direct/bypass sockets lack `TCP_NODELAY`** (`engine.rs:501-580`) → Nagle + delayed-ACK ~40 ms on small writes. (S)
- **Verified solid:** TUN reader blocks in `poll` with zero idle wakeups; UI polling stops when hidden; reduced-motion/30 fps flag; auto-connect spawned not awaited; edge `TCP_NODELAY`; release LTO/strip.

## 4. Transport / TUN / DNS / UDP / IPv6

### Windows

- **P0 — TUN rebuild DNS deadlock** (see §2).
- **P1 — UDP/QUIC not carried; HTTP/3 unimplemented** (`tun/mod.rs:1400-1422`; `masque.rs:815-825`; `engine.rs:1181-1186`): non-53 UDP → ICMP port-unreachable; QUIC pays a fallback RTT; WebRTC/VoIP/games fail. Fast-fail is well implemented. Probe edge CONNECT-UDP/h3 feasibility; otherwise document TCP+DNS contract. (L)
- **P1 — IPv6 sinkhole fails open even with kill switch:** `netsh` failure returns success with `sinkhole=false`; only a status flag (`tun/mod.rs:688-704, 140-155`), unlike DNS which aborts under kill switch. On a v6-capable host traffic can leave untunneled. **Fix:** with kill switch + global IPv6 + failed sinkhole, refuse connect or install firewall block. (S)
- **P2 — Per-app bypass miss race:** table miss within 50 ms of a snapshot skips refresh and returns `None` (`process_bypass.rs:108-111, 212-242`) → bypass-listed app's burst enters tunnel. Refresh once on miss (rate-limited) or attribute at accept. (S)
- **P2 — Kill-switch ordering/config gaps:** direct-dials bypass domains before `blocked` check (`engine.rs:345-359`); `Settings::load` accepts `kill_switch` + `direct_fallback` both true while save/API enforce exclusivity (`settings.rs:210-211, 277-279`; `server.rs:1729-1735`); during rebuild `blocked=false`, so imported config could go direct. Check `blocked` first; normalize on load/connect. (S)
- **P2 — No Happy Eyeballs** for direct/edge dials (up to 8 addresses × 5 s; edge serial). RFC 8305 staggered connects. (M)
- **P2 — Custom DoH is host-only and silently falls back to Google** when primary is benched (`dns.rs:27-30, 317-326, 716`; `settings.rs:304-312`). Parse host/path/port; use operator-matched secondary or fail. (S)
- **P2 — Proxy mode refuses LAN that TUN carries; plain HTTP proxy is one-request-per-connection and strips `Upgrade`** (`socks5.rs:144-154`; `httpproxy.rs:238-254, 375-383, 777-779, 797`; `engine.rs:528-538`). Unify private-destination policy. (M)
- **P2 — Elevated TUN trusts user-writable `wintun.dll` by size** (`tun/mod.rs:42-76`) — see §5. (S to hash-check; full fix in §5)
- **Verified solid:** h2 CONNECT omits `:scheme`/`:path`, authority/port validation; 401/407 rejects pass + wakes renewal; renewed tokens reach live streams; 128-stream cap; ping/probe; DNS relay validation/coalescing/TC-fallback/dedup; System32-qualified netsh/route; strict HTTP framing; SOCKS5 CONNECT-only; bundled webpki roots.

### Android (plus shared)

- **P0 — TUN carries no UDP except DNS** (`tun/android.rs:580-632`; `tun/mod.rs:1349-1423`); every other UDP refused with synthesized ICMP. **ICMP quotes are malformed:** ICMPv4 sets quoted UDP length/checksum to 0 (`icmp.rs:32-38`); ICMPv6 sets payload/UDP length 8, checksum 0 (`android.rs:593-605`); whether Android's kernel accepts them is unverified. **Fix:** CONNECT-UDP if the edge supports it; otherwise quote real datagrams and document TCP+DNS as the contract. (L / S)
- **P1 — DNS returns real AAAA/SVCB IPv6 hints the tunnel cannot carry** (`dns.rs:1114-1166`); clients pick v6 then hit the sinkhole; Private DNS DoT to `198.18.0.2:853` refused locally (`android.rs:473-484`). Answer AAAA with NODATA while v4-only; keep `::/0` backstop. (S–M)
- **P1 — Always-on/lockdown unsupported** (see §2/§6). (M–L)
- **P1 — DNS fails instantly during session replacement:** `dial_tunnel_flow` returns "no usable upstream" immediately (`engine.rs:452-492`); DNS maps to `Contended` and returns without waiting despite the 6 s budget (`dns.rs:527-577, 690-699, 403`). Wait/retry within deadline for session publication. (S)
- **P2 — Per-app bypass is dead on Android:** resolver returns empty/None off-Windows (`process_bypass.rs:195-198, 317-320`); UI hides controls but settings still propagate (`server.rs:1633-1637`). Implement UID attribution or remove claim/path. (M)
- **P2 — Local proxies unauthenticated on loopback** — see §5. (S–M)
- **P2 — Metering/backup/token issues** — see §5.
- **Verified solid:** protect ordering (fail-closed, re-protect after establishment/rebuild); DNS relay hardening (transaction-ID rewrite, question validation, TTL cache, EDNS key, TCP/DoT fallback); direct/bypass private refusal; TLS verified webpki; cleartext loopback-only; IPv6 does not leak (`::/0` captured and refused).

---

## 5. Security & privacy

### Windows

- **P0 — Wintun load-before-verify + user-writable elevation [verified].** See §1 item 5. Details: size-only trust/rename fallback `tun/mod.rs:46-68`; `wintun-bindings 0.7.40 lib.rs:98-107` calls `get_dll_absolute_path` → `LoadLibraryW` (`verify_binary_signature.rs:234-236`, FIXME says DllMain executes) before `verify_signature`; installer `PrivilegesRequired=lowest` + `{autopf}` per-user -> `%LocalAppData%\Programs\Todnet` (`Todnet.iss:17-18, 44-46`); elevation `ShellExecuteW("runas", current_exe)` (`win32.rs:251-269`). Fix: verify Authenticode/signer and pin the expected signer before any load (e.g. `WinVerifyTrust` on path/handle), stage verified DLL in an admin-only dir, fail closed; machine-wide install with admin ACLs; verify `current_exe` signer/hash before `runas`, refuse user-writable paths. Upgrade/vendor loader to avoid load-before-verify. (M–L, medium risk)
- **P2 — Whole app elevates behind a user-readable API token.** Elevated instance stores API token under `%APPDATA%\Todnet\api-token` (`server.rs:2525-2536`); any same-user process can read port/token and call settings/connect/quit/`open-url` (accepts any http(s) URL and calls `ShellExecuteW("open",...)`, `server.rs:1419-1457`; whether a newly started browser inherits admin is browser-dependent/uncertain). **Fix:** unprivileged UI/API + small privileged helper with constrained authenticated IPC; no elevated API secret in user-readable storage; restrict open-url. (M–L)
- **P2 — Local proxies unauthenticated.** SOCKS5 no-auth / HTTP no-auth on 127.0.0.1:1080/8080 (`engine.rs:2538, 2559`; `socks5.rs:199-214`); Windows loopback isn't per-user isolated → any local process/user can spend quota and egress via the user's IP (private targets refused, so no LAN pivot). Per-install proxy credentials or WFP owner/session rule; document compatibility risk. (M, medium)
- **P2 — Default-on file logs persist ~16 MiB with destination authorities and `exe=` names** (`settings.rs:90-91`; `engine.rs:228, 348, 399, 415`; `socks5.rs:169`; `httpproxy.rs:293, 350`). Default off or flow IDs only. (S)
- **Hardening:** DPAPI is CurrentUser — same-user malware can call `CryptUnprotectData`; plaintext buffers not zeroized. (S)
- **Verified solid:** control API token constant-time + Host/Origin + `no-store`, token not web-served, no `innerHTML`, strict CSP (inline styles only); rustls webpki ALPN h2 `no_proxy` timeouts; DPAPI CurrentUser + atomic replace; proxy pass redacted; sysproxy snapshot-before-write + startup recovery; kill switch suppresses competing routes/keeps TUN dropping, `direct_fallback` forced off; stale IPv6 rules cleared at startup.

### Android

- **P0 — Token served on unauthenticated `GET /` [verified].** `serve_static` checks only `Host`, injects token (`server.rs:2259-2291`); comment at 2264-2269 assumes loopback is a trusted-code boundary — false across apps on Android (and port scans are trivial). Attack: GET `/` with `Host: 127.0.0.1:<port>`, extract meta token, read `/api/state`, rewrite settings (e.g. bypass `"com"`, disable kill switch), logout, open URLs. **Fix:** require header/nonce for HTML (load with header or inject via `evaluateJavascript`), never serve token to arbitrary loopback clients. (S, high)
- **P1 — Plaintext FxA tokens + default Auto Backup.** `secrets.rs:103-112`; manifest lacks `allowBackup`/`dataExtractionRules`/`fullBackupContent` (confirmed absent from 1.3.10 AXML) → `files/todnet/{secrets,accounts.json,api-token,app.log}` backup-eligible. **Fix:** `allowBackup="false"` + rules, then Keystore AES-GCM. (S/M, high on device compromise)
- **P1 — Unauthenticated fixed-port SOCKS5/HTTP proxies** (`engine.rs:1308-1313`; `socks5.rs:23-24, 199-213`; `httpproxy.rs:37-38`; defaults 1080/8080). Any local app can tunnel through the VPN. Skip listeners in Android TUN mode (or ephemeral port + random per-session credentials). (S)
- **P2 — WebView gating host-only; JS bridge attached to every origin.** `addJavascriptInterface` unconditional (`MainActivity.java:100`); `shouldOverrideUrlLoading` accepts any `127.0.0.1`/`localhost` URL regardless of port/scheme and forwards everything else (including subframes, `file:`, `data:`, `intent:`) to `ACTION_VIEW` with the raw URL (`121-133`); no `onPageStarted` origin check. Latent risk: future XSS/navigation primitive inherits bridge (`ensureVpnPermission`, etc.). **Fix:** compare full `scheme://host:port`, http(s) only, don't launch `ACTION_VIEW` for subframes, inject bridge only for the local origin. (S)
- **P2 — Stale Activity ref / `nativeStop` race** (see §2/§6); `exported` Activity with standard launch mode. (M)
- **P2 minor hardening:** no `FLAG_SECURE`/`filterTouchesWhenObscured` (recents/screenshot expose email/captcha; overlay tapping on 8–11); signing password fallback in argv (`build-apk.ps1:227-228`); no pinning/attestation/updater; `panic="abort"`; `app.log` records destination authorities at WARN and is backup-eligible. (S–M)
- **Verified solid:** rustls webpki + SNI; `/api/connect` only accepts edge host matching cached server list before bearer use (`server.rs:1337-1348`); 122-bit UUID token, constant-time compare, Host+Origin on `/api/*`, Host on static; token 0600 in app-private dir and never logged; WebView only JS+DOM storage enabled, no file/universal access, no WebChromeClient, debugging only if debuggable; CSP strict; no `innerHTML`; `debuggable="false"`, minSdk 26/targetSdk 35, cleartext loopback-only, VpnService `exported="false"` + `BIND_VPN_SERVICE`, immutable PendingIntents, no deeplinks; `::/0` sinkholed; DNS only in-process DoH relay; proxies refuse private destinations; tokens kept out of `accounts.json`, no token/email/password in log calls (grepped).

---

## 6. Platform shell, lifecycle, battery

### Windows

- **P0 — Quit races teardown against `process::exit`.** `request_quit` spawns disconnect and returns; `ControlFlow::Exit` then tao calls `process::exit(0)` after the callback (`win32.rs:68-96, 925-944`; tao `windows/event_loop.rs:221-227, 271-275`). TUN route removal/proxy restore usually lose; port/token stale. **Fix:** `QuitReady` event from cleanup task; never set Exit on quit request. (M, medium)
- **P1 — Shutdown/logoff skips all cleanup:** `WM_ENDSESSION` → immediate exit in tao; no `WM_QUERYENDSESSION` hook; system proxy may stay pointing to dead `127.0.0.1:8080` until next launch (`win32.rs:919-1005`; `sysproxy.rs:165-197`; recovery only at next app launch `main.rs:100-108`). Add message hook restoring proxy + best-effort routes before returning. (M)
- **P1 — Installer autostart checkbox undone on first launch [verified].** Installer writes Run `"Todnet"` = `"...\Todnet.exe" --minimized` (`Todnet.iss:43-46`); `remove_legacy_autostart` deletes `["Tod", "TodRust", "Todnet"]` at startup (`win32.rs:365`, called `main.rs:112`); re-added only if `launch_at_startup` true (default false). **Fix:** don't delete current `"Todnet"`; reconcile Run data from settings or seed settings from installer; uninstaller deletes unconditionally. (S)
- **P1 — TUN autostart/auto-connect silently downgrades to proxy mode** (see §2); with start-minimized there's no feedback; TUN+kill-switch users get L3 leaks. Elevated scheduled task or fail-visible native notification. (M/L)
- **P1 — Tray/second-instance "show" cannot restore minimized window.** Minimize leaves `VISIBLE` set; `set_visible(true)` no-op; `ShowWindow(SW_SHOW)` doesn't restore; `on_show` calls Win32 from an Axum worker; no foreground fallback (`win32.rs:650, 857-869, 939`; `tray.rs:91-92, 113-121`). Dispatch one Show/Activate event on GUI thread; `IsIconic` → `SW_RESTORE`, else `SW_SHOW`; `AllowSetForegroundWindow`/`FlashWindowEx`. (S)
- **P1 — Elevation handoff timing-based and loses pending connect.** Old process sleeps 2 s then disconnects (up to 8 s); new elevated waits only 8 s, falls back to showing old instance and exits; "Elevate" from TUN prompt relaunches disconnected unless auto-connect (`win32.rs:884-903, 52-60, 127-161`; `app.js:514-520, 425-439`). Explicit named-event/pipe handshake; carry "connect as TUN after elevation" intent; suppress fallback while `--wait-instance`. (M)
- **P2 — Tray misrepresents Connecting and hides failures:** label stays "Connect" while Connecting; click errors "already connecting" logged only; no Cancel; notices tooltip-only 6 s (invisible in Win11 overflow); close-to-tray unexplained (`tray.rs:26-31, 93-107, 126-167`; `win32.rs:932-938, 983-987`). Label `Connecting…` → Cancel via `engine.cancel()`; balloon/toast; state/location tooltip. (S/M)
- **P2 — 150 ms event-loop polling persists while hidden/minimized** (6.7 wakeups/s); UI polling relies on `document.hidden` in hidden WebView2 (unverified) (`win32.rs:919-924`; `app.js:1944, 1113-1118`). Bridge menu/tray/notice to tao user events, `ControlFlow::Wait`; pause UI intervals on native hide. (S/M)
- **P2 — Installer/uninstall not lifecycle-aware:** no `AppMutex`/graceful `/api/quit`; install/uninstall while connected can force-terminate or leave old process stranding proxy; `%APPDATA%\Todnet` never removed; app-created Run value survives uninstall (`Todnet.iss:36-46, 76-77`). AppMutex/custom uninstall hook calling `/api/quit` + wait, `CloseApplications=yes`, unconditional Run cleanup, offer data/token removal. (M)
- **P2 — Early startup failures silent; CLI/headless gaps:** only `run_window` errors reach `message_box`; `Store::new`/`serve` failures exit 1 silently; port-file write failures ignored; no `--version`/`--help`; `--headless` bypasses single-instance mutex; Ctrl-C comment unreliable for windowsgui (`main.rs:34-46, 72, 137, 169-181, 252-265`). Top-level error dialog/exit codes; handle port-write; `--version`; mutex + Ctrl handler in headless. (S)
- **P2 — WebView2/profile/borderless gaps:** WebView2 data in Roaming `%APPDATA%`; default context menus/accelerators remain (F5/Ctrl+R reload mid-session, zoom/print); `Local\` mutex allows cross-session instances sharing profile/TUN adapter name; window geometry not persisted; installer only blocks on missing WebView2 with plain URL (`win32.rs:133, 729-789, 804-807`; wry `lib.rs:1768-1769`). LocalAppData cache, disable accelerators/context menus, persist/validate rect, cross-session guard, detector download option. (S/M)
- **Verified solid:** startup order; WebView2 pre-check with message box; loopback token/Host/Origin; second-instance focus with `no_proxy` + `/api/state` check; sysproxy snapshot atomic + restore; DPI v2, rounded corners, GUI-thread drag/resize with ack + quit watchdog, hidden-until-paint, release-only DevTools; Wintun absolute-path load; route generation guards; installer version/signing/checksum/VERSIONINFO.

### Android

- **P0 — Revoked/dead TUN invisible; lifecycle decisions from ≤8 s stale flag** (see §2 for both).
- **P1 — `nativeStop` races quick reopen.** `onDestroy` spawns `new Thread(nativeStop)`; reopen before it runs: `nativeStart` sees `PORT` still set returns old port, then `nativeStop` resets/aborts server/runtime → error page/stuck UI; finish during initial startup also orphaning runtime (`MainActivity.java:440`; `lib.rs:142-144, 271-292`). Serialize start/stop with mutex + generation; don't stop from `onDestroy`. (S–M)
- **P1 — Stale/dangling Activity JNI ref** (`lib.rs:142-144, 156-163`; `server.rs:1479-1487, 1527-1534`); triggered by locale/font-scale recreation (`configChanges` lacks them, `build-apk.ps1:137`) or swipe-and-reopen; `open-url` backs Create account/Forgot password. Use Application context + `NEW_TASK`; replaceable Activity ref; drop `Once`. (S)
- **P1 — `startService` from `nativeStart` callback can throw `IllegalStateException` if app backgrounded** (open app → Home before `nativeStart` returns) (`MainActivity.java:148-161`). try/catch + resumed/lifecycle check or dedupe start. (S)
- **P1 — FGS notification driven by Activity poller, not service; poller never pauses.** Posts/cancels notification ID 1 (same as FGS); swipe away while connected → poller exits; if engine later errors, service stays foreground with permanent "Todnet connected" notification; poller every 5 s backgrounded; rebuild replaces country with "Protected" and won't repost since `lastText` unchanged (`MainActivity.java:272-378`; `TodnetVpnService.java:30, 135`). Move loop into service; single notification owner; cancel on disconnect; pause UI `onStop`. (M)
- **P1 — Auto-connect on launch runs before consent and fails misleadingly:** `maybe_auto_connect` in `nativeStart`; service only started if `prepare()==null`; `acquire_tun_file` polls 6 s then "service is not ready" (`lib.rs:234-235`; `server.rs:2472-2503`; `MainActivity.java:159-161`; `tun/android.rs:63-84`); failed `establish()` retried up to 24 times with generic error. Gate on consent; distinguish hook-not-ready vs establish-failed; fail fast. (S)
- **P1 — Always-on/lockdown + `START_NOT_STICKY` unhandled** (see §2). (L)
- **P1 — Native lib not guaranteed 16 KB-page aligned; NDK chosen by "newest" lexicographic** (`build-apk.ps1:66-76, 91, 218, 237`); no `max-page-size=16384`; NDK r26/r27 builds fail to load on 16 KB Android 15 devices. Force linker flag/NDK r28+, verify `llvm-readelf` + `zipalign -c -P 16`. (S) — **P0 per architecture review measurement (`p_align=0x1000` in shipped 1.3.10 APK).**
- **P2 — `startForeground` failures swallowed** (`TodnetVpnService.java:71-84, 131-135`): tunnel up with no FGS, system may kill it. Log and tear down/return error. (S)
- **P2 — Backup exposes tokens** (see §5). (S)
- **P2 — Consent/config recreation loses pending connect:** result returns to fresh instance with `pendingConnectAfterPerm=false` or page not loaded (`MainActivity.java:246-267`; `app.js:394-401`). Persist pending intent / re-issue connect after load. (S)
- **P2 — `setMetered(false)` + no underlying-network tracking** (see §3/§2). (S–M)
- **P2 — No `onRenderProcessGone`:** renderer crash leaves dead WebView/blank UI with polling gone (`MainActivity.java:102-134`). Recreate/finish. (S)
- **P2 — Android 15 edge-to-edge light theme (needs device check):** `setStatusBarColor` no-op for targetSdk 35; decor padding shows dark `Theme.Material` window background under dark icons (`MainActivity.java:210-216`). Set decor background per theme. (S)
- **P2 — No Android CI** — see §8 (CI exists at parent, but has no Android job). (S)
- **P2 — JNI exceptions never cleared** (`jni 0.21` leaves pending) (`lib.rs:51-59, 68-72`; `server.rs:1518-1534`); call `exception_clear()` on failure and log. (S)
- **Verified solid:** VpnService plumbing (`BIND_VPN_SERVICE`, `specialUse` + property, FGS permissions, 3-arg `startForeground` API 34+); `startService` avoids 5 s ANR path; cleartext loopback; release keystore mandatory, no debug fallback; debuggable false; WebView debugging debug-only; TUN poll(`-1`) + self-pipe + joined reader; fd ownership; own app excluded; back handling (OnBackInvokedCallback + onBackPressed; modal → history → `moveTaskToBack` keeps tunnel alive); prepare deny notifies JS + toast; double-connect guard; insets/IME listener including `ime()` on 30+.

## 7. UI / UX / accessibility / i18n

### Windows (and shared SPA)

- **P0 — "Protected" shown while exit verification is pending or failed [verified].** Tone/title derive from `connected` alone (`app.js:949-969`); `verifying` changes only hint, `exitError` only the exit pill (`972-977`). Engine publishes `Connected` with `verifying=verify_exit` then resolves async (`engine.rs:1438-1458, 1588-1632`). **Fix:** busy "Connected — verifying exit…"; treat `exitError` as warning/degraded; announce via `liveRegion`. (S)
- **P0 — Kill-switch block has no Disconnect escape in error/disconnected state [verified].** Banner says "Reconnect or disconnect to clear it" (`i18n.js:152`; `app.js:1692-1694`), but in `error` the only CTA is Retry → `doConnect` (`app.js:1008-1012`); engine keeps `blocked` on error (`engine.rs:899-909, 1788-1818, 1831-1835`); only explicit `disconnect()` clears it (`2240-2242`); tray shows Disconnect only when Connected (`tray.rs:26-31, 99-107`). Users are trapped with blocked traffic until tray Quit. **Fix:** secondary Disconnect CTA/banner action whenever `st.blocked`. (S)
- **P1 — Close-to-tray vanishes with hover-only, English-only feedback.** `#tbClose` hides window; notice once per profile (`localStorage`); tray notice overwrites tooltip 6 s (invisible without hover); tray labels/tooltip hardcoded English; tray Connect during Connecting appears dead (`app.js:1864-1874`; `win32.rs:654`; `tray.rs:24-32, 56, 99-107, 137-166`). (M)
- **P1 — Focus outline removed; no forced-colors support.** `.input:focus{outline:none}` overrides `:focus-visible` (`app.css:743` vs `233-236`), leaving a 1 px border; no `forced-colors`/`prefers-contrast`; active tab/selected row/switches/status dots color-only. Remove `outline:none`, add outline+offset; forced-colors borders/system colors, disable backdrop/canvas there. (S/M)
- **P1 — Contrast likely below WCAG AA (unmeasured).** White on `#ea580c` ≈3.5:1 dark, `#d9480f` ≈4.3:1 light, worse on hover `#f97316`; small `--text-3` over glass blur over bright flag plausibly ~2.5–3.5:1 (`app.css:17-20, 64-65, 521-522, 667-668, 1025-1041`). Darker accent or dark text; raise glass opacity; verify with a tool. (S)
- **P1 — Busy states/races misreport reality.** `doConnect` no pending UI (CTA enabled until 1 s poll, extra clicks dropped); `doDisconnect` no in-flight guard; cancelling a connect relabels "Disconnecting…"; `selectLocation` during connect only saves settings, in-flight keeps old location (`app.js:411-490, 992-1013`). Immediate pending/disabled, "Cancelling…" label, guard location changes. (M)
- **P1 — Locale switch destroys drafts; Ctrl+F hijacks typing.** Rebuild-all-views discards unsaved bypass/DoH/ports/process-search input, log state, focus, scroll; Ctrl/⌘+F intercepted even in inputs and navigates to Locations; view switches drop focus to body (`app.js:258-270, 1762-1773, 1926-1930`). Preserve drafts/patch strings; ignore Ctrl+F in editable fields; focus view heading. (M)
- **P2 — Accessibility semantics incomplete:** tabs lack `aria-current`/tab semantics; login inputs placeholder-only; custom `div role=dialog` focus trap imperfect; errors not live/alert (toast auto-dismiss). (M)
- **P2 — Raw English errors and unhandled diagnostics copies:** toasts show raw `err.message`; unknown errors collapse to generic; `await endpoints.diagnostics()` inside `copyText` uncaught (`app.js:434-436, 817, 1078, 1430, 1596, 1603`; `i18n.js:438-445`). Localized mapping + catch + toast. (S)
- **P2 — i18n/RTL polish:** hardcoded `AUTO`, `ms`, HTTP/2/3, Latin-only bytes/durations; RTL reorders window controls (`app.js:1017-1019, 1103`; `i18n.js:400-417`). (S/M)
- **P2 — Performance/jank risk (unmeasured):** 30 fps per-dot canvas under multiple 20–24 px `backdrop-filter` panels; details `<dl>` rebuilt every second; logs re-render 1000 rows per keystroke. Cache flag bitmap, pause unfocused, skip unchanged updates, virtualize logs. (M/L)
- **P2 — UI tests never execute the SPA:** regex/source checks only; no DOM, focus, keyboard, state/race, or tray coverage. Add jsdom/Playwright smoke tests. (M)
- **P2 — No Windows 11 Snap Layouts:** borderless JS drag/maximize with no `WM_NCHITTEST`/`HTMAXBUTTON` (`win32.rs:748`; `app.js:1842-1858, 1876-1892`). Add hit-test handling or document the limitation. (M)
- **Verified solid:** all DOM via `el()`/`textContent`/`setAttribute`, no `innerHTML`; strict CSP header; token injected at serve time, `no-store`, Host-checked, header-required API; hidden-until-ready window with theme-matched backdrop; reduced-motion honored; flag pauses hidden, DPR/fps capped; en/fa parity tests, bundled font; native drag/resize; tray icon reflects connected state.

### Android (and shared SPA)

- **P1 — Kill switch silently lifted on swipe from Recents while blocked** (same root cause as §2/§6: `isFinishing() && !isConnected` at `MainActivity.java:438-441`; `nativeStop` → `disconnect` → `release_kill_switch`, `lib.rs:283-285`; `engine.rs:2239-2242`). Decide teardown from tunnel ownership (connected **or** blocked), not the poller flag. (S/M)
- **P1 — "Connect on launch" bypasses VPN consent and dead-ends generically.** `maybe_auto_connect` runs before WebView/consent; `tun_mode` defaults true on Android (`settings.rs:75`); no service start if `prepare()!=null`; 6 s wait then `"Android VPN service is not ready yet"`; `connect_error_response` only maps `"administrator"`; `describeError` generic; `mode.vpnPerm` notice only for `code==='tun'` (`lib.rs:235`; `server.rs:2472-2503, 1193-1200`; `tun/android.rs:63-84`; `app.js:1080`). Defer auto-connect through the permission gate; map "service not ready" to `mode.vpnPerm` + retry. (M)
- **P1 — Android 15 light theme: dark icons on dark window background (needs device check).** `setDecorFitsSystemWindows(false)` + decor padding, but `applySystemBarAppearance` only sets deprecated color setters + light-icon flags (`MainActivity.java:182-223`); API 35 color setters are no-ops, so padded strips show dark `Theme.Material` background under dark icons. Set the window background drawable per theme or handle edge-to-edge per API 35. (S; runtime unverified)
- **P2 — Permission flow has no in-UI pending/denied state; lost on process death.** `pendingConnectAfterPerm` set with no busy UI; denial is a hardcoded English Toast; process death/recreation during consent loses the JS flag so a grant does nothing; double tap can call `startActivityForResult` twice (`app.js:418-423`; `MainActivity.java:256-265`). Keep pending intent in Java, localized waiting/denied state, disable CTA. (S/M)
- **P2 — Sub-44 px touch targets and a11y semantics.** `.pw-toggle` ~22 px, `.link-btn` zero padding, `.acct-pill`/`.exit-pill`/logs segments 36 px, chips 28 px, settings segments 40 px (`app.css:963-974, 994, 1106, 1164, 1170-1179`); tabs only `.is-active`, no `aria-current` (`app.js:1722-1727`); location select and favorite share the same `aria-label` (`app.js:1193, 1206`); location modal autofocuses search, popping the IME every open (`app.js:800`). 44 px minimum on phone, `aria-current`, distinct favorite labels, skip autofocus on touch/Android. (S)
- **P2 — Untranslated/misleading strings.** Native channel/title/text ("VPN status", "Todnet connected", "Protected"), native toasts/offline page (`MainActivity.java:275-276, 337-350`; `TodnetVpnService.java:44, 62-63`); `AUTO`, `ms`, Latin `s/m/h` durations; raw English Rust errors toasted; Cancel reads "Disconnecting…" while cancelling a connect (`app.js:994, 1017, 1019`; `i18n.js:410-417`). Move native strings to locale-aware resources, localize units, add `cta.cancelling`. (M)
- **P2 — Unnecessary 1 Hz work and stale resume.** Every poll calls `applyTheme` → bridge → `runOnUiThread` window/WebView calls (`app.js:255, 332`; `MainActivity.java:63-65, 210-216`); connected details rebuilds all `<dt>/<dd>` every second (`app.js:1102-1109`); no `visibilitychange`/resume refresh, so resume can show stale state; Java never calls `webView.onPause()/onResume()`. Theme call only on change, key the details list, refresh on resume, pause WebView/timers when hidden. (S/M)
- **P2 — UI tests are static/DOM-free** (see §8); no tests for `describeError` mapping, permission/back flow, or Java/Rust bridge logic. (S)
- **Verified solid:** same security shell as Windows (CSP, no markup sinks, loopback cleartext, non-localhost → `ACTION_VIEW`, debug-only WebView debugging, captcha `data:image/`); safe areas/IME; back handling; `blocked` overrides badge/title/tone/banner/tab dot/live region; single-flight polling; failed saves re-render from server; generation-guarded cancels; flag pauses hidden with reduced-motion/DPR caps.

---

## 8. Architecture, testing, CI, observability, docs

### Windows / shared

- **P1 — Generation race can let a stale rebuild/disconnect corrupt the live session [verified].** Rebuild publishes a replacement under the generation lock, releases it, then writes `last_pass`/`anchor_quota`; `dial_edge` writes `last_pass` without a generation check (`engine.rs:1910-1940, 2035`). `disconnect` bumps the generation first, then unconditionally tears down session/TUN/listeners, restores the system proxy, and clears `last_config`/`last_pass`/stats even if a newer connect already published (`engine.rs:2243-2271`; only the final status write is guarded). **Fix:** commit pass/quota/status/session under one lock or re-check the generation before each mutation; make `disconnect` abort once the generation changed, or serialize connect/disconnect with a lifecycle `tokio::sync::Mutex`. (M, medium)
- **P1 — Blocking Windows/file I/O under locks on Tokio workers.** `connect_inner` holds the generation lock and sysproxy mutex across registry/WinINet/snapshot I/O (`engine.rs:1542-1575`; `sysproxy.rs:90-159, 461+`); `handle_state` calls `is_elevated()` every 1 Hz poll (`server.rs:548`); `note_live_quota` persists accounts while holding the `parking_lot` inner lock (`server.rs:592-600`); settings/autostart registry hooks run synchronously on async workers (`server.rs:1587-1630`). Move platform/file work to `spawn_blocking`/dedicated thread, drop locks before I/O, cache elevation. (M)
- **P1 — API error contract is English-substring matching and lossy.** `tun-needs-admin` derives solely from `msg.contains("administrator")` (`server.rs:1193-1201`; UI `app.js:432`); most errors have no machine code; every engine connect failure becomes 409; `apply_patch` silently drops invalid `u16`/unknown enums and still returns 200 (`server.rs:1650-1736`). Typed `EngineError`/API enum with stable codes, validate settings (400), explicit status mapping. (M)
- **P1 — Release pipeline hygiene.** Signing password passed on `signtool.exe` argv (`build-release.ps1:66`); missing Inno Setup only warns and skips the installer while the zip still ships (`:112`); Actions pinned by tags not SHAs (`.github/workflows/ci.yml:15-19`); no provenance/attestation or tag-vs-`Cargo.toml` gate; installer defaults to `1.0.0` (`Todnet.iss:6`). Temp PFX/store path instead of argv, mandatory installer for tags, SHA-pinned Actions, attestations, version/tag equality. (S–M)
- **P2 — `/api/state` uncached 1 Hz full snapshot** (see §3); `ROADMAP.md:128` lists ETag as unchecked while `DESIGN.md:1450` says done. (M)
- **P2 — Docs/version references materially stale:** `DESIGN.md:8,12` says 1.0.0/removed UI; `DESIGN.md:1287` claims Android has no VpnService/WebView; `README.md:25, 146, 161, 175-176` outdated; `tun/mod.rs:17-18` still says Android is proxy-only; no `CHANGELOG.md`/`rust-toolchain.toml`, broad semver, no workspace lints/MSRV. Reconcile docs, single version source, toolchain/lints, changelog. (S)
- **Verified solid:** DPAPI tokens separated from accounts; token constant-time/Host/Origin, injected only after Host check; atomic temp→`sync_all`→swap→recover persistence; startup recovery of sysproxy/TUN; kill-switch/direct-fallback exclusivity; DNS-leak refusal in TUN; Wintun absolute path; edge host pinned to authoritative snapshot; generation guards on most paths; bounded probes/rebuild; release version read from workspace and checked; `Cargo.lock` tracked; keystores/artifacts ignored.

### Android

- **P0 — Android is entirely outside CI.** `ci.yml` has no Android job; `todnet-android` is excluded from default-members and its Rust is all `cfg(target_os="android")`, so Windows clippy/test compile an empty stub; JNI signature drift, target-only type errors, link failures and APK regressions ship unseen. **Fix (per-PR):** pinned SDK/NDK job: `cargo clippy/build -p todnet-android --lib --target aarch64-linux-android`; `javac -Werror -Xlint:all --release 11`; `d8 --min-api 26`; `aapt2` compile/link; test-sign; `zipalign -c -P 16`; `llvm-readelf` assert `p_align ≥ 0x4000`; diff `llvm-nm -D` `Java_*` symbols against Java `native` declarations. Nightly emulator (`reactivecircus/android-emulator-runner`, API 34 x86_64, `appops set … ACTIVATE_VPN allow`, `run-as` token/port) needs an x86_64 build and a written port file/logcat — neither exists today. Also extract pure TUN logic for host tests; publish a manual QA checklist. (S)
- **P0 — Shipped APK not 16 KB-page compatible** (measured `p_align=0x1000`; `zipalign -f 4`; targetSdk 35). See §1/§6. (S)
- **P1 — JNI Activity global-ref use-after-free** (see §2/§5). (S/M)
- **P1 — Runtime owned by Activity, not VpnService** (see §2/§6). (L)
- **P1 — Error/exception path hides the real failure.** `establish()` unguarded; `jni` returns `JavaException` without clearing; `.ok()` swallows; user sees "VPN service is not ready"; substring-based mapping; `nativeStart` returns only `-1` (`TodnetVpnService.java:131`; `lib.rs:51-58, 68-71`; `tun/android.rs:220`; `server.rs:1193-1201`; `MainActivity.java:163-173`). Catch/log `SecurityException`/`IllegalStateException`, clear JNI exceptions, typed codes (permission/establish/protect), map in i18n, check permission before waiting. (M)
- **P1 — No field diagnostics: logcat empty, crashes silent.** Every log line is `eprintln!` (`log.rs:297`); stderr isn't logcat; `panic=abort` hook writes only `app.log` (`lib.rs:168`), `strip=true`; Java swallows exceptions; no `ApplicationExitInfo`, crash reporter, or ANR watchdog. `android_logger` + `Log.w/e` in Java; crash marker + next-start exit-reason surfacing in UI; keep unstripped symbols; add Android info to `/api/diagnostics`. (S/M)
- **P1 — Build is JDK/toolchain-sensitive; signing hygiene weak.** `javac` lacks `--release` (JDK 21+ class files d8 may reject); `d8` lacks `--min-api 26`; "newest" NDK/build-tools selection is lexicographic (picks the highest API wrapper for minSdk 26); manifest is an inline here-string; zip entries use current timestamps; `pass:$StorePass` argv fallback; no signer-fingerprint check; no debug variant; keystore + plaintext `release-password.txt` sit in `dist/` beside artifacts; APK absent from the release job/`SHA256SUMS.txt` (`build-apk.ps1:66-76, 117-155, 175, 182, 196-213, 228`; `ci.yml:76-107`). Manifest file; `javac --release 11`; `d8 --min-api 26`; pin NDK 28.x/build-tools/JDK; enforce certificate SHA-256; move keys out of `dist/`; APK checksum; explicit `-Debug` variant. Keep no-Gradle for now; adopt Gradle only for instrumented tests/AAB/R8. (M)
- **P2 — Duplicated constants and dead Android bypass.** TUN addresses/MTU, ports, timeouts copied across `TodnetVpnService.java:119-124`, `settings.rs:71-72`, `app.js:1343-1344`, `MainActivity.java:289-292, 373`, `tun/android.rs:64, 507-516`; `addDisallowedApplication("org.todnet.rust")` is load-bearing (control plane/DoH/edge outside TUN, makes `protect()` redundant) but undocumented; Android per-app bypass unreachable (`process_bypass.rs:317-320`; `engine.rs:206-211`). Shared `AndroidConfig`; document the disallowed-app tradeoff (WebView traffic outside VPN); delete the Android direct-bypass branch. (S/M)
- **P2 — TUN pump/JNI overhead:** blocking 5 ms `poll_write` (see §3); `with_service_env` attaches/detaches a JVM thread per protect/establish and holds `SERVICE` across JNI into `synchronized establishTunnel`, stalling parallel protects (`lib.rs:36-44, 94`). `AsyncFd`/writer task; cached daemon attach per thread; clone `GlobalRef` before calls. (M)
- **P2 — Dependencies/toolchain:** unused `android-activity`/`log` pull `ndk` crates and a second `jni 0.22`; reqwest's `rustls` feature enables `aws-lc-sys` alongside `ring`; `tokio` "full"; no `rust-toolchain.toml`/MSRV/lints; `appdir` silently falls back to temp dir on Android (`apps/android/Cargo.toml:24-26`; `Cargo.toml:27, 36-37`; `tls.rs:20-22`; `appdir.rs:29-37`). Drop unused deps, `rustls-no-provider` + `default-features=false`, trim tokio, pin toolchain/MSRV, fail loudly without `set_dir`. (S)
- **P2 — Docs contradict the code** (`README.md:25, 161, 175-176`; `DESIGN.md:76, 1276-1287, 1355, 1436, 1459`; `tun/mod.rs:17-18`); `PERF.md` desktop-only; no Android QA/release doc. Rewrite Android sections; add `docs/design/ANDROID.md` (architecture, permissions, toolchain pins, release steps, QA checklist). (S)
- **Verified solid:** no `static mut` (Mutex/AtomicPtr), `GlobalRef`s, five JNI exports match Java names/descriptors; `--locked`, monotonic versionCode (1.3.10→10310), mandatory release keystore, `apksigner verify`/`zipalign -c`, keystore untracked; TLS pins `ring` + bundled roots + preconfigured TLS (avoids platform verifier); TUN `poll(-1)` + self-pipe; atomic settings/secrets; cleartext loopback-only; Android-hidden Windows/per-app rows.

---

## 9. Quick wins vs larger projects

### Quick wins (S, mostly independent)

1. Pin edge IPs/hosts for TUN rebuild (§2).
2. Require token header/nonce for `GET /` (§5).
3. `allowBackup="false"` + backup rules (§5).
4. Don't bind SOCKS/HTTP proxies in Android TUN mode; consider auth on Windows (§5).
5. UI: show verifying/warning instead of green "Protected"; always expose Disconnect when `blocked` (§7).
6. Fix installer autostart deletion (§6).
7. Restore input focus outline + add `forced-colors` rules (§7).
8. 16 KB linker flag + `zipalign -P 16` + `llvm-readelf` check (§6/§8).
9. Cache one rustls `ClientConfig` per ALPN; raise H2 stream window; 64 KiB proxy copies; add `TCP_NODELAY` to bypass sockets (§3).
10. Remove `setMetered(false)`; distinct FGS/status notification IDs; log `startForeground` failures (§3/§6).
11. Typed error codes + settings validation; stop substring matching (§8).
12. Add Android cross-compile + `javac` CI job; add APK checksum; pin Actions by SHA; temp PFX instead of argv (§8).
13. Update stale docs/comments and add `rust-toolchain.toml` (§8).
14. Clear JNI exceptions; fix `nativeStop`/start serialization (§2/§6).

### Larger projects (M/L)

1. Android: service-owned runtime/engine/server + always-on/lockdown + one notification owner; delete the Java poller (§2/§6).
2. Windows: engine lifecycle state machine — single generation commit, serialized connect/disconnect, quit-ready teardown, persisted kill-switch routes, `WM_QUERYENDSESSION` (§2/§6/§8).
3. Both: power/network event hooks + retry supervisor + immediate probe/rebuild (§2).
4. Windows: verify-before-load Wintun loader + machine-wide admin install + privilege split (unprivileged UI/API, small TUN/sysproxy helper) (§5).
5. Android: Keystore-wrapped secrets + backup exclusion (§5).
6. TUN performance: ipstack window scaling or replacement; Android TUN write path off the async loop (§3).
7. UDP/QUIC story: CONNECT-UDP if the edge supports it, else correct ICMP quotes and an honest TCP+DNS contract; AAAA NODATA while IPv4-only (§4).
8. Testing: engine lifecycle harness with fake dialer/sysproxy/TUN; emulator smoke; jsdom/Playwright UI tests; Android QA checklist (§8).
9. UI: modal/tab semantics, focus management, contrast tokens, log virtualization, tray localization/state machine (§7).
10. Local proxy authentication/owner restriction on both platforms (§5).

---

## 10. Verified solid (high-confidence summary)

- **Shared transport/auth:** rustls + webpki roots, ALPN h2, `no_proxy`, timeouts; h2 CONNECT semantics and 401/407 handling; DNS relay design (coalescing, TTL cache, singleflight, TC/DoT fallback, question validation); private-destination refusal; strict HTTP/SOCKS framing; credentials separated from accounts and redacted in logs.
- **Windows:** local API token/Host/Origin/no-store, strict CSP, no `innerHTML`; atomic settings/accounts; sysproxy snapshot + startup recovery; kill-switch route suppression/drain mechanics; generation guards on most paths; single-instance focus; DPI/window craftsmanship; release signing/checksums/VERSIONINFO.
- **Android:** fd ownership/protect fail-closed/re-protect; reader poll + self-pipe; VpnService/FGS manifest plumbing; back handling and insets/IME; loopback-only cleartext, non-debuggable release, WebView hardening; `::/0` sinkhole (no v6 leak); atomic settings/secrets; release keystore/versionCode hygiene; i18n parity tests and no markup sinks.

---

## 11. Uncertainties / not runtime-verified

- H2 throughput numbers are arithmetic from 1 MB/RTT; edge SETTINGS (upload window, frame size) and real RTT are unknown.
- Android 15 edge-to-edge/light-theme rendering and whether the kernel accepts the malformed ICMP quotes need a device; OEM behaviour may differ.
- Whether a browser launched by the elevated Windows instance inherits admin integrity is browser-dependent.
- Android Auto Backup transport depends on Android version/OEM; backup eligibility itself is confirmed from the manifest.
- WebView `document.hidden`/timer behaviour when backgrounded or when a WebView2 window is hidden to tray was not measured.
- Connect-time savings (0.3–1.5 s), contrast ratios, battery/jank, `/api/state` payload size, and APK measurement differences (≈4.5 vs 4.75 MB) are estimates or single measurements.
- Wintun DllMain-before-verify is confirmed from `wintun-bindings` source and Win32 `LoadLibraryW` semantics; no exploit was executed.
- The Windows "no CI" and Android "no CI" subagent claims are incorrect — CI exists at the parent root; the real gap is no Android job.

**Bottom line:** the transport and DNS relay are thoughtfully engineered, but the system's weakest points are **ownership and truth**: who owns the tunnel (Activity vs service, cleanup vs process exit), whether "Protected" reflects reality, and whether the control plane can survive the tunnel it manages. Fixing the P0/P1 reliability, lifecycle, and security items above — before adding features — removes the largest classes of silent failure, traffic leaks, and support burden.


