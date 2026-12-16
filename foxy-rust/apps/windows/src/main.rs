//! Todnet for Windows (Rust rebuild).
//!
//! Mirrors Go `main.go`: per-monitor DPI, file logging, single instance,
//! settings/autostart, control server, WebView2 window with custom title
//! bar, tray icon, window-behaviour (hide-on-close, DWM rounding/Mica).
//!
//! Always a windowed (`windowsgui`) binary, debug builds included: an
//! empty black console opening alongside the app is indistinguishable from
//! a hang to users. Headless diagnostics do not need a console — they use
//! the port/token files, the HTTP API, and app.log.
#![windows_subsystem = "windows"]

#[cfg(windows)]
mod icons;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod win32;

use std::sync::Arc;

use foxy_api::server::{new_state, serve, HostHooks};
use foxy_core::settings::Store;
use foxy_net::engine::Engine;
use foxy_net::sysproxy::SystemProxy;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[tokio::main(flavor = "multi_thread")]
async fn main() -> anyhow::Result<()> {
    #[cfg(windows)]
    win32::enable_dpi_awareness();

    let args: Vec<String> = std::env::args().collect();
    let headless = args.iter().any(|a| a == "--headless" || a == "-headless");
    let minimized = args.iter().any(|a| a == "--minimized" || a == "-minimized");
    let verbose = args.iter().any(|a| a == "--verbose" || a == "-verbose");
    // An elevated restart passes this: the old process is still releasing
    // the single-instance lock when the new one starts.
    let wait_prev = args
        .iter()
        .any(|a| a == "--wait-instance" || a == "-wait-instance");

    if headless {
        return run_headless(verbose).await;
    }

    // Single instance: mutex + focus existing (Windows). An elevated
    // restart waits up to 8s for the previous process to release the lock,
    // like the Go build.
    #[cfg(windows)]
    let _guard = match win32::acquire_single_instance_wait(if wait_prev {
        std::time::Duration::from_secs(8)
    } else {
        std::time::Duration::ZERO
    }) {
        Some(g) => g,
        None => {
            if win32::focus_existing_instance().await {
                return Ok(());
            }
            // The mutex is held by a live process but its control server did
            // not answer. Do not claim to the user that it is running fine.
            foxy_core::log::warn_at(
                foxy_core::log::Layer::Platform,
                "another process holds the single-instance lock but its control API did not answer",
            );
            return Ok(());
        }
    };

    let settings = Arc::new(Store::new()?);
    configure_logging(&settings, verbose);
    if let Some(err) = settings.load_error() {
        foxy_core::log::warn_at(
            foxy_core::log::Layer::Platform,
            format!("settings could not be read, the defaults are in use: {err}"),
        );
    }
    let app_log = foxy_core::appdir::path("app.log");
    foxy_core::log::info_at(
        foxy_core::log::Layer::Platform,
        format!("Todnet {VERSION} starting (pid {})", std::process::id()),
    );
    foxy_core::log::info_at(
        foxy_core::log::Layer::Platform,
        format!(
            "app.log={} enabled={}",
            app_log.display(),
            foxy_core::log::file_enabled()
        ),
    );

    // A previous process may have been killed while TUN owned the default
    // route, leaving the system-wide IPv6 block behind. Clear it before
    // anything else, alongside the proxy recovery.
    #[cfg(windows)]
    foxy_net::tun::netcfg::recover_block_rules();

    // Proxy crash recovery before anything else.
    if SystemProxy::recover() {
        foxy_core::log::info_at(
            foxy_core::log::Layer::Platform,
            "restored Windows proxy settings left over from a previous run",
        );
        #[cfg(windows)]
        win32::broadcast_settings_change();
    }

    #[cfg(windows)]
    {
        win32::remove_legacy_autostart();
        if settings.get().launch_at_startup {
            if let Err(e) = win32::set_launch_at_startup(true) {
                foxy_core::log::warn_at(
                    foxy_core::log::Layer::Platform,
                    format!("launch at startup could not be refreshed: {e}"),
                );
            }
        }
    }

    let engine = Engine::new();
    let hooks = HostHooks::default();
    let state = new_state(
        engine.clone(),
        settings.clone(),
        VERSION.to_string(),
        "windows".to_string(),
        hooks.clone(),
    );
    state.rounded.store(
        win32::supports_rounded_corners(),
        std::sync::atomic::Ordering::Relaxed,
    );

    let (addr, handle) = serve(state.clone(), 0).await?;
    foxy_core::log::info_at(
        foxy_core::log::Layer::Platform,
        format!("control service listening on {addr}"),
    );
    write_port_file(&addr);
    foxy_api::server::maybe_auto_connect(&state).await;

    let url = format!(
        "http://{addr}/?native=1{}",
        // The rounded flag suppresses the Windows 10 tab-hairline fallback
        // straight from the first frame; on Windows 11 the window really
        // is rounded, mirroring the Go build.
        if cfg!(windows) && win32::supports_rounded_corners() {
            "&rounded=1"
        } else {
            ""
        }
    );
    // Event loop on a blocking thread (tao requires a dedicated thread).
    let result = tokio::task::block_in_place(|| -> anyhow::Result<()> {
        #[cfg(windows)]
        {
            win32::run_window(&url, &settings, &engine, &state, minimized, &hooks, VERSION)
        }
        #[cfg(not(windows))]
        {
            eprintln!("Todnet control server listening on {url}");
            let _ = std::io::Read::read_line(&mut std::io::stdin(), &mut String::new());
            Ok(())
        }
    });
    handle.abort();
    remove_port_file();
    if let Err(e) = &result {
        // Release builds have no console; without a message box the user
        // sees an app that simply never appears.
        #[cfg(windows)]
        win32::message_box(&format!("Todnet could not start:\n{e}"), "Todnet");
        foxy_core::log::error_at(
            foxy_core::log::Layer::Platform,
            format!("the native window could not start: {e}"),
        );
    }
    result
}

fn configure_logging(settings: &Store, verbose: bool) {
    foxy_core::log::set_verbose(settings.get().verbose_logs || verbose);
    let path = foxy_core::appdir::path("app.log");
    let path = path.to_string_lossy().to_string();
    if settings.get().save_logs_to_file {
        if let Err(e) = foxy_core::log::enable_file_logging(&path) {
            eprintln!("could not open the application log at {path}: {e}");
        }
    } else {
        foxy_core::log::disable_file_logging();
    }
    // Install last so early panics are recorded in the file log too. Release
    // builds use panic = "abort", so this hook is the only diagnostic we get.
    foxy_core::log::install_panic_hook();
}

async fn run_headless(verbose: bool) -> anyhow::Result<()> {
    let settings = Arc::new(Store::new()?);
    configure_logging(&settings, verbose);
    // A headless service is just as likely to start after a crash as the GUI
    // shell, so it must self-heal the same stale TUN/proxy state.
    #[cfg(windows)]
    foxy_net::tun::netcfg::recover_block_rules();
    if SystemProxy::recover() {
        foxy_core::log::info_at(
            foxy_core::log::Layer::Platform,
            "restored Windows proxy settings left over from a previous run",
        );
    }
    foxy_core::log::info_at(
        foxy_core::log::Layer::Platform,
        format!(
            "headless control service starting (pid {})",
            std::process::id()
        ),
    );
    let engine = Engine::new();
    let hooks = HostHooks::default();
    {
        // No window loop to end here, so `/api/quit` has to stop the tunnel
        // itself and exit. Without this hook a headless service keeps the
        // system proxy pointed at a proxy the caller believes is gone.
        let engine = engine.clone();
        *hooks.on_quit.lock() = Some(Box::new(move || {
            let engine = engine.clone();
            let handle = tokio::runtime::Handle::current();
            handle.spawn(async move {
                engine.disconnect().await;
                remove_port_file();
                std::process::exit(0);
            });
        }));
    }
    let state = new_state(
        engine,
        settings,
        VERSION.to_string(),
        "windows".to_string(),
        hooks,
    );
    let (addr, handle) = serve(state.clone(), 0).await?;
    println!("Todnet control server listening on http://{addr}/");
    write_port_file(&addr);
    let sink: Arc<dyn Fn(foxy_core::log::LogEntry) + Send + Sync> =
        Arc::new(|e: foxy_core::log::LogEntry| {
            println!("{} {} {}", e.time, e.level, e.message);
        });
    foxy_core::log::add_sink(sink);
    // Wait for the server task (Ctrl-C ends the process).
    let _ = handle.await;
    remove_port_file();
    Ok(())
}

fn write_port_file(addr: &std::net::SocketAddr) {
    let path = foxy_core::appdir::path("port");
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Atomic: a reader must never observe a half-written address.
    let _ = foxy_core::atomic::write(&path, addr.to_string().as_bytes());
}

fn remove_port_file() {
    let _ = std::fs::remove_file(foxy_core::appdir::path("port"));
    foxy_api::server::remove_api_token_file();
}
