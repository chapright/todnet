//! Mozilla control-plane clients: FxA auth, Guardian proxy passes,
//! Remote Settings server list.
//!
//! Endpoint defaults and header fingerprints match the Go `vpnclient`
//! package (`endpoints.go`, `http_headers.go`).

pub mod endpoints;
pub mod fastly;
pub mod fxa;
pub mod guardian;
pub mod serverlist;
pub mod tls;

pub use fxa::{LoginResponse, TokenResponse};
pub use guardian::{Entitlement, ProxyPassInfo};
pub use serverlist::Country;

use std::sync::OnceLock;

/// One client for the whole process: the Fastly edge binds its challenge
/// cookie to the connection that earned it, so solving, answering and the
/// retried API call must share a connection pool. The Go client uses a single
/// `controlPlaneHTTPClient` for exactly this reason.
static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

pub(crate) fn http_client() -> anyhow::Result<reqwest::Client> {
    if let Some(client) = CLIENT.get() {
        return Ok(client.clone());
    }
    let client = reqwest::Client::builder()
        // Control-plane calls (Guardian, FxA, Remote Settings) establish and
        // maintain the tunnel, so they must never be sent through the system
        // proxy we install ourselves: a rebuild after the edge closes an idle
        // connection would otherwise route Guardian into the dead tunnel.
        .no_proxy()
        .timeout(std::time::Duration::from_secs(30))
        // The Fastly anti-bot cookie earned by `fastly::solve` travels in this
        // jar; host, path and expiry rules are handled by reqwest.
        .cookie_provider(fastly::cookie_jar())
        // In-process root verification; the platform verifier can stall every
        // request by seconds on this class of machine. See `tls`.
        .use_preconfigured_tls(tls::verified_config()?)
        .build()
        .map_err(anyhow::Error::from)?;
    let _ = CLIENT.set(client.clone());
    Ok(CLIENT.get().cloned().unwrap_or(client))
}
