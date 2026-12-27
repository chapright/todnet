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
//! System-wide TUN comes from `TodnetVpnService` (Java): Rust asks it to
//! establish the TUN fd through the registered establish hook, and it
//! serves as the target for `VpnService.protect` calls (edge sockets and
//! per-app-bypass direct dials must egress physically, not loop into the
//! TUN).

#[cfg(target_os = "android")]
use std::sync::Arc;

#[cfg(target_os = "android")]
static LIFECYCLE: std::sync::Mutex<()> = std::sync::Mutex::new(());
#[cfg(target_os = "android")]
static API_TOKEN: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);
#[cfg(target_os = "android")]
static RUNTIME: std::sync::Mutex<Option<tokio::runtime::Runtime>> = std::sync::Mutex::new(None);
#[cfg(target_os = "android")]
static ENGINE: std::sync::Mutex<Option<Arc<tod_net::engine::Engine>>> = std::sync::Mutex::new(None);
#[cfg(target_os = "android")]
static APP_STATE: std::sync::Mutex<Option<Arc<tod_api::server::AppState>>> =
    std::sync::Mutex::new(None);
#[cfg(target_os = "android")]
static SERVER: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>> = std::sync::Mutex::new(None);
#[cfg(target_os = "android")]
static PORT: std::sync::Mutex<Option<i32>> = std::sync::Mutex::new(None);
/// CQ-A-05: last Quick Settings tile toggle failure, surfaced through
/// `nativeConnectionState` as the error code for a short window so an
/// async `connect_default` refusal (not signed in, no location, network)
/// is visible on the tile instead of looking like a no-op.
#[cfg(target_os = "android")]
static TILE_ERROR: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
#[cfg(target_os = "android")]
const TILE_ERROR_TTL: std::time::Duration = std::time::Duration::from_secs(60);
/// CQ-A-14(b): the service GlobalRef sits behind an Arc so call sites can
/// clone it under the lock and drop the lock BEFORE the (potentially slow,
/// binder-backed) Java call — a stalled protect() must not block
/// register/unregister on the service main thread.
#[cfg(target_os = "android")]
static SERVICE: std::sync::Mutex<Option<Arc<jni::objects::GlobalRef>>> =
    std::sync::Mutex::new(None);

/// Clone the registered service ref (lock released on return).
#[cfg(target_os = "android")]
fn service_ref() -> Option<Arc<jni::objects::GlobalRef>> {
    SERVICE.lock().unwrap_or_else(|e| e.into_inner()).clone()
}
#[cfg(target_os = "android")]
static APP_CONTEXT_REF: std::sync::Mutex<Option<jni::objects::GlobalRef>> =
    std::sync::Mutex::new(None);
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
fn clear_jni_exception(env: &mut jni::JNIEnv, ctx: &str) {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
        tod_core::log::warn_at(
            tod_core::log::Layer::Platform,
            format!("android JNI exception cleared during {ctx}"),
        );
    }
}

/// Resolve (once) and cache a JNI method ID for the service object.
/// Method IDs are stable for the class's lifetime in this process.
/// CQ-A-14(a): slot locks recover via into_inner(), so a poisoned slot
/// keeps serving its cached ID instead of silently re-resolving forever.
#[cfg(target_os = "android")]
fn cached_method_id(
    env: &mut jni::JNIEnv,
    obj: &jni::objects::JObject,
    name: &str,
    sig: &str,
    slot: &std::sync::Mutex<Option<jni::objects::JMethodID>>,
) -> Option<jni::objects::JMethodID> {
    if let Some(id) = *slot.lock().unwrap_or_else(|e| e.into_inner()) {
        return Some(id);
    }
    // CQ-A-08: every JNI failure clears its pending exception before
    // returning to Rust (a pooled worker thread must never carry one).
    let class = match env.get_object_class(obj) {
        Ok(c) => c,
        Err(e) => {
            clear_jni_exception(env, "cached_method_id get_object_class");
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                format!("android get_object_class failed for {name}: {e}"),
            );
            return None;
        }
    };
    let id = match env.get_method_id(class, name, sig) {
        Ok(id) => id,
        Err(e) => {
            clear_jni_exception(env, "cached_method_id get_method_id");
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                format!("android get_method_id failed for {name} {sig}: {e}"),
            );
            return None;
        }
    };
    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(id);
    Some(id)
}

#[cfg(target_os = "android")]
fn call_service_protect(fd: std::os::unix::io::RawFd) -> bool {
    use jni::signature::{Primitive, ReturnType};
    static PROTECT_METHOD: std::sync::Mutex<Option<jni::objects::JMethodID>> =
        std::sync::Mutex::new(None);
    with_service_env(|env| {
        let service = service_ref()?;
        let method_id = cached_method_id(
            env,
            service.as_obj(),
            "protectSocket",
            "(I)Z",
            &PROTECT_METHOD,
        )?;
        let result = unsafe {
            env.call_method_unchecked(
                service.as_obj(),
                method_id,
                ReturnType::Primitive(Primitive::Boolean),
                &[jni::objects::JValue::Int(fd).as_jni()],
            )
        }
        .and_then(|v| v.z());
        match result {
            Ok(v) => Some(v),
            Err(e) => {
                clear_jni_exception(env, "protectSocket");
                tod_core::log::warn_at(
                    tod_core::log::Layer::Platform,
                    format!("android protectSocket({fd}) failed: {e}"),
                );
                None
            }
        }
    })
    .unwrap_or(false)
}

#[cfg(target_os = "android")]
fn call_service_establish() -> Option<std::os::unix::io::RawFd> {
    use jni::signature::{Primitive, ReturnType};
    static ESTABLISH_METHOD: std::sync::Mutex<Option<jni::objects::JMethodID>> =
        std::sync::Mutex::new(None);
    with_service_env(|env| {
        let service = service_ref()?;
        let method_id = cached_method_id(
            env,
            service.as_obj(),
            "establishTunnel",
            "()I",
            &ESTABLISH_METHOD,
        )?;
        let result = unsafe {
            env.call_method_unchecked(
                service.as_obj(),
                method_id,
                ReturnType::Primitive(Primitive::Int),
                &[],
            )
        }
        .and_then(|v| v.i());
        match result {
            Ok(fd) => (fd >= 0).then_some(fd),
            Err(e) => {
                clear_jni_exception(env, "establishTunnel");
                tod_core::log::warn_at(
                    tod_core::log::Layer::Platform,
                    format!("android establishTunnel failed: {e}"),
                );
                None
            }
        }
    })
}

/// Android Keystore encrypt/decrypt via TodnetVpnService Java methods
/// (`([B)[B`). Returns None on any failure; `protect()` then fails
/// closed. SEC-A-03: when no service instance exists yet (Activity-first
/// boot), fall back to the static Java methods so accounts load/save
/// with Keystore crypto from the very first boot.
#[cfg(target_os = "android")]
fn call_service_secret(encrypt: bool, data: &[u8]) -> Option<Vec<u8>> {
    with_service_env(|env| {
        let service = service_ref();
        let what = if encrypt {
            "secretEncrypt"
        } else {
            "secretDecrypt"
        };
        // CQ-A-08: isolate the fallible JNI sequence; on any failure clear
        // the pending Java exception before this pooled Rust thread returns.
        let result = (|| -> Option<Vec<u8>> {
            let input = env.new_byte_array(data.len() as i32).ok()?;
            // SAFETY: jbyte is i8; same length, same bytes.
            let data_i8 =
                unsafe { std::slice::from_raw_parts(data.as_ptr() as *const i8, data.len()) };
            env.set_byte_array_region(&input, 0, data_i8).ok()?;
            let result = match service.as_ref() {
                Some(service) => env.call_method(
                    service.as_obj(),
                    what,
                    "([B)[B",
                    &[jni::objects::JValue::Object(&input)],
                ),
                None => env.call_static_method(
                    "org/todnet/rust/TodnetVpnService",
                    format!("{what}Static"),
                    "([B)[B",
                    &[jni::objects::JValue::Object(&input)],
                ),
            };
            let result = result.ok()?.l().ok()?;
            if result.is_null() {
                return None;
            }
            let array = jni::objects::JByteArray::from(result);
            let len = env.get_array_length(&array).ok()? as usize;
            let mut out_i8 = vec![0i8; len];
            env.get_byte_array_region(&array, 0, &mut out_i8).ok()?;
            // SAFETY: jbyte is i8; same length, same bytes.
            let out = unsafe {
                std::slice::from_raw_parts(out_i8.as_ptr() as *const u8, out_i8.len()).to_vec()
            };
            Some(out)
        })();
        if result.is_none() {
            let had_exception = env.exception_check().unwrap_or(false);
            clear_jni_exception(env, what);
            if !had_exception {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Platform,
                    format!("android {what} returned no result"),
                );
            }
        }
        result
    })
}

/// REL-A-06: tell the Java service the tunnel fd is gone (Rust owns it
/// after detachFd, so Java's tunnelActive mirror otherwise never clears).
#[cfg(target_os = "android")]
fn call_service_tunnel_closed() {
    with_service_env(|env| {
        let service = service_ref()?;
        let result = env.call_method(service.as_obj(), "onTunnelClosed", "()V", &[]);
        if let Err(e) = result {
            clear_jni_exception(env, "onTunnelClosed");
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                format!("android onTunnelClosed callback failed: {e}"),
            );
        }
        Some(())
    });
}

/// PLT-A-09: tell the Java service a connect attempt started so it can
/// promote to foreground immediately (pre-tunnel window protection).
#[cfg(target_os = "android")]
fn call_service_connecting() {
    with_service_env(|env| {
        let service = service_ref()?;
        let result = env.call_method(service.as_obj(), "promoteConnecting", "()V", &[]);
        if let Err(e) = result {
            clear_jni_exception(env, "promoteConnecting");
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                format!("android promoteConnecting callback failed: {e}"),
            );
        }
        Some(())
    });
}

/// Registers the service instance for protect/establish JNI callbacks.
/// Called from `TodnetVpnService.onCreate` — no tunnel is established by
/// registering; that happens only on a TUN connect.
#[cfg(target_os = "android")]
fn register_service(env: &mut jni::JNIEnv, this: &jni::objects::JObject) {
    match env.get_java_vm() {
        Ok(vm) => VM_PTR.store(
            vm.get_java_vm_pointer(),
            std::sync::atomic::Ordering::SeqCst,
        ),
        Err(e) => {
            clear_jni_exception(env, "register_service get_java_vm");
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                format!("android register_service get_java_vm failed: {e}"),
            );
        }
    }
    match env.new_global_ref(this) {
        Ok(global) => {
            *SERVICE.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(global));
        }
        Err(e) => {
            clear_jni_exception(env, "register_service new_global_ref");
            tod_core::log::error_at(
                tod_core::log::Layer::Platform,
                format!("android could not register VpnService instance: {e}"),
            );
        }
    }
    tod_net::process_bypass::set_protect_hook(Some(Arc::new(call_service_protect)));
    tod_net::tun::set_tun_establish_hook(Some(Arc::new(call_service_establish)));
    tod_net::tun::set_tunnel_closed_hook(Some(Arc::new(call_service_tunnel_closed)));
    tod_net::tun::set_connecting_hook(Some(Arc::new(call_service_connecting)));
    tod_core::secrets::set_android_crypto_hooks(Some(tod_core::secrets::AndroidCryptoHooks {
        encrypt: Arc::new(|data| call_service_secret(true, data)),
        decrypt: Arc::new(|data| call_service_secret(false, data)),
    }));
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetVpnService_nativeRegisterService(
    mut env: jni::JNIEnv,
    this: jni::objects::JObject,
) {
    register_service(&mut env, &this);
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetVpnService_nativeUnregisterService(
    _env: jni::JNIEnv,
    _this: jni::objects::JObject,
) {
    let _ = SERVICE.lock().unwrap_or_else(|e| e.into_inner()).take();
    tod_net::process_bypass::set_protect_hook(None);
    tod_net::tun::set_tun_establish_hook(None);
    tod_net::tun::set_tunnel_closed_hook(None);
    tod_net::tun::set_connecting_hook(None);
    tod_net::tun::clear_tun_fd();
    tod_core::secrets::set_android_crypto_hooks(None);
    // If a TUN tunnel is still active, the engine must not keep reporting
    // Connected over a dead adapter.
    let engine = ENGINE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let rt = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
    if let (Some(engine), Some(rt)) = (engine, rt.as_ref()) {
        if engine.is_tun_active() {
            rt.spawn(async move {
                engine.tunnel_lost("VPN service destroyed").await;
            });
        }
    }
}

/// Underlying network changed (e.g. Wi-Fi <-> cellular handover): trigger
/// an immediate liveness probe on the live edge session instead of waiting
/// for the idle ping timer.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetVpnService_nativeNetworkChanged(
    _env: jni::JNIEnv,
    _this: jni::objects::JObject,
) {
    if let Some(engine) = ENGINE.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        engine.set_network_available(true);
    }
}

/// Default network lost (airplane mode / outage): pause session rebuilds
/// instead of burning their budget against a dead network.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetVpnService_nativeNetworkLost(
    _env: jni::JNIEnv,
    _this: jni::objects::JObject,
) {
    if let Some(engine) = ENGINE.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        engine.set_network_available(false);
    }
}

/// System revoked the VPN: drop any parked fd AND transition the engine out
/// of `Connected` so the UI and notification never lie about protection.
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
    let engine = ENGINE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let rt = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
    if let (Some(engine), Some(rt)) = (engine, rt.as_ref()) {
        rt.spawn(async move {
            engine
                .tunnel_revoked_by_os("VPN permission revoked by system")
                .await;
        });
    }
}

#[cfg(target_os = "android")]
fn api_token_string() -> String {
    API_TOKEN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

/// Returns the current control-API token so MainActivity can authenticate
/// `GET /` (via `X-Todnet-Boot`) and `/api/status` without reading disk.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_MainActivity_nativeApiToken(
    mut env: jni::JNIEnv,
    _this: jni::objects::JObject,
) -> jni::sys::jstring {
    match env.new_string(api_token_string()) {
        Ok(s) => s.into_raw(),
        Err(e) => {
            clear_jni_exception(&mut env, "nativeApiToken");
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                format!("android nativeApiToken failed: {e}"),
            );
            std::ptr::null_mut()
        }
    }
}

/// Same token for TodnetVpnService's own status poller (service-owned
/// notifications; the Activity may not exist when Always-On boots it).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetVpnService_nativeApiToken(
    mut env: jni::JNIEnv,
    _this: jni::objects::JObject,
) -> jni::sys::jstring {
    match env.new_string(api_token_string()) {
        Ok(s) => s.into_raw(),
        Err(e) => {
            clear_jni_exception(&mut env, "nativeApiToken");
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                format!("android nativeApiToken failed: {e}"),
            );
            std::ptr::null_mut()
        }
    }
}

/// REL-A-06: current control-server port WITHOUT booting (-1 when the
/// runtime is stopped). The service poller uses this so it cannot
/// resurrect a stopped runtime every 5 s; boot stays with
/// onStartCommand/Activity/tile entry points.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetVpnService_nativeCurrentPort(
    _env: jni::JNIEnv,
    _this: jni::objects::JObject,
) -> jni::sys::jint {
    (*PORT.lock().unwrap_or_else(|e| e.into_inner())).unwrap_or(-1)
}

/// REL-A-08: configured per-app bypass entries (";"-joined) for the
/// Java Builder's addDisallowedApplication exclusion. Entries are
/// package names on Android; anything else is skipped Java-side.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetVpnService_nativeBypassPackages(
    mut env: jni::JNIEnv,
    _this: jni::objects::JObject,
) -> jni::sys::jstring {
    let state = APP_STATE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let joined = state
        .map(|s| s.settings.get().bypass_processes.join(";"))
        .unwrap_or_default();
    match env.new_string(joined) {
        Ok(s) => s.into_raw(),
        Err(e) => {
            clear_jni_exception(&mut env, "nativeBypassPackages");
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                format!("android nativeBypassPackages failed: {e}"),
            );
            std::ptr::null_mut()
        }
    }
}

/// Quick Settings tile: boot the runtime+engine headlessly (same
/// idempotent path as Always-On service start).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetTileService_nativeEnsureStarted(
    env: jni::JNIEnv,
    this: jni::objects::JObject,
) -> jni::sys::jint {
    Java_org_todnet_rust_MainActivity_nativeStart(env, this)
}

/// Quick Settings tile state (CQ-A-05):
/// -1 runtime/engine not booted, 0 disconnected, 1 connecting/disconnecting,
/// 2 connected, 3 kill-switch blocked, 4 error (engine Error state or a
/// recent tile connect failure). Mirrored by the NATIVE_* constants in
/// TodnetTileService.java — keep both sides in sync.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetTileService_nativeConnectionState(
    _env: jni::JNIEnv,
    _this: jni::objects::JObject,
) -> jni::sys::jint {
    let engine = ENGINE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let Some(engine) = engine else {
        return -1;
    };
    let status = engine.status();
    if status.blocked {
        3
    } else {
        match status.state {
            tod_core::ConnState::Connected => {
                *TILE_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = None;
                2
            }
            tod_core::ConnState::Connecting | tod_core::ConnState::Disconnecting => {
                *TILE_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = None;
                1
            }
            tod_core::ConnState::Error => 4,
            tod_core::ConnState::Disconnected => {
                let mut guard = TILE_ERROR.lock().unwrap_or_else(|e| e.into_inner());
                match *guard {
                    Some(at) if at.elapsed() <= TILE_ERROR_TTL => 4,
                    Some(_) => {
                        *guard = None;
                        0
                    }
                    None => 0,
                }
            }
        }
    }
}

/// Current connected country name for the Quick Settings tile subtitle.
/// Returns an empty string when not connected or when the location is an
/// alias/placeholder (e.g. "Recomended Location").
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetTileService_nativeConnectedCountry(
    env: jni::JNIEnv,
    _this: jni::objects::JObject,
) -> jni::sys::jstring {
    let country = ENGINE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|e| {
            let st = e.status();
            if st.state != tod_core::ConnState::Connected {
                return None;
            }
            let name = st.location?.country_name;
            let lower = name.trim().to_ascii_lowercase();
            if lower.is_empty() || lower.contains("recomended") || lower.contains("recommended") {
                None
            } else {
                Some(name.trim().to_string())
            }
        })
        .unwrap_or_default();
    env.new_string(country)
        .map(|s| s.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// True when an account is currently signed in (so a tile tap knows whether
/// to connect directly or open MainActivity for sign-in).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetTileService_nativeIsSignedIn(
    _env: jni::JNIEnv,
    _this: jni::objects::JObject,
) -> jni::sys::jboolean {
    let signed_in = APP_STATE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|s| s.is_signed_in());
    u8::from(signed_in)
}

/// Disconnect from the notification action (idempotent).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetVpnService_nativeDisconnect(
    _env: jni::JNIEnv,
    _this: jni::objects::JObject,
) {
    let engine = ENGINE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let rt_guard = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
    if let (Some(engine), Some(rt)) = (engine, rt_guard.as_ref()) {
        rt.handle().clone().spawn(async move {
            engine.disconnect().await;
        });
    }
}

/// Quick Settings tile tap: toggle the tunnel via the stored AppState.
/// Returns 0 when the action was accepted, -1 when the runtime/engine is
/// not ready (CQ-A-05: never report success for a no-op).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetTileService_nativeToggleConnection(
    _env: jni::JNIEnv,
    _this: jni::objects::JObject,
) -> jni::sys::jint {
    *TILE_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let engine = ENGINE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let state = APP_STATE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let rt_guard = RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
    let (Some(engine), Some(state), Some(rt)) = (engine, state, rt_guard.as_ref()) else {
        return -1;
    };
    rt.handle().clone().spawn(async move {
        let status = engine.status();
        if status.blocked || status.state == tod_core::ConnState::Connected {
            engine.disconnect().await;
        } else if status.state == tod_core::ConnState::Connecting {
            engine.cancel().await;
        } else if let Err(e) = tod_api::server::connect_default(&state).await {
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                format!("tile connect failed: {e}"),
            );
            *TILE_ERROR.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
        }
    });
    0
}

/// True when the engine owns an active, connecting, or kill-switch-blocked
/// tunnel so `MainActivity.onDestroy()` never tears it down on swipe-away.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_MainActivity_nativeShouldKeepAlive(
    _env: jni::JNIEnv,
    _this: jni::objects::JObject,
) -> jni::sys::jboolean {
    let keep = ENGINE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|e| {
            let st = e.status();
            st.blocked
                || matches!(
                    st.state,
                    tod_core::types::ConnState::Connected | tod_core::types::ConnState::Connecting
                )
        });
    if keep {
        1
    } else {
        0
    }
}

/// Always-On VPN entry: the system can (re)start TodnetVpnService without
/// MainActivity ever running. The Rust runtime/engine boot is the same
/// idempotent path nativeStart uses (it returns the existing port when
/// already booted), so the service simply delegates here.
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_TodnetVpnService_nativeEnsureStarted(
    env: jni::JNIEnv,
    this: jni::objects::JObject,
) -> jni::sys::jint {
    Java_org_todnet_rust_MainActivity_nativeStart(env, this)
}

/// Starts the control server and returns its loopback port (or -1).
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_org_todnet_rust_MainActivity_nativeStart(
    mut env: jni::JNIEnv,
    this: jni::objects::JObject,
) -> jni::sys::jint {
    use tod_core::log::Layer;

    // CQ-A-01: diagnostics first — with panic="abort" a panic anywhere in
    // startup (context init, disk loads) must leave a log line, so the
    // hook goes before every other fallible step, not midway through.
    tod_core::log::install_panic_hook();

    // SEC-A-03: register Keystore crypto before any account load/save in
    // this boot (the service instance may not exist yet on the
    // Activity-first path; call_service_secret falls back to statics).
    tod_core::secrets::set_android_crypto_hooks(Some(tod_core::secrets::AndroidCryptoHooks {
        encrypt: Arc::new(|data| call_service_secret(true, data)),
        decrypt: Arc::new(|data| call_service_secret(false, data)),
    }));

    let _lifecycle = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
    // Idempotent: an activity recreation must not spawn a second runtime
    // and orphan the first (its server would keep the old port bound).
    if let Some(port) = *PORT.lock().unwrap_or_else(|e| e.into_inner()) {
        return port;
    }
    // Cache the VM now so later Rust threads can attach for JNI callbacks
    // (protect/establish) even before the service registers its hooks.
    match env.get_java_vm() {
        Ok(vm) => VM_PTR.store(
            vm.get_java_vm_pointer(),
            std::sync::atomic::Ordering::SeqCst,
        ),
        Err(e) => {
            clear_jni_exception(&mut env, "get_java_vm");
            tod_core::log::warn_at(
                Layer::Platform,
                format!("android could not cache JavaVM: {e}"),
            );
        }
    }
    // ndk-context globals for tod-api's open-url helper (external links).
    // CQ-A-03: promote ApplicationContext (process-lifetime safe) into
    // APP_CONTEXT_REF **exactly once**. Replacing the stored GlobalRef on a
    // stop/start cycle would delete the old global while ndk-context (a
    // `Once`) still points at its raw handle — a dangling, possibly reused
    // jobject. If the ApplicationContext cannot be obtained, skip context
    // init entirely (tod-api then errors cleanly on open-url): never fall
    // back to promoting the Activity, which would pin it for the process.
    {
        let mut slot = APP_CONTEXT_REF.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            match env
                .call_method(
                    &this,
                    "getApplicationContext",
                    "()Landroid/content/Context;",
                    &[],
                )
                .and_then(|v| v.l())
            {
                Ok(ctx_obj) => match env.new_global_ref(&ctx_obj) {
                    Ok(global) => {
                        let raw_ctx = global.as_raw() as *mut std::ffi::c_void;
                        *slot = Some(global);
                        drop(slot);
                        // SAFETY: VM_PTR is the process JavaVM; raw_ctx is
                        // the GlobalRef stored in APP_CONTEXT_REF above,
                        // assigned once and kept for the process lifetime.
                        unsafe {
                            tod_api::server::init_android_context(
                                VM_PTR.load(std::sync::atomic::Ordering::SeqCst)
                                    as *mut std::ffi::c_void,
                                raw_ctx,
                            );
                        }
                    }
                    Err(e) => {
                        clear_jni_exception(&mut env, "new_global_ref application context");
                        tod_core::log::error_at(
                            Layer::Platform,
                            format!("could not promote application context for open-url: {e}"),
                        );
                    }
                },
                Err(e) => {
                    clear_jni_exception(&mut env, "getApplicationContext");
                    tod_core::log::error_at(
                        Layer::Platform,
                        format!(
                            "could not obtain application context; external links disabled until restart: {e}"
                        ),
                    );
                }
            }
        }
    }

    // (panic hook already installed at entry — CQ-A-01.)

    // Store settings/accounts under the app's private files dir, not the
    // cache (which the system may evict). CQ-A-08: fail the boot loudly
    // instead of silently falling back to temp_dir()/todnet (ephemeral
    // storage would look like "sign-in lost every restart").
    match app_files_dir(&mut env, &this) {
        Ok(dir) => tod_core::appdir::set_dir(dir),
        Err(e) => {
            clear_jni_exception(&mut env, "app_files_dir");
            tod_core::log::error_at(
                Layer::Platform,
                format!("could not resolve persistent app files dir: {e}"),
            );
            eprintln!("could not resolve persistent app files dir: {e}");
            return -1;
        }
    }

    // Cap worker threads: the default spawns one per core (8+ on phones)
    // plus the blocking pool and TUN reader thread — pure battery/thread
    // overhead for this workload. Two workers are plenty alongside them.
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        // RES-A-06: cap the blocking pool so bursty establish/protect calls
        // cannot leave hundreds of parked threads behind on a phone.
        .max_blocking_threads(16)
        .thread_name("todnet-rt")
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

    // Check VPN consent before honoring auto-connect on Android so we do
    // not burn 6 s waiting on an unstarted VpnService and show a confusing
    // generic error.
    let vpn_prepared = env
        .call_static_method(
            "android/net/VpnService",
            "prepare",
            "(Landroid/content/Context;)Landroid/content/Intent;",
            &[(&this).into()],
        )
        .and_then(|v| v.l())
        .map(|obj| obj.is_null())
        .unwrap_or_else(|_| {
            clear_jni_exception(&mut env, "VpnService.prepare");
            false
        });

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
        let api_token = tod_api::server::api_token(&state);
        // Honour "connect on launch" on Android only when VPN permission is
        // already granted (or proxy mode is configured). REL-A-01: a
        // persisted intended-connected marker (set at publication, cleared
        // only on explicit disconnect/revoke) reconnects regardless of the
        // auto-connect preference — that is what survives process death.
        let cfg = state.settings.get();
        if !cfg.tun_mode || vpn_prepared {
            if let Some(marker_kill) = tod_net::engine::intended_marker() {
                tod_core::log::info_at(
                    Layer::Platform,
                    format!(
                        "intended-connected marker present (kill_switch={marker_kill}); reconnecting"
                    ),
                );
                let st = state.clone();
                tokio::spawn(async move {
                    if let Err(e) = tod_api::server::connect_default(&st).await {
                        tod_core::log::warn_at(
                            Layer::Platform,
                            format!("intended reconnect failed: {e}"),
                        );
                    }
                });
            } else {
                tod_api::server::maybe_auto_connect(&state).await;
            }
        } else {
            tod_core::log::info_at(
                Layer::Platform,
                "deferring auto-connect until Android VPN permission is granted",
            );
        }
        tod_core::log::info_at(
            Layer::Platform,
            format!("android control server on http://{addr}/?native=1"),
        );
        Some((engine, handle, addr, api_token, state))
    });

    let Some((engine, handle, addr, api_token, state)) = started else {
        return -1;
    };
    let port = addr.port();
    *API_TOKEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(api_token);
    *PORT.lock().unwrap_or_else(|e| e.into_inner()) = Some(port as i32);
    *ENGINE.lock().unwrap_or_else(|e| e.into_inner()) = Some(engine);
    *APP_STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(state);
    *SERVER.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    *RUNTIME.lock().unwrap_or_else(|e| e.into_inner()) = Some(rt);
    // No keeper thread: the Runtime lives in the RUNTIME static and its
    // worker threads keep server tasks alive until nativeStop drops it.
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
    let _lifecycle = LIFECYCLE.lock().unwrap_or_else(|e| e.into_inner());
    // Re-check keep-alive under the lock: a Connect racing this destroy
    // (between Java's check and here) must not be torn down by it.
    {
        let engine = ENGINE.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(engine) = engine {
            let status = engine.status();
            if status.blocked
                || matches!(
                    status.state,
                    tod_core::ConnState::Connected | tod_core::ConnState::Connecting
                )
                || engine.is_tun_active()
            {
                tod_core::log::info_at(
                    tod_core::log::Layer::Platform,
                    "nativeStop skipped: tunnel became active concurrently",
                );
                return;
            }
        }
    }
    *API_TOKEN.lock().unwrap_or_else(|e| e.into_inner()) = None;
    *PORT.lock().unwrap_or_else(|e| e.into_inner()) = None;
    // Release the service global ref and callbacks: a destroyed service
    // must not be callable through stale hooks.
    let _ = SERVICE.lock().unwrap_or_else(|e| e.into_inner()).take();
    tod_net::process_bypass::set_protect_hook(None);
    tod_net::tun::set_tun_establish_hook(None);
    tod_net::tun::set_tunnel_closed_hook(None);
    tod_net::tun::set_connecting_hook(None);
    tod_net::tun::clear_tun_fd();
    // SEC-A-03: symmetric crypto-hook clear (re-registered at next boot).
    tod_core::secrets::set_android_crypto_hooks(None);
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
) -> Result<std::path::PathBuf, String> {
    use jni::objects::JString;

    let files = env
        .call_method(activity, "getFilesDir", "()Ljava/io/File;", &[])
        .map_err(|e| format!("getFilesDir failed: {e}"))?
        .l()
        .map_err(|e| format!("getFilesDir wrong return type: {e}"))?;
    if files.is_null() {
        return Err("getFilesDir returned null".to_string());
    }
    let path = env
        .call_method(&files, "getAbsolutePath", "()Ljava/lang/String;", &[])
        .map_err(|e| format!("getAbsolutePath failed: {e}"))?
        .l()
        .map_err(|e| format!("getAbsolutePath wrong return type: {e}"))?;
    if path.is_null() {
        return Err("getAbsolutePath returned null".to_string());
    }
    let path = JString::from(path);
    let s: String = env
        .get_string(&path)
        .map_err(|e| format!("reading files dir string failed: {e}"))?
        .into();
    if s.is_empty() {
        return Err("files dir path is empty".to_string());
    }
    let dir = std::path::PathBuf::from(s).join("todnet");
    std::fs::create_dir_all(&dir).map_err(|e| format!("create_dir_all({}): {e}", dir.display()))?;
    Ok(dir)
}

#[cfg(not(target_os = "android"))]
pub fn lib_loaded() {}
