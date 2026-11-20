//! Host-side binary for `todnet-android`.
//!
//! On Android this is the `android_main` entry (via `lib.rs`).
//! Off-Android it runs the control server headless for testing.

#[cfg(target_os = "android")]
fn main() {}

#[cfg(not(target_os = "android"))]
#[tokio::main(flavor = "multi_thread")]
async fn main() -> anyhow::Result<()> {
    use std::sync::Arc;
    let settings = Arc::new(foxy_core::settings::Store::new()?);
    let engine = foxy_net::engine::Engine::new();
    let hooks = foxy_api::server::HostHooks::default();
    let state = foxy_api::server::new_state(
        engine,
        settings,
        env!("CARGO_PKG_VERSION").to_string(),
        "android".to_string(),
        hooks,
    );
    let (addr, handle) = foxy_api::server::serve(state, 0).await?;
    println!("Todnet (android host) control server on http://{addr}/");
    let _ = handle.await;
    Ok(())
}
