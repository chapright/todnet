//! Todnet for Android (Rust rebuild).
//!
//! Architecture: a tiny Java host activity (`org.todnet.rust.MainActivity`)
//! owns a WebView and calls into this library over JNI. `nativeStart`
//! brings up the tokio runtime and the shared `tod-api` control server on
//! `127.0.0.1`, then returns the bound port; the activity loads the exact
//! same embedded UI bundle the desktop shell serves, inside the app — no
//! external browser hop. `nativeStop` disconnects the engine and drops the
//! runtime when the activity is destroyed.
//!
//! System-wide TUN comes from `TodnetVpnService` (Java): it establishes
//! the TUN fd, hands it over `nativeProvideTunFd`, and serves as the
//! target for `VpnService.protect` calls (edge sockets and per-app-bypass
//! direct dials must egress physically, not loop into the TUN).

#[cfg(target_os = "android")]
use std::sync::Arc;

#[cfg(target_os = "android")]
static RUNTIME: std::sync::Mutex<Option<tokio::runtime::Runtime>> = std::sync::Mutex::new(None);
#[cfg(target_os = "android")]
static ENGINE: std::sync::Mutex<Option<Arc<tod_net::engine::Engine>>> = std::sync::Mutex::new(None);
#[cfg(target_os = "android")]
static SERVER: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>> = std::sync::Mutex::new(None);
#[cfg(target_os = "android")]
static PORT: std::sync::Mutex<Option<i32>> = std::sync::Mutex::new(None);
#[cfg(target_os = "android")]
static SERVICE: std::sync::Mutex<Option<jni::objects::GlobalRef>> = std::sync::Mutex::new(None);
#[cfg(target_os = "android")]
static ACTIVITY_REF: std::sync::Mutex<Option<jni::objects::GlobalRef>> = std::sync::Mutex::new(None);
#[cfg(target_os = "android")]
static VM_PTR: std::sync::atomic::AtomicPtr<jni::sys::JavaVM> =
    std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

#[cfg(target_os = "android")]
fn with_service_env<R>(f: impl FnOnce(&mut jni::JNIEnv) -> Option<R>) -> Option<R> {
    let ptr = VM_PTR.load(std::sync::atomic::Ordering::SeqCst);
    if ptr.is_null() {
        return None;
    }
    let vm = unsafe { jni::JavaVM::from_raw(ptr) }.ok()?;
    let mut guard = vm.attach_current_thread().ok()?;
    f(&mut guard)
}

#[cfg(target_os = "android")]
fn call_service_protect(fd: std::os::unix::io::RawFd) -> bool {
    with_service_env(|env| {
        let guard = SERVICE.lock().unwrap_or_else(|e| e.into_inner());
        let service = guard.as_ref()?;
        env.call_method(
            service.as_obj(),
            "protectSocket",
            "(I)Z",
            &[jni::objects::JValue::Int(fd)],
        )
        .and_then(|v| v.z())
        .ok()
    })
    .unwrap_or(false)
}

#[cfg(target_os = "android")]
fn call_service_establish() -> Option<std::os::unix::io::RawFd> {
    with_service_env(|env| {
        let guard = SERVICE.lock().unwrap_or_else(|e| e.into_inner());
        let service = guard.as_ref()?;
        let fd = env
            .call_method(service.as_obj(), "establishTunnel", "()I", &[])
            .and_then(|v| v.i())
            .ok()?;
        (fd >= 0).then_some(fd)
    })
}

/// Registers the service instance for protect/establish JNI callbacks.
/// Called from `TodnetVpnService.onCreate` — no tunnel is established by
/// registering; that happens only on a TUN connect.
#[cfg(target_os = "android")]
fn register_service(env: &jni::JNIEnv, this: &jni::objects::JObject) {
    if let Ok(vm) = env.get_java_vm() {
        VM_PTR.store(
            vm.get_java_vm_pointer(),
            std::sync::atomic::Ordering::SeqCst,
        );
    }
    if let Ok(global) = env.new_global_ref(this) {
        *SERVICE.lock().unwrap_or_else(|e| e.into_inner()) = Some(global);
    }
    tod_net::process_bypass::set_protect_hook(Some(Arc::new(call_service_protect)));
    tod_net::tun::set_tun_establish_hook(Some(Arc::new(call_service_establish)));
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetVpnService_nativeRegisterService(
    env: jni::JNIEnv,
    this: jni::objects::JObject,
) {
    register_service(&env, &this);
}

/// `TodnetVpnService` hands its established TUN fd to Rust (also
/// registers protect/establish callbacks, cached for later threads).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetVpnService_nativeProvideTunFd(
    env: jni::JNIEnv,
    this: jni::objects::JObject,
    fd: jni::sys::jint,
) {
    register_service(&env, &this);
    tod_net::tun::provide_tun_fd(fd);
}

/// System revoked the VPN: drop any parked fd so Rust stops treating the
/// tunnel as live (the forwarder sees EOF on its next read).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetVpnService_nativeTunnelRevoked(
    _env: jni::JNIEnv,
    _this: jni::objects::JObject,
) {
    tod_core::log::warn_at(
        tod_core::log::Layer::Platform,
        "android: VpnService revoked the tunnel",
    );
    tod_net::tun::clear_tun_fd();
}

/// Starts the control server and returns its loopback port (or -1).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_MainActivity_nativeStart(
    mut env: jni::JNIEnv,
    this: jni::objects::JObject,
) -> jni::sys::jint {
    use tod_core::log::Layer;

    // Idempotent: an activity recreation must not spawn a second runtime
    // and orphan the first (its server would keep the old port bound).
    if let Some(port) = *PORT.lock().unwrap_or_else(|e| e.into_inner()) {
        return port;
    }
    // Cache the VM now so later Rust threads can attach for JNI callbacks
    // (protect/establish) even before the service registers its hooks.
    if let Ok(vm) = env.get_java_vm() {
        VM_PTR.store(
            vm.get_java_vm_pointer(),
            std::sync::atomic::Ordering::SeqCst,
        );
    }
    // ndk-context globals for tod-api's open-url helper (external links).
    // Promote `this` to a GlobalRef: local JNI refs die as soon as
    // `nativeStart` returns.
    if let Ok(global) = env.new_global_ref(&this) {
        let raw_activity = global.as_raw() as *mut std::ffi::c_void;
        *ACTIVITY_REF.lock().unwrap_or_else(|e| e.into_inner()) = Some(global);
        tod_api::server::init_android_context(
            VM_PTR.load(std::sync::atomic::Ordering::SeqCst) as *mut std::ffi::c_void,
            raw_activity,
        );
    }

    // First, before anything that can fail: with panic="abort" a panic in
    // settings/store setup would otherwise kill the activity with no
    // diagnostic anywhere.
    tod_core::log::install_panic_hook();

    // Store settings/accounts under the app's private files dir, not the
    // cache (which the system may evict).
    if let Some(dir) = app_files_dir(&mut env, &this) {
        tod_core::appdir::set_dir(dir);
    }

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            tod_core::log::error_at(
                Layer::Platform,
                format!("could not create the tokio runtime: {e}"),
            );
            eprintln!("could not create the tokio runtime: {e}");
            return -1;
        }
    };

    let started = rt.block_on(async {
        let settings = match tod_core::settings::Store::new() {
            Ok(s) => Arc::new(s),
            Err(e) => {
                tod_core::log::error_at(Layer::Platform, format!("could not open settings: {e}"));
                eprintln!("could not open settings: {e}");
                return None;
            }
        };
        tod_core::log::set_verbose(settings.get().verbose_logs);
        let app_log = tod_core::appdir::path("app.log");
        if settings.get().save_logs_to_file {
            if let Err(e) = tod_core::log::enable_file_logging(&app_log.to_string_lossy()) {
                tod_core::log::error_at(
                    Layer::Platform,
                    format!("could not open the application log: {e}"),
                );
            }
        }
        tod_core::log::info_at(
            Layer::Platform,
            format!("Android control host starting (pid {})", std::process::id()),
        );
        let engine = tod_net::engine::Engine::new();
        let hooks = tod_api::server::HostHooks::default();
        let state = tod_api::server::new_state(
            engine.clone(),
            settings,
            env!("CARGO_PKG_VERSION").to_string(),
            "android".to_string(),
            hooks,
        );
        let (addr, handle) = match tod_api::server::serve(state.clone(), 0).await {
            Ok(v) => v,
            Err(e) => {
                tod_core::log::error_at(
                    Layer::Platform,
                    format!("could not start the control server: {e}"),
                );
                eprintln!("could not start the control server: {e}");
                return None;
            }
        };
        // Honour "connect on launch" on Android too, like the desktop shell.
        tod_api::server::maybe_auto_connect(&state).await;
        tod_core::log::info_at(
            Layer::Platform,
            format!("android control server on http://{addr}/?native=1"),
        );
        Some((engine, handle, addr))
    });

    let Some((engine, handle, addr)) = started else {
        return -1;
    };
    let port = addr.port();
    *PORT.lock().unwrap_or_else(|e| e.into_inner()) = Some(port as i32);
    *ENGINE.lock().unwrap_or_else(|e| e.into_inner()) = Some(engine);
    *SERVER.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    *RUNTIME.lock().unwrap_or_else(|e| e.into_inner()) = Some(rt);
    // The runtime's worker threads keep the server tasks alive while the
    // Runtime sits in the static; park one keeper thread (once, ever) so
    // nothing drops it early.
    static KEEPER: std::sync::Once = std::sync::Once::new();
    KEEPER.call_once(|| {
        std::thread::spawn(|| loop {
            std::thread::park();
        });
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
    *PORT.lock().unwrap_or_else(|e| e.into_inner()) = None;
    // Release the service global ref and callbacks: a destroyed service
    // must not be callable through stale hooks.
    let _ = SERVICE.lock().unwrap_or_else(|e| e.into_inner()).take();
    tod_net::process_bypass::set_protect_hook(None);
    tod_net::tun::set_tun_establish_hook(None);
    tod_net::tun::clear_tun_fd();
    let engine = ENGINE.lock().unwrap_or_else(|e| e.into_inner()).take();
    let server = SERVER.lock().unwrap_or_else(|e| e.into_inner()).take();
    let rt = RUNTIME.lock().unwrap_or_else(|e| e.into_inner()).take();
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
