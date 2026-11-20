//! Local control-plane server for the web UI.
//!
//! Routes and JSON shapes match Go `internal/api/server.go` exactly:
//! `/api/state`, `/api/login`, `/api/verify`, `/api/connect`, etc.
//! Static UI files are served from the embedded `web/` bundle.

pub mod server;
pub mod static_files;

pub use server::{new_state, router, AppState, VersionInfo};
