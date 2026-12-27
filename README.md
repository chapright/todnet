# Todnet

A Windows and Android VPN client built in Rust, with both shells sharing one
core.

Unofficial client for the free 50 GB/month VPN allowance included with a
Firefox account. Not affiliated with, endorsed by, or supported by Mozilla.

The source tree (`crates/`, `apps/`, `ui/`) is the authoritative description of
the current architecture. See [CHANGELOG.md](CHANGELOG.md) for release history
and [VERSIONING.md](VERSIONING.md) for versioning rules.

## Layout

```
. (repository root)
├── crates/
│   ├── tod-core/   settings, accounts, appdir, logs, status types
│   ├── tod-auth/   FxA auth (PBKDF2/HKDF/Hawk), Guardian, server list
│   ├── tod-net/    MASQUE CONNECT/h2, SOCKS5, HTTP proxy, engine, TUN,
│   │                WinINET system proxy
│   └── tod-api/    local control plane (flat `/api/*` routes)
├── apps/
│   ├── windows/     tao + wry (WebView2) + tray + Win32 shell
│   └── android/     android-activity NativeActivity, JNI, proxy mode
├── ui/              shipped UI, embedded (EN/FA, RTL)
├── installer/       Inno Setup script
├── tools/           build-release.ps1 / build-apk.ps1
└── dist/            exported artifacts
```

The UI talks to the local JSON API (`/api/state`, `/api/connect`, …). Every
`/api/*` call requires a per-process token injected into the served page, and
requests with a foreign `Origin`/`Host` are refused. Settings live in
`%APPDATA%/Todnet/settings.json` and accounts in `accounts.json`, with stable
field names so saved profiles are read as-is. Firefox access/refresh tokens
are **not** stored there: they are encrypted with DPAPI under `secrets/` on
Windows (app-private files on Android); a legacy plaintext token in
`accounts.json` is migrated once and then erased.

## What works

- Sign-in with a Firefox account (email + password, email-code
  verification, OAuth token, refresh, profile email).
- Guardian proxy passes + entitlement, monthly quota display. While connected,
  `/api/state` reports the pass's live allowance for the active account, so
  the sidebar card and the Home tile always agree; the saved account is
  refreshed at most once a minute, so the figure survives a disconnect.
- 33 countries from Mozilla Remote Settings, latency probing, fastest-edge
  pick.
- MASQUE `CONNECT` over HTTP/2 (TLS + ALPN `h2`, `Proxy-Authorization`
  bearer) to the edge on port 2499.
- Upstream sessions that the edge closes (it drops idle connections after a
  few minutes) are replaced transparently: the SOCKS/HTTP listeners, TUN
  adapter and system proxy stay up, the retry backs off until the edge
  accepts the new TLS connection, and the exit address is verified again.
- The proxy pass is renewed two minutes before it expires and the new bearer
  is adopted by the live session in place, so no reconnect is needed at the
  old expiry.
  If the edge still answers a CONNECT
  with 401/407, the session is replaced with a freshly issued pass instead of
  staying "connected" while nothing passes.
- Local SOCKS5 (`127.0.0.1:1080`) and HTTP (`127.0.0.1:8080`) proxies,
  private-address refusal, bypass domains, direct fallback, live counters.
- Windows TUN mode with Wintun, a userspace TCP/IP stack, and DNS-over-HTTPS
  through the live tunnel (administrator rights required).
- Windows system proxy with crash recovery (`proxy-restore.json`).
- Optional kill switch: if the tunnel fails while a replacement cannot be
  opened, TUN mode keeps the adapter and routes up but stops forwarding, and
  proxy mode leaves the system proxy pointing at the stopped listeners.
  Reconnecting or disconnecting lifts the block. TUN mode carries IPv4 only,
  so IPv6 traffic may bypass the tunnel; bypass domains are pinned by IP when
  the adapter comes up.
- English + Persian, full RTL, custom title bar, tray, autostart.
- Desktop (Windows): `Todnet.exe` (zip + optional Inno Setup installer).
- Android: `Todnet-<ver>-android-arm64-v8a.apk` — a standalone app: a
  small Java host activity embeds the UI in a WebView while the Rust
  library runs the same control server in-process via JNI (see limitations).

## Honest limitations

- **HTTP/3 (QUIC)** is not ported. `transport = "h3"` returns a clear
  error; `"auto"` uses HTTP/2 (what the edges accept for CONNECT today).
- **Fastly anti-bot check**: the solvable tasks (proof-of-work, PAT and
  browser metrics) are solved in process. When the edge asks for an image
  captcha instead, sign-in pauses and the UI shows the image for the user
  to read; the answer is submitted to `/api/login/captcha` and sign-in
  continues from where it stopped. An image captcha cannot be solved
  automatically.
- **Windows TUN** requires administrator rights. The Wintun adapter and
  userspace TCP/IP relay are implemented; proxy mode remains the default for
  non-elevated use.
- **TUN single-flow throughput ceiling**: the bundled userspace TCP/IP stack
  (`ipstack`) advertises a `u16` receive window with no TCP window scaling, so
  a single TUN flow is capped at roughly 64 KiB per RTT (parallel flows each
  get their own window; proxy mode does not have this ceiling).
- **Android TUN** (`VpnService`): system-wide tunnel is wired via `TodnetVpnService` (IPv4 `0.0.0.0/0` + IPv6 sinkhole `::/0` + DoH DNS `198.18.0.2`), with a foreground service notification. Proxy mode (`127.0.0.1:1080` SOCKS5 / `127.0.0.1:8080` HTTP) remains available as an option.
- **Android UI**: `MainActivity` embeds the same `ui/` bundle in an in-app `WebView` and talks to the in-process Rust control server over loopback (no external browser hop).

## Verified

- Windows shell: window + tray start, `/api/*` responds, `/api/quit`
  disconnects and exits, port file cleaned up.
- A saved `%APPDATA%\Todnet\accounts.json` is read as-is (signed in, live
  quota) and `settings.json` keeps the same field names.
- 33 locations fetched live from Mozilla Remote Settings.
- APK assembles, aligns and verifies (`apksigner verify`, `zipalign -c`).
- Live connect in proxy mode, an edge-initiated session close followed by a
  transparent upstream replacement (same local listeners, new verified exit
  address), proxy-pass renewal before expiry, and a fresh sign-in: the edge's
  image captcha is shown in the UI, and login and token exchange succeed
  after it is answered.
- Sidebar allowance and Home allowance tile read the same live figure: with a
  stale saved snapshot on disk, a connected tunnel reported
  `quotaLeft = quotaMax = 53687091200` on both, and `accounts.json` was
  updated only because the number had changed.
- First launch paints in under two seconds on a cold WebView2 profile. The
  window is created hidden and uncovered once the page announces its first
  frame, and startup makes no control-plane request: the first outbound name
  resolution of a fresh process can freeze every thread for seconds on a
  machine with a stalled resolver, which is what used to keep the window
  blank for ~10 s. The last server list is kept in `locations.json` and is
  served by `/api/state`, so location names are on screen before the network
  is touched. `/api/locations` (the Locations view) refetches it when it has
  gone stale, and a connect with an empty cache fetches it too.
- Control-plane and exit-probe TLS verify against the bundled Mozilla roots
  (`webpki-roots`) instead of reqwest's platform verifier. On this machine the
  platform verifier (Windows chain building, including revocation lookup) added
  a fixed ~10 s to every request in a fresh process and stalled unrelated local
  requests while it ran; with in-process roots the first `/api/locations`
  fetch takes 0.3–0.5 s and the control service stays responsive. Certificate
  verification itself is unchanged.
- Outbound dials that resolve names themselves (direct dial, latency probes,
  MASQUE edge connect) try IPv4 addresses before IPv6: a host with a
  blackholed IPv6 route otherwise pays the 21 s TCP timeout before the IPv4
  attempt starts.

## Build (Windows)

```powershell
# 1. Build the app
cargo build --release -p todnet-windows

# 2. Export zip (+ installer when Inno Setup is installed).
#    Supply a code-signing certificate for a real release; without one the
#    script warns and ships unsigned binaries.
powershell -ExecutionPolicy Bypass -File tools/build-release.ps1 -CertificatePath cert.pfx -CertificatePassword $env:TODNET_CERT_PASSWORD
```

Output: `dist/Todnet-<version>-windows-x64.zip` (+ `-setup.exe`) and a
`SHA256SUMS.txt` covering only this release's artifacts (no BOM, so
`sha256sum -c` works).

The version comes from `Cargo.toml`; `-Version` must match it, which keeps the
installer name, VERSIONINFO and `/api/state` in sync.

Headless (server only, for diagnostics):

```powershell
cargo run --release -p todnet-windows -- --headless
```

## Build (Android APK)

Prereqs: JDK 17+, Android SDK (platform 34, build-tools 34) + NDK r26+,
`ANDROID_HOME` set, and the Rust target installed:

```powershell
rustup target add aarch64-linux-android
$env:TODNET_ANDROID_STORE_PASS = '<store password>' # env-only; the script has no password parameter
powershell -ExecutionPolicy Bypass -File tools/build-apk.ps1 -Abi arm64-v8a -Keystore C:\secure\todnet.jks -KeyAlias todnet
```

A release keystore is **required** — the old debug-key fallback was removed so
a debug-signed build cannot be shipped by mistake. Credentials may come from
`TODNET_ANDROID_KEYSTORE` / `TODNET_ANDROID_STORE_PASS` /
`TODNET_ANDROID_KEY_PASS` instead of the command line. The script verifies the
result with `apksigner verify` and `zipalign -c`.

Output: `dist/Todnet-<version>-android-arm64-v8a.apk`. `versionName` and
`versionCode` are derived from the workspace version in `Cargo.toml`, and
`versionCode` must always increase over previously released APKs (see
[VERSIONING.md](VERSIONING.md)).

On the device the app starts the proxies + control server in-process and
loads the UI in its own WebView (`http://127.0.0.1:<port>/?native=1`). The
only Java code is the thin host activity in `apps/android/java/` (WebView,
lifecycle, icon); all networking and UI logic remains Rust/JS.

`tools/build-apk.ps1` installs nothing itself; it expects `ANDROID_HOME`
(SDK + NDK) and a JDK on PATH.

## Data

`%APPDATA%\Todnet\` (`settings.json`, `accounts.json`, `locations.json`,
`secrets\`, `api-token`, `app.log`, `proxy-restore.json`, `webview2\`). Delete
the folder to reset.
Android uses the app-private `files/todnet` directory.

## Development & verification

[CHANGELOG.md](CHANGELOG.md) tracks user-visible releases. The current build
includes a **Windows-verified fail-closed TUN kill switch**:
`tools/verify-killswitch.ps1` checks that the adapter and default route survive
an edge failure and that an HTTP data probe gets no response while blocked.

Run the local checks before a pull request:

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
node --test ui/tests/*.test.mjs
```

CI (`.github/workflows/ci.yml`) runs these on every push, audits dependencies,
smoke-tests the control plane, and produces signed artifacts on `v*` tags.
Releases require the `TODNET_CERT_BASE64` and `TODNET_CERT_PASSWORD` secrets;
local unsigned builds need `-AllowUnsigned` and must not be published.
See `CONTRIBUTING.md` for the workflow and commit conventions.

## License

Todnet is licensed under the [MIT License](LICENSE). Bundled third-party
assets and their notices are listed in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

## Disclaimer

Unofficial client. Use with your own Firefox account under Mozilla's free
50 GB/month allowance. Respect Mozilla's terms of service.
