# Contributing to Todnet / Foxy

Thanks for helping improve the project. This document describes the local
workflow so changes stay reviewable and the app stays releasable.

## Before you start

- Read `foxy-rust/README.md` for the architecture and `foxy-rust/ROADMAP.md`
  for the current phase and what is deliberately deferred.
- The repo is a Cargo workspace (`foxy-core`, `foxy-auth`, `foxy-net`,
  `foxy-api`, two shells). Run all Cargo commands from `foxy-rust/`.
- The web UI is vanilla JS embedded into the binary with `rust_embed`, so a
  web change requires rebuilding the Rust binary to see it in the app.

## Local checks (run all of them)

```powershell
cd foxy-rust
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
node --test web/tests/*.test.mjs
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
- Prefix with the roadmap item when applicable, e.g. `Phase 5: cap CONNECT streams`.
- Never commit signing certificates, private keys, `target/`, `dist/`, or the
  local `personal/` folder (see `.gitignore`).

## Releases

Tag a commit `v<version>` (matching `Cargo.toml`). CI runs fmt/clippy/tests,
the UI regressions, a dependency audit, the headless smoke test, then builds
and **signs** the Windows artifacts. Release jobs fail without the
`TODNET_CERT_BASE64` and `TODNET_CERT_PASSWORD` secrets — unsigned builds are
for local development only (`tools/build-release.ps1 -AllowUnsigned`).

## Security issues

Report security problems privately rather than in a public issue. Do not
include real Firefox credentials, access tokens, or full logs containing them.
