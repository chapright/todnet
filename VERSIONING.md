# Versioning

Todnet uses semantic versioning `MAJOR.MINOR.PATCH` (for example `1.4.0`).

## Source of truth

The workspace version in `Cargo.toml` (`[workspace.package] version`) is the
**single source of truth**. Everything else derives from it:

- Windows executable VERSIONINFO (`FileVersion` / `ProductVersion`) and
  `--version` — `CARGO_PKG_VERSION` in `apps/windows/build.rs` and
  `apps/windows/src/main.rs`.
- In-app About / version display and `/api/state.version`, diagnostics —
  `CARGO_PKG_VERSION` passed into `tod_api::server::new_state`.
- Windows zip, installer name and `AppVersion` — `tools/build-release.ps1`
  reads `[workspace.package]` and passes `/DMyAppVersion` to `installer/Todnet.iss`.
- Android `versionName` and artifact name — `tools/build-apk.ps1` reads
  `[workspace.package]` and substitutes `__VERSION_NAME__` in the manifest.
- Android `versionCode` — derived from the same version in `tools/build-apk.ps1`
  (see below).

No other file may hardcode the current release version. Examples in docs use
placeholders such as `<version>`. `Cargo.lock` carries the same workspace
package versions and is refreshed automatically by `tools/release.ps1` so
`--locked` builds stay consistent.

## When to bump

| Change | Bump | Example |
|---|---|---|
| Bug fixes and small maintenance only | **PATCH** | `1.4.0` → `1.4.1` |
| New user-visible features or notable improvements | **MINOR** | `1.4.0` → `1.5.0` |
| Breaking changes (config, account data, platform support, API contract) | **MAJOR** | `1.x.y` → `2.0.0` |

- **The version changes only when releasing.** Development commits on `main`
  leave `Cargo.toml` untouched and add their user-visible notes under
  `## Unreleased` in `CHANGELOG.md`.
- **Every user-visible change adds a changelog line** under `Added`, `Changed`,
  `Fixed`, or `Security`. Internal refactors, tests and build-housekeeping do
  not need a line.
- **A published version or tag is never reused or moved.** Once `vX.Y.Z` is
  pushed, the next release must have a strictly higher version; never retag,
  force-push, or re-upload over an existing release.
- Changelog entries describe the effect for users, not exploit details or
  instructions for attacking older versions. Device release test checklists
  are private and are never copied to the public repo.

## Android `versionCode`

`versionCode` is strictly monotonic and derived from the workspace version:

```
versionCode = major * 10000 + minor * 100 + patch
```

For example `1.3.17` → `10317`, `1.4.0` → `10400`. `major`, `minor` and
`patch` must be three numeric parts with `minor <= 99` and `patch <= 99`;
invalid versions fail the build rather than producing a colliding or
lower code. `tools/build-apk.ps1` checks both local `v*` tags and remote
`origin` `v*` tags: a released version's `versionCode` can never be reused
or downgraded, and a local test APK in `dist/` may be rebuilt at the same
`versionCode` only while that version is still untagged/unreleased.

## Release procedure

Use `tools/release.ps1 -Version X.Y.Z` on a clean tree. It verifies formatting,
clippy, unit/UI/smoke tests and monotonic `versionCode`, sets `Cargo.toml` and
the changelog date, commits, and creates the annotated tag `vX.Y.Z`. It does
**not** push; review the commit and tag, then push only with explicit approval.
CI includes a tag check that fails if `vX.Y.Z` does not match `Cargo.toml`.
