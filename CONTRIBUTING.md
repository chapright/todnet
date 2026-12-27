# Contributing to Todnet / Tod

Thanks for helping improve the project. This document describes the local
workflow so changes stay reviewable and the app stays releasable.

## Before you start

- Read `README.md` for the architecture and current layout; see
  `CHANGELOG.md` for release history and `VERSIONING.md` for versioning rules.
- The repo is a Cargo workspace (`tod-core`, `tod-auth`, `tod-net`,
  `tod-api`, two shells). Run all Cargo commands from the repository root.
- The web UI is vanilla JS embedded into the binary with `rust_embed`, so a
  web change requires rebuilding the Rust binary to see it in the app.

## Local checks (run all of them)

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
node --test ui/tests/*.test.mjs
powershell -ExecutionPolicy Bypass -File tools/smoke-test.ps1
```

For a kill-switch or routing change, also run the Windows verification script
from an elevated PowerShell while connected in TUN mode with the kill switch
on, after forcing a proxy-pass failure:

```powershell
.\tools\verify-killswitch.ps1
```

It must report the adapter and default route surviving and an HTTP data probe
getting no response (a bare TCP connect is not sufficient — the userspace TUN
stack completes the handshake locally).

## Commits

- One logical change per commit; the message says what changed and why.
- Prefix with the area or finding ID when applicable, e.g. `fix(tod-net): cap CONNECT streams`.
- Never commit signing certificates, private keys, `target/`, `dist/`, or the
  local `personal/` folder (see `.gitignore`).

## Releases

Tag a commit `v<version>` (matching `Cargo.toml`). CI runs fmt/clippy/tests,
the UI regressions, a dependency audit, the headless smoke test, then builds
and **signs** the Windows artifacts. Release jobs fail without the
`TODNET_CERT_BASE64` and `TODNET_CERT_PASSWORD` secrets — unsigned builds are
for local development only (`tools/build-release.ps1 -AllowUnsigned`).

## Versioning and releases

Follow [VERSIONING.md](VERSIONING.md) on every session:

- `Cargo.toml` `[workspace.package] version` is the **single source of truth**.
  Windows VERSIONINFO, installer, Android `versionName`/`versionCode`,
  `/api/state`, diagnostics and artifact names all derive from it. Never
  hardcode the current version elsewhere.
- **PATCH** for fixes, **MINOR** for features, **MAJOR** for breaking changes.
- **Every user-visible change adds a line under `## Unreleased` in
  [CHANGELOG.md](CHANGELOG.md)** (`Added` / `Changed` / `Fixed` / `Security`),
  in plain user words without exploit details.
- The version changes **only when releasing**. Never reuse, move, or retag a
  published version or tag; Android `versionCode` must always increase over
  any APK already released or installed.
- To release, run `tools/release.ps1 -Version X.Y.Z` on a clean `main` tree.
  It checks formatting, clippy, unit/UI/smoke tests and monotonic
  `versionCode`, updates `Cargo.toml` and the changelog date, commits and tags
  `vX.Y.Z`. It **never pushes** — push the commit and tag only after explicit
  approval. CI has a tag check that fails if the tag does not match
  `Cargo.toml` and the dated changelog section.

## Security issues

Report security problems privately rather than in a public issue. Do not
include real Firefox credentials, access tokens, or full logs containing them.
