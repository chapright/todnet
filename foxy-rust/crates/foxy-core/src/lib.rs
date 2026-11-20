//! Shared types, persistence and utilities for Todnet Rust.
//!
//! This crate mirrors the Go `internal/store` + `internal/appdir` +
//! `internal/engine` status shapes so the existing `web/` frontend works
//! unchanged (same JSON field names, same `settings.json` / `accounts.json`
//! layout under `%APPDATA%/Todnet` on Windows).

pub mod accounts;
pub mod appdir;
pub mod atomic;
pub mod log;
pub mod secrets;
pub mod settings;
pub mod types;

pub use settings::{Defaults, Settings};
pub use types::*;
