# Third-party notices

Todnet is licensed under the MIT License (see [LICENSE](LICENSE)). This file
lists the third-party materials bundled with or redistributed by this project.

## Bundled assets

| Material | Location | License / notice |
|---|---|---|
| Flag SVG icons | `ui/flags/*.svg` | MIT, Copyright (c) 2013 Panayiotis Lipiridis — full text in [ui/flags/LICENSE.txt](ui/flags/LICENSE.txt) |
| Vazirmatn variable font | `ui/fonts/Vazirmatn-Variable.woff2` | SIL Open Font License 1.1, Copyright 2015 The Vazirmatn Project Authors — full text in [ui/fonts/OFL.txt](ui/fonts/OFL.txt) (https://github.com/rastikerdar/vazirmatn) |
| Wintun prebuilt signed AMD64 DLL | `crates/tod-net/assets/wintun_amd64.dll` (SHA-256 `E5DA8447DC2C320EDC0FC52FA01885C103DE8C118481F683643CACC3220DAFCE`) | Copyright (c) 2018-2021 WireGuard LLC. Wintun source is GPLv2 (https://git.zx2c4.com/wintun/); prebuilt signed DLLs from https://www.wintun.net/ are distributed under the more permissive `prebuilt-binaries-license.txt` included in the official Wintun release ZIP. Include that upstream license text with any distribution of the DLL. |

## Rust / Java dependencies

All Cargo dependencies are pinned in `Cargo.lock`; their individual licenses
are available via `cargo metadata --format-version 1` or on crates.io. The
project's `Cargo.toml` declares `license = "MIT"` for the workspace packages.

Notable runtime components: `tokio`, `axum`, `reqwest`, `rustls`, `h2`,
`windows`, `ipstack`, `wintun-bindings`, `tao`/`wry`, `rust-embed`,
`windows-crate` dependencies, and the Android SDK / WebView2 runtime provided
by the operating system.

## Mozilla / Firefox branding

Unofficial client. Not affiliated with, endorsed by, or supported by Mozilla.
Uses the public Firefox Accounts and Mozilla VPN server-list endpoints under
Mozilla's terms of service; no Mozilla source code is vendored here.
