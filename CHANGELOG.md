# Changelog

All notable user-visible changes are documented here. Versioning and release
rules live in [VERSIONING.md](VERSIONING.md).

## Unreleased

### Added

### Changed

### Fixed

### Security

## 1.4.0 - 2026-12-27

### Added
- A redesigned way to choose apps to bypass the VPN, with app search, real app
  icons, a file picker on Windows, installed-app listing on Android, and a
  reminder to reconnect when rules change.
- A Quick Settings tile and more informative connection notification on
  Android, with private lockscreen wording.
- Keyboard shortcuts and shortcut hints, favorites and recent locations,
  copyable connection details, and copy/share and haptic feedback on Android.
- More detailed diagnostics without exposing account credentials or personal
  details.

### Changed
- A fresher, calmer look across Windows and Android, with a refined flag
  background, clearer contrast, and consistent icons and controls.
- Phone dialogs now slide up as sheets, with better touch targets, keyboard
  handling and safe-area spacing.
- Cleaner window layout on small screens and improved high-contrast,
  reduced-motion and screen-reader support.
- More reliable location selection and smoother handling of temporary network
  interruptions.

### Fixed
- More accurate connection status, exit details and error messages.
- More reliable DNS and routing behavior on Windows, and fewer false warnings
  about other VPN connections.
- Background system services stay hidden in the bypass app list unless you
  choose to show them.
- Many interface fixes for small windows, on-screen keyboards, dialogs and
  form controls.
- Cleaner Android app startup with fewer platform warnings.

### Security
- The app now serves its control interface only to its own built-in window and
  no longer leaves a session credential file on disk.
- Windows elevation is restricted to a properly installed copy, and diagnostic
  mode will not run alongside an active connection.
- The kill switch now fails closed when protection cannot be applied and
  requires All-apps mode on Android.
- Lockscreen notifications keep connection details private, and diagnostics
  and default logs leave out tokens, email addresses and account IDs.
