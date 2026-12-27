# Changelog

All notable user-visible changes are documented here. Versioning and release
rules live in [VERSIONING.md](VERSIONING.md).

## Unreleased

### Added

### Changed

### Fixed

### Security

## 1.4.0 - 2026-12-27

### First public release

Todnet is an unofficial Windows and Android VPN client built in Rust. It uses a
Firefox account and Mozilla's free 50 GB/month VPN allowance.

Main features:
- Sign in with a Firefox account and connect to locations worldwide.
- All-apps (TUN) protection on Windows and Android, with an optional kill switch
  (on Android, bypassed apps are not blocked), plus a proxy mode for browsers
  and manually configured apps.
- Split tunneling for selected domains and apps, with a searchable app picker
  and real app icons.
- Animated dot-matrix flag background, English and Persian (RTL) interface,
  light and dark themes, and a Quick Settings tile and private notifications on
  Android.
- Favorites, recent locations, connection details and diagnostics.

Windows files are signed with a self-signed certificate, so Windows may show a
SmartScreen or Defender warning before installation. Verify the SHA-256 sums
against `SHA256SUMS.txt` before running them:

- `Todnet.exe` — `027588c28de75e5aa1c02bb005c788eef214a8f180f2ec30bf17d42a7bbad2cc`
- `Todnet-1.4.0-windows-x64.zip` — `9a31ae6718dc34af0ec9c472c4c1aa3a1b3adeab4b972ec83fb57590e75ffbbe`
- `Todnet-1.4.0-setup.exe` — `6582a5284abf6071e4d39d379553db80a2041c5b998dd143ae0d2b85deca2f62`
- `Todnet-1.4.0-android-arm64-v8a.apk` — `e312e95660a19abdbcd6295002a5861c0dda60cbcd2f9075793dc64caefc685a`
