//! Todnet for Android (Rust rebuild).
//!
//! Architecture: an `android-activity` **NativeActivity** (no Kotlin/Java
//! host code) starts the shared `foxy-api` control server on `127.0.0.1`
//! and then asks the system to open the UI in the default browser.
//!
//! The UI itself is the exact same embedded bundle served to the desktop
//! shell, so no Android-specific code is needed. Opening the loopback URL
//! in Chrome is allowed (localhost is exempt from Chrome's cleartext
//! policy).
//!
//! Limitation (honest): system-wide TUN via `VpnService` is not wired —
//! the APK ships proxy mode (`127.0.0.1:1080`/`8080`). See README.

#[cfg(target_os = "android")]
use std::sync::Arc;

#[cfg(target_os = "android")]
#[allow(improper_ctypes_definitions)]
#[no_mangle]
pub extern "C" fn android_main(app: android_activity::AndroidApp) {
    use android_activity::{MainEvent, PollEvent};

    // Store settings/accounts under the app's private files dir, not the
    // cache (which the system may evict).
    if let Some(dir) = app_files_dir(&app) {
        foxy_core::appdir::set_dir(dir);
    }

    // First, before anything that can fail: with panic="abort" a panic in
    // settings/store setup would otherwise kill the NativeActivity with no
    // diagnostic anywhere.
    foxy_core::log::install_panic_hook();

    // Tokio runtime first: proxies + control server need it.
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            foxy_core::log::error_at(
                foxy_core::log::Layer::Platform,
                format!("could not create the tokio runtime: {e}"),
            );
            eprintln!("could not create the tokio runtime: {e}");
            return;
        }
    };

    // The control server runs on the runtime so the main thread stays free
    // to pump Android's looper. Blocking on `handle.await` here used to
    // ignore pause/resume/destroy, risking ANRs and leaving the tunnel up
    // when the activity was torn down.
    let app_for_ui = app.clone();
    let Some((engine, server)) = rt.block_on(async move {
        let settings = match foxy_core::settings::Store::new() {
            Ok(s) => Arc::new(s),
            Err(e) => {
                foxy_core::log::error_at(
                    foxy_core::log::Layer::Platform,
                    format!("could not open settings: {e}"),
                );
                eprintln!("could not open settings: {e}");
                return None;
            }
        };
        foxy_core::log::set_verbose(settings.get().verbose_logs);
        let app_log = foxy_core::appdir::path("app.log");
        if settings.get().save_logs_to_file {
            if let Err(e) = foxy_core::log::enable_file_logging(&app_log.to_string_lossy()) {
                foxy_core::log::error_at(
                    foxy_core::log::Layer::Platform,
                    format!("could not open the application log: {e}"),
                );
            }
        }
        foxy_core::log::info_at(
            foxy_core::log::Layer::Platform,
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
                    foxy_core::log::Layer::Platform,
                    format!("could not start the control server: {e}"),
                );
                eprintln!("could not start the control server: {e}");
                return None;
            }
        };
        // Honour "connect on launch" on Android too; previously only the
        // Windows shell called this.
        foxy_api::server::maybe_auto_connect(&state).await;
        let url = format!("http://{addr}/?native=1");
        foxy_core::log::info_at(
            foxy_core::log::Layer::Platform,
            format!("android control server on {url}"),
        );

        // Best effort: surface the UI in the device browser. If no browser
        // handles the intent the proxies still run and the URL is logged.
        if let Err(e) = open_in_browser(&app_for_ui, &url) {
            foxy_core::log::warn_at(
                foxy_core::log::Layer::Platform,
                format!("could not open the UI automatically ({e}); open {url} manually"),
            );
        }
        Some((engine, handle))
    }) else {
        return;
    };

    // Pump the looper on the main thread until the activity is destroyed.
    // Draining input events stops the looper from waking continuously.
    let mut running = true;
    while running {
        app.poll_events(
            Some(std::time::Duration::from_millis(100)),
            |event| match event {
                PollEvent::Main(MainEvent::Destroy) => running = false,
                PollEvent::Main(MainEvent::Pause) => foxy_core::log::debug_at(
                    foxy_core::log::Layer::Platform,
                    "android activity paused; the tunnel keeps running in the background",
                ),
                PollEvent::Main(MainEvent::Resume { .. }) => foxy_core::log::debug_at(
                    foxy_core::log::Layer::Platform,
                    "android activity resumed",
                ),
                PollEvent::Main(MainEvent::InputAvailable) => {
                    if let Ok(mut events) = app.input_events_iter() {
                        while events.next(|_| android_activity::InputStatus::Handled) {}
                    }
                }
                _ => {}
            },
        );
    }

    // The activity is going away: stop the tunnel cleanly instead of being
    // killed by the system with the proxies still holding sockets. The
    // browser tab opened earlier now points at a dead loopback port; the
    // log line makes that discoverable from app.log alone.
    foxy_core::log::info_at(
        foxy_core::log::Layer::Platform,
        "android activity destroyed; disconnecting the tunnel and stopping the control server (the browser tab it opened is now stale)",
    );
    rt.block_on(async move {
        engine.disconnect().await;
        server.abort();
    });
}

/// `Activity.getFilesDir()/todnet` — private, persistent app storage.
#[cfg(target_os = "android")]
fn app_files_dir(app: &android_activity::AndroidApp) -> Option<std::path::PathBuf> {
    use jni::objects::{JObject, JString};

    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr() as jni::sys::jobject) };
    let files = env
        .call_method(&activity, "getFilesDir", "()Ljava/io/File;", &[])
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

/// Launch `ACTION_VIEW` for `url` on the current activity via JNI.
#[cfg(target_os = "android")]
fn open_in_browser(
    app: &android_activity::AndroidApp,
    url: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    use jni::objects::{JObject, JValue};

    let vm = unsafe { jni::JavaVM::from_raw(app.vm_as_ptr().cast()) }?;
    let mut env = vm.attach_current_thread()?;

    let url_j = env.new_string(url)?;
    let uri = env
        .call_static_method(
            "android/net/Uri",
            "parse",
            "(Ljava/lang/String;)Landroid/net/Uri;",
            &[(&url_j).into()],
        )?
        .l()?;
    let action = env.new_string("android.intent.action.VIEW")?;
    let intent = env.new_object(
        "android/content/Intent",
        "(Ljava/lang/String;Landroid/net/Uri;)V",
        &[(&action).into(), (&uri).into()],
    )?;
    // FLAG_ACTIVITY_NEW_TASK
    env.call_method(
        &intent,
        "addFlags",
        "(I)Landroid/content/Intent;",
        &[JValue::Int(0x1000_0000)],
    )?;

    let activity = unsafe { JObject::from_raw(app.activity_as_ptr() as jni::sys::jobject) };
    env.call_method(
        &activity,
        "startActivity",
        "(Landroid/content/Intent;)V",
        &[(&intent).into()],
    )?;
    Ok(())
}

#[cfg(not(target_os = "android"))]
pub fn lib_loaded() {}
