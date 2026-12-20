//! Todnet for Android (Rust rebuild).
//!
//! Architecture: a tiny Java host activity (`org.todnet.rust.MainActivity`)
//! owns a WebView and calls into this library over JNI. `nativeStart`
//! brings up the tokio runtime and the shared `foxy-api` control server on
//! `127.0.0.1`, then returns the bound port; the activity loads the exact
//! same embedded UI bundle the desktop shell serves, inside the app — no
//! external browser hop. `nativeStop` disconnects the engine and drops the
//! runtime when the activity is destroyed.
//!
//! Limitation (honest): system-wide TUN via `VpnService` is not wired —
//! the APK ships proxy mode (`127.0.0.1:1080`/`8080`). See README.

#[cfg(target_os = "android")]
use std::sync::Arc;

#[cfg(target_os = "android")]
static RUNTIME: std::sync::Mutex<Option<tokio::runtime::Runtime>> = std::sync::Mutex::new(None);
#[cfg(target_os = "android")]
static ENGINE: std::sync::Mutex<Option<Arc<foxy_net::engine::Engine>>> =
    std::sync::Mutex::new(None);
#[cfg(target_os = "android")]
static SERVER: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>> = std::sync::Mutex::new(None);

/// Starts the control server and returns its loopback port (or -1).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_MainActivity_nativeStart(
    mut env: jni::JNIEnv,
    this: jni::objects::JObject,
) -> jni::sys::jint {
    use foxy_core::log::Layer;

    // Store settings/accounts under the app's private files dir, not the
    // cache (which the system may evict).
    if let Some(dir) = app_files_dir(&mut env, &this) {
        foxy_core::appdir::set_dir(dir);
    }

    // First, before anything that can fail: with panic="abort" a panic in
    // settings/store setup would otherwise kill the activity with no
    // diagnostic anywhere.
    foxy_core::log::install_panic_hook();

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            foxy_core::log::error_at(
                Layer::Platform,
                format!("could not create the tokio runtime: {e}"),
            );
            eprintln!("could not create the tokio runtime: {e}");
            return -1;
        }
    };

    let started = rt.block_on(async {
        let settings = match foxy_core::settings::Store::new() {
            Ok(s) => Arc::new(s),
            Err(e) => {
                foxy_core::log::error_at(Layer::Platform, format!("could not open settings: {e}"));
                eprintln!("could not open settings: {e}");
                return None;
            }
        };
        foxy_core::log::set_verbose(settings.get().verbose_logs);
        let app_log = foxy_core::appdir::path("app.log");
        if settings.get().save_logs_to_file {
            if let Err(e) = foxy_core::log::enable_file_logging(&app_log.to_string_lossy()) {
                foxy_core::log::error_at(
                    Layer::Platform,
                    format!("could not open the application log: {e}"),
                );
            }
        }
        foxy_core::log::info_at(
            Layer::Platform,
            format!("Android control host starting (pid {})", std::process::id()),
        );
        let engine = foxy_net::engine::Engine::new();
        let hooks = foxy_api::server::HostHooks::default();
        let state = foxy_api::server::new_state(
            engine.clone(),
            settings,
            env!("CARGO_PKG_VERSION").to_string(),
            "android".to_string(),
            hooks,
        );
        let (addr, handle) = match foxy_api::server::serve(state.clone(), 0).await {
            Ok(v) => v,
            Err(e) => {
                foxy_core::log::error_at(
                    Layer::Platform,
                    format!("could not start the control server: {e}"),
                );
                eprintln!("could not start the control server: {e}");
                return None;
            }
        };
        // Honour "connect on launch" on Android too, like the desktop shell.
        foxy_api::server::maybe_auto_connect(&state).await;
        foxy_core::log::info_at(
            Layer::Platform,
            format!("android control server on http://{addr}/?native=1"),
        );
        Some((engine, handle, addr))
    });

    let Some((engine, handle, addr)) = started else {
        return -1;
    };
    let port = addr.port();
    *ENGINE.lock().unwrap() = Some(engine);
    *SERVER.lock().unwrap() = Some(handle);
    *RUNTIME.lock().unwrap() = Some(rt);
    // The runtime's worker threads keep the server tasks alive while the
    // Runtime sits in the static; park a thread so nothing drops it early.
    std::thread::spawn(|| loop {
        std::thread::park();
    });
    port as jni::sys::jint
}

/// Disconnects the engine and drops the runtime. Called from
/// `MainActivity.onDestroy`.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_MainActivity_nativeStop(
    _env: jni::JNIEnv,
    _this: jni::objects::JObject,
) {
    let engine = ENGINE.lock().unwrap().take();
    let server = SERVER.lock().unwrap().take();
    let rt = RUNTIME.lock().unwrap().take();
    if let Some(rt) = rt {
        rt.block_on(async {
            if let Some(engine) = engine {
                engine.disconnect().await;
            }
            if let Some(server) = server {
                server.abort();
            }
        });
        // Dropping the runtime here shuts the workers down; the parked
        // keeper thread stays parked (harmless, process-lifetime).
    }
}

/// `Activity.getFilesDir()/todnet` — private, persistent app storage.
#[cfg(target_os = "android")]
fn app_files_dir(
    env: &mut jni::JNIEnv,
    activity: &jni::objects::JObject,
) -> Option<std::path::PathBuf> {
    use jni::objects::JString;

    let files = env
        .call_method(activity, "getFilesDir", "()Ljava/io/File;", &[])
        .ok()?
        .l()
        .ok()?;
    let path = env
        .call_method(&files, "getAbsolutePath", "()Ljava/lang/String;", &[])
        .ok()?
        .l()
        .ok()?;
    let path = JString::from(path);
    let s: String = env.get_string(&path).ok()?.into();
    let dir = std::path::PathBuf::from(s).join("todnet");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

#[cfg(not(target_os = "android"))]
pub fn lib_loaded() {}
