//! TLS trust for the control-plane and exit-probe clients.
//!
//! `reqwest`'s default `rustls` backend verifies certificates with
//! `rustls-platform-verifier`, which delegates chain building (and revocation
//! lookup) to the operating system. On machines where that lookup has to wait
//! on an unreachable CRL/OCSP responder — or is held up by a filtering driver
//! — every fresh process pays a fixed ~10 s before the TLS handshake even
//! starts, and the wait also stalls unrelated work in the same process.
//!
//! The Mozilla root store in `webpki-roots` is the same set of anchors, is
//! verified in-process, and takes milliseconds. Requests keep normal
//! certificate verification: only the source of the roots changes.

use std::sync::Arc;

/// Build a client TLS configuration verified against the bundled roots.
pub fn verified_config() -> anyhow::Result<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    // Pick the provider explicitly: the graph contains both `ring` (this
    // workspace) and `aws-lc-rs` (pulled in by reqwest's `rustls` feature), so
    // rustls refuses to guess.
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    // reqwest is built without the `http2` feature here, so announcing h2
    // would negotiate a protocol the client cannot speak.
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}
