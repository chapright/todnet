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

use tod_api::server::{new_state, serve, HostHooks};
use tod_core::settings::Store;
use tod_net::engine::Engine;
use tod_net::sysproxy::SystemProxy;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[tokio::main(flavor = "multi_thread")]
async fn main() -> anyhow::Result<()> {
    #[cfg(windows)]
    win32::enable_dpi_awareness();
    #[cfg(windows)]
    win32::set_app_user_model_id();

    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        let msg = format!("Todnet {VERSION}");
        #[cfg(windows)]
        win32::message_box(&msg, "Todnet");
        #[cfg(not(windows))]
        println!("{msg}");
        return Ok(());
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        let msg = "Usage: Todnet.exe [--headless] [--minimized] [--verbose] [--wait-instance] [--connect-tun] [--version]";
        #[cfg(windows)]
        win32::message_box(msg, "Todnet");
        #[cfg(not(windows))]
        println!("{msg}");
        return Ok(());
    }
    // Graceful quit of the already-running copy (used by the installer
    // before replacing files, and handy from scripts): ask the running
    // instance to shut down through its own authenticated local API.
    if args.iter().any(|a| a == "--quit") {
        std::process::exit(if request_quit_via_api() { 0 } else { 1 });
    }
    let headless = args.iter().any(|a| a == "--headless" || a == "-headless");
    let minimized = args.iter().any(|a| a == "--minimized" || a == "-minimized");
    let verbose = args.iter().any(|a| a == "--verbose" || a == "-verbose");
    let connect_tun = args
        .iter()
        .any(|a| a == "--connect-tun" || a == "-connect-tun");
    // PLT-W-02: warn if UAC authenticated a different Windows account than
    // the one that initiated elevation (settings/accounts/HKCU are per-user).
    let expected_user = args
        .iter()
        .find_map(|a| a.strip_prefix("--expected-user="))
        .map(str::to_string);
    // An elevated restart passes this: the old process is still releasing
    // the single-instance lock when the new one starts.
    let wait_prev = args
        .iter()
        .any(|a| a == "--wait-instance" || a == "-wait-instance");

    if let Some(expected) = expected_user.as_deref() {
        let current = std::env::var("USERNAME").unwrap_or_default();
        if !expected.is_empty() && !current.is_empty() && !expected.eq_ignore_ascii_case(&current) {
            let msg = format!(
                "Todnet was elevated as '{current}' instead of '{expected}'.\n\n\
                 Settings, accounts, and autostart are stored per Windows user, so this elevated \
                 window uses a separate profile. Close it and use Proxy mode or elevate as '{expected}'."
            );
            #[cfg(windows)]
            win32::message_box(&msg, "Todnet — Different account");
            #[cfg(not(windows))]
            eprintln!("{msg}");
        }
    }

    if headless {
        return run_headless(verbose).await;
    }

    // Single instance: mutex + focus existing (Windows). An elevated
    // restart waits for the previous process to release the lock; the wait
    // (REL-W-19) comfortably exceeds the old copy's bounded disconnect
    // teardown so slow/AV-loaded machines cannot bounce this copy off.
    #[cfg(windows)]
    let _guard = match win32::acquire_single_instance_wait(if wait_prev {
        win32::ELEVATED_INSTANCE_WAIT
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
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                "another process holds the single-instance lock but its control API did not answer",
            );
            win32::message_box(
                "Todnet is already running, but its window could not be reached.\nCheck the system tray, or quit the running copy and start again.",
                "Todnet",
            );
            return Ok(());
        }
    };

    // PLT-W-03: remember whether a settings file already existed, for
    // first-run autostart seeding from the installer's marker (below).
    let settings_existed = tod_core::appdir::path("settings.json").exists();
    let settings = match Store::new() {
        Ok(s) => Arc::new(s),
        Err(e) => {
            #[cfg(windows)]
            win32::message_box(&format!("Could not open settings:\n{e}"), "Todnet");
            return Err(e);
        }
    };
    configure_logging(&settings, verbose);
    if let Some(err) = settings.load_error() {
        tod_core::log::warn_at(
            tod_core::log::Layer::Platform,
            format!("settings could not be read, the defaults are in use: {err}"),
        );
    }
    let app_log = tod_core::appdir::path("app.log");
    tod_core::log::info_at(
        tod_core::log::Layer::Platform,
        format!("Todnet {VERSION} starting (pid {})", std::process::id()),
    );
    tod_core::log::info_at(
        tod_core::log::Layer::Platform,
        format!(
            "app.log={} enabled={}",
            app_log.display(),
            tod_core::log::file_enabled()
        ),
    );

    // RES-W-08: run crash recovery off the startup critical path so slow or
    // AV-scanned `route.exe`/`netsh` subprocesses cannot delay first paint.
    // Auto-connect waits on `recovery_task` before dialing.
    let recovery_task = tokio::task::spawn_blocking(|| {
        #[cfg(windows)]
        tod_net::tun::netcfg::recover_block_rules();

        if SystemProxy::recover() {
            tod_core::log::info_at(
                tod_core::log::Layer::Platform,
                "restored Windows proxy settings left over from a previous run",
            );
            #[cfg(windows)]
            win32::broadcast_settings_change();
        }
    });

    #[cfg(windows)]
    {
        win32::remove_legacy_autostart();
        // PLT-W-03: reconcile autostart in both directions against the
        // settings source of truth. The installer drops an
        // `autostart-seeded.txt` marker next to the exe when its task is
        // ticked; on a genuine first run (no prior settings file) that
        // seeds the setting so the in-app toggle tells the truth, and
        // the marker is consumed either way.
        let marker = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|d| d.join("autostart-seeded.txt")));
        if let Some(marker_path) = &marker {
            if marker_path.exists() {
                if !settings_existed {
                    let mut seeded = settings.get();
                    seeded.launch_at_startup = true;
                    match settings.save(seeded) {
                        Ok(()) => tod_core::log::info_at(
                            tod_core::log::Layer::Platform,
                            "launch at startup seeded from the installer task",
                        ),
                        Err(e) => tod_core::log::warn_at(
                            tod_core::log::Layer::Platform,
                            format!("could not seed launch-at-startup from installer marker: {e}"),
                        ),
                    }
                }
                if let Err(e) = std::fs::remove_file(marker_path) {
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Platform,
                        format!(
                            "could not remove installer marker {} (re-run elevated if under Program Files): {e}",
                            marker_path.display()
                        ),
                    );
                }
            }
        }
        let want = settings.get().launch_at_startup;
        let have = win32::launch_at_startup_registered();
        if want && !have {
            if let Err(e) = win32::set_launch_at_startup(true) {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Platform,
                    format!("launch at startup could not be refreshed: {e}"),
                );
            }
        } else if !want && have {
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                "autostart Run value diverged from settings (launch_at_startup=false); removing it",
            );
            if let Err(e) = win32::set_launch_at_startup(false) {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Platform,
                    format!("diverged autostart Run value could not be removed: {e}"),
                );
            }
        }
    }

    let engine = Engine::new();
    let hooks = HostHooks::default();
    #[cfg(windows)]
    {
        *hooks.on_browse_exe.lock() = Some(Box::new(win32::browse_exe_dialog));
    }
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
    tod_core::log::info_at(
        tod_core::log::Layer::Platform,
        format!("control service listening on {addr}"),
    );
    write_port_file(&addr);
    if connect_tun && tod_api::server::is_elevated() {
        let st = state.clone();
        tokio::spawn(async move {
            let _ = recovery_task.await;
            let _ = tod_api::server::connect_default(&st).await;
        });
    } else {
        let st = state.clone();
        tokio::spawn(async move {
            let _ = recovery_task.await;
            tod_api::server::maybe_auto_connect(&st).await;
        });
    }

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
        tod_core::log::error_at(
            tod_core::log::Layer::Platform,
            format!("the native window could not start: {e}"),
        );
    }
    result
}

fn configure_logging(settings: &Store, verbose: bool) {
    tod_core::log::set_verbose(settings.get().verbose_logs || verbose);
    let path = tod_core::appdir::path("app.log");
    let path = path.to_string_lossy().to_string();
    if settings.get().save_logs_to_file {
        if let Err(e) = tod_core::log::enable_file_logging(&path) {
            eprintln!("could not open the application log at {path}: {e}");
        }
    } else {
        tod_core::log::disable_file_logging();
    }
    // Install last so early panics are recorded in the file log too. Release
    // builds use panic = "abort", so this hook is the only diagnostic we get.
    tod_core::log::install_panic_hook();
}

async fn run_headless(verbose: bool) -> anyhow::Result<()> {
    // REL-W-04: claim the single-instance mutex (zero-wait) BEFORE any
    // recovery below. A second headless copy must refuse to start while a
    // GUI (or another headless) instance owns the machine — its recovery
    // would otherwise strip the live tunnel's NRPT/sinkhole/routes and
    // restore the system proxy under it, silently reopening direct paths.
    #[cfg(windows)]
    let _guard = match win32::acquire_single_instance_wait(std::time::Duration::ZERO) {
        Some(g) => g,
        None => {
            tod_core::log::error_at(
                tod_core::log::Layer::Platform,
                "another Todnet instance is running; refusing headless startup \
                 (it would strip the live tunnel's protections during recovery)",
            );
            win32::message_box(
                "Todnet is already running. A second headless copy was refused so it \
                 cannot strip the running tunnel's protections.",
                "Todnet",
            );
            return Ok(());
        }
    };
    let settings = match Store::new() {
        Ok(s) => Arc::new(s),
        Err(e) => {
            #[cfg(windows)]
            win32::message_box(&format!("Could not open settings:\n{e}"), "Todnet");
            return Err(e);
        }
    };
    configure_logging(&settings, verbose);
    // A headless service is just as likely to start after a crash as the GUI
    // shell, so it must self-heal the same stale TUN/proxy state.
    #[cfg(windows)]
    tod_net::tun::netcfg::recover_block_rules();
    if SystemProxy::recover() {
        tod_core::log::info_at(
            tod_core::log::Layer::Platform,
            "restored Windows proxy settings left over from a previous run",
        );
    }
    tod_core::log::info_at(
        tod_core::log::Layer::Platform,
        format!(
            "headless control service starting (pid {})",
            std::process::id()
        ),
    );
    let engine = Engine::new();
    // PLT-W-09/REL-W-20: headless power/session watcher (resume probe,
    // session-end recovery) on a message-only window.
    #[cfg(windows)]
    win32::install_headless_power_watcher(&engine);
    let hooks = HostHooks::default();
    #[cfg(windows)]
    {
        *hooks.on_browse_exe.lock() = Some(Box::new(win32::browse_exe_dialog));
    }
    // PLT-W-03: headless must apply launch-at-startup changes too (the
    // hook was GUI-only, so a headless save silently wrote no Run value).
    #[cfg(windows)]
    {
        *hooks.on_launch_at_startup.lock() = Some(Box::new(|enabled| {
            win32::set_launch_at_startup(enabled).map_err(|e| e.to_string())
        }));
    }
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
    // Headless diagnostics is the one mode that publishes the token file:
    // it has no WebView to carry the boot header, and it is only started
    // explicitly by the operator (SEC-W-01 keeps the GUI from doing so).
    let (addr, handle) = tod_api::server::serve_publishing_token_file(state.clone(), 0).await?;
    println!("Todnet control server listening on http://{addr}/");
    write_port_file(&addr);
    let sink: Arc<dyn Fn(tod_core::log::LogEntry) + Send + Sync> =
        Arc::new(|e: tod_core::log::LogEntry| {
            println!("{} {} {}", e.time, e.level, e.message);
        });
    tod_core::log::add_sink(sink);
    // Wait for the server task (Ctrl-C ends the process).
    let _ = handle.await;
    remove_port_file();
    Ok(())
}

/// Ask the running instance (identified by the published port/token files)
/// to quit via its local API. Plain std TCP HTTP: this runs before any
/// runtime exists and must stay dependency-light.
fn request_quit_via_api() -> bool {
    use std::io::{Read, Write};
    let addr = match std::fs::read_to_string(tod_core::appdir::path("port")) {
        Ok(a) => a.trim().to_string(),
        Err(_) => {
            // Even without a port file, a GUI instance may still own a window.
            #[cfg(windows)]
            {
                return win32::request_quit_via_window();
            }
            #[cfg(not(windows))]
            return false;
        }
    };
    let token =
        match std::fs::read_to_string(tod_core::appdir::path(tod_api::server::API_TOKEN_FILE)) {
            Ok(t) => t.trim().to_string(),
            Err(_) => String::new(),
        };
    if token.is_empty() {
        // A GUI instance no longer publishes a token file (SEC-W-01); ask
        // its window to quit instead. The token-file path above remains
        // for the explicitly-started headless diagnostics service.
        #[cfg(windows)]
        {
            return win32::request_quit_via_window();
        }
        #[cfg(not(windows))]
        {
            return false;
        }
    }
    let socket_addr: std::net::SocketAddr = match addr.parse() {
        Ok(a) => a,
        Err(_) => return false,
    };
    let mut stream =
        match std::net::TcpStream::connect_timeout(&socket_addr, std::time::Duration::from_secs(3))
        {
            Ok(s) => s,
            Err(_) => return false,
        };
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(3)));
    let request = format!(
        "POST /api/quit HTTP/1.1\r\nHost: {addr}\r\n{}: {token}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        tod_api::server::API_TOKEN_HEADER
    );
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut response = String::new();
    let mut buf = [0u8; 512];
    // The quit handler may close the connection while responding; the
    // status line is all we need.
    if let Ok(n) = stream.read(&mut buf) {
        response.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
    response.contains(" 200")
}

fn write_port_file(addr: &std::net::SocketAddr) {
    let path = tod_core::appdir::path("port");
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Atomic: a reader must never observe a half-written address.
    let _ = tod_core::atomic::write(&path, addr.to_string().as_bytes());
}

fn remove_port_file() {
    let _ = std::fs::remove_file(tod_core::appdir::path("port"));
    tod_api::server::remove_api_token_file();
}
