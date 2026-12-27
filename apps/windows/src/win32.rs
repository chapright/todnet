//! Windows shell: single instance, tray, autostart, window behaviour.
//!
//! The WebView window itself is `tao` + `wry` (WebView2). Title-bar
//! hooks use the `windows` crate, mirroring Go `internal/win`. The frame
//! is gone (the interface draws its own title bar), so the page asks for
//! the system's move and size loops through the `/api/window` hooks.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tao::platform::windows::WindowExtWindows;
use tod_api::server::{AppState, HostHooks, ResizeEdge, WindowAction, WindowReply, WindowRequest};
use tod_core::settings::Store;
use tod_net::engine::Engine;

use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Set once a quit has been requested (API `/api/quit` or tray menu).
static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);
static QUIT_READY: AtomicBool = AtomicBool::new(false);
static SUBCLASS_ENGINE: std::sync::Mutex<Option<Arc<Engine>>> = std::sync::Mutex::new(None);
static SUBCLASS_STATE: std::sync::Mutex<Option<Arc<AppState>>> = std::sync::Mutex::new(None);

/// Registered window messages a second Todnet copy uses to ask this one to
/// show / quit (SEC-W-01: replaces the plaintext api-token file for the
/// GUI-to-GUI single-instance hand-off). Accepted only from a window whose
/// owning process image is this same executable (see
/// `find_existing_todnet_window`).
static SHOW_MSG: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
static QUIT_MSG: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

fn show_msg() -> u32 {
    *SHOW_MSG.get_or_init(|| unsafe {
        windows::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW(windows::core::w!(
            "Todnet.Show.v1"
        ))
    })
}

fn quit_msg() -> u32 {
    *QUIT_MSG.get_or_init(|| unsafe {
        windows::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW(windows::core::w!(
            "Todnet.Quit.v1"
        ))
    })
}

/// PLT-W-13: what an OS-level close (✕ / Alt+F4 / taskbar Close / SC_CLOSE)
/// does. The frameless window has no native caption, so every close path is
/// funnelled through the same decision instead of each hiding implicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseAction {
    HideToTray,
    Quit,
}

fn close_action(close_to_tray: bool) -> CloseAction {
    if close_to_tray {
        CloseAction::HideToTray
    } else {
        CloseAction::Quit
    }
}

const WM_ENDSESSION: u32 = 0x0016;
const WM_POWERBROADCAST: u32 = 0x0218;
const PBT_APMRESUMESUSPEND: usize = 0x0007;
const PBT_APMRESUMEAUTOMATIC: usize = 0x0012;
// PLT-W-09 session/power coverage.
const WM_QUERYENDSESSION: u32 = 0x0011;
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
/// PLT-W-14: DPI changed (window moved to another monitor / scaling
/// changed). tao handles the window itself; we additionally wake the loop
/// so the tray icon is re-sized for the new DPI.
const WM_DPICHANGED: u32 = 0x02E0;
const WTS_CONSOLE_CONNECT: usize = 1;
const WTS_REMOTE_CONNECT: usize = 3;
const WTS_SESSION_LOGON: usize = 5;
const WTS_SESSION_LOCK: usize = 7;
const WTS_SESSION_UNLOCK: usize = 8;

static TASKBAR_CREATED_MSG: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

fn taskbar_created_msg() -> u32 {
    *TASKBAR_CREATED_MSG.get_or_init(|| unsafe {
        windows::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW(windows::core::w!(
            "TaskbarCreated"
        ))
    })
}

/// Event-loop proxy for subclass-posted events (TaskbarCreated).
static SUBCLASS_PROXY: std::sync::Mutex<
    Option<tao::event_loop::EventLoopProxy<NativeWindowEvent>>,
> = std::sync::Mutex::new(None);

unsafe extern "system" fn lifecycle_subclass_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
    _uid: usize,
    _ref_data: usize,
) -> windows::Win32::Foundation::LRESULT {
    // Second-copy hand-off (see SHOW_MSG/QUIT_MSG). ShowWindow here runs on
    // the window's own thread via the subclass, so no cross-thread promise
    // is needed; quit goes through the same hook `/api/quit` uses.
    if show_msg() != 0 && msg == show_msg() {
        unsafe {
            let _ = if IsIconic(hwnd).as_bool() {
                ShowWindow(hwnd, SW_RESTORE)
            } else {
                ShowWindow(hwnd, SW_SHOW)
            };
            let _ = SetForegroundWindow(hwnd);
        }
        return windows::Win32::Foundation::LRESULT(0);
    }
    if quit_msg() != 0 && msg == quit_msg() {
        if let Ok(guard) = SUBCLASS_STATE.lock() {
            if let Some(state) = guard.as_ref() {
                if let Some(f) = state.hooks.on_quit.lock().as_ref() {
                    f();
                }
            }
        }
        return windows::Win32::Foundation::LRESULT(0);
    }
    // PLT-W-09: session-end query and Explorer-restart broadcast.
    if msg == WM_QUERYENDSESSION {
        tod_core::log::info_at(
            tod_core::log::Layer::Platform,
            "session ending (WM_QUERYENDSESSION); reaping will run at WM_ENDSESSION",
        );
        return windows::Win32::Foundation::LRESULT(1);
    }
    // PLT-W-13: explicit SC_CLOSE routing. The frameless window has no
    // caption (no HTMAXBUTTON), but its Alt+Space system menu (UI-54 below)
    // and taskbar commands must take the same path as WM_CLOSE — the
    // CloseRequested handler, which honours the close-to-tray setting —
    // instead of DefSubclassProc destroying the window out from under
    // the tray/tunnel.
    // UI-54 (LP-W-09): Alt+Space shows the native system menu even though
    // the frameless window has no caption to right-click.
    if msg == WM_SYSKEYDOWN
        && wparam.0 == windows::Win32::UI::Input::KeyboardAndMouse::VK_SPACE.0 as usize
    {
        show_system_menu(hwnd);
        return windows::Win32::Foundation::LRESULT(0);
    }
    if msg == WM_SYSCOMMAND && (wparam.0 & 0xfff0) == (SC_CLOSE as usize & 0xfff0) {
        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        return windows::Win32::Foundation::LRESULT(0);
    }
    if taskbar_created_msg() != 0 && msg == taskbar_created_msg() {
        if let Ok(guard) = SUBCLASS_PROXY.lock() {
            if let Some(proxy) = guard.as_ref() {
                let _ = proxy.send_event(NativeWindowEvent::TaskbarCreated);
            }
        }
        return windows::Win32::Foundation::LRESULT(0);
    }
    match msg {
        WM_WTSSESSION_CHANGE => {
            match wparam.0 {
                WTS_CONSOLE_CONNECT | WTS_REMOTE_CONNECT | WTS_SESSION_LOGON
                | WTS_SESSION_UNLOCK => {
                    // Back from lock/switch/logon: the session may be stale.
                    if let Ok(guard) = SUBCLASS_ENGINE.lock() {
                        if let Some(eng) = guard.as_ref() {
                            eng.request_probe();
                        }
                    }
                }
                WTS_SESSION_LOCK => {
                    tod_core::log::info_at(
                        tod_core::log::Layer::Platform,
                        "session locked; tunnel state unchanged",
                    );
                }
                _ => {}
            }
        }
        WM_ENDSESSION if wparam.0 != 0 => {
            // Best-effort synchronous cleanup before Windows terminates us on
            // shutdown or logoff: restore proxy settings and remove any
            // leftover kill-switch blocks so connectivity recovers on boot.
            // PLT-W-09: bound the work — registry restore first (fast),
            // subprocess block-rule recovery only if budget remains;
            // next launch's recovery covers the rest.
            let started = std::time::Instant::now();
            let _ = tod_net::sysproxy::SystemProxy::recover();
            broadcast_settings_change();
            if started.elapsed() < std::time::Duration::from_secs(2) {
                tod_net::tun::netcfg::recover_block_rules();
            } else {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Platform,
                    "session-end budget nearly spent; deferring block-rule recovery to next launch",
                );
            }
        }
        WM_DPICHANGED => {
            // PLT-W-14: wake the loop so tray::poll_events re-sizes the tray
            // icon; falling through to DefSubclassProc lets tao apply the
            // suggested rect to the window itself.
            if let Ok(guard) = SUBCLASS_PROXY.lock() {
                if let Some(proxy) = guard.as_ref() {
                    let _ = proxy.send_event(NativeWindowEvent::TrayWake);
                }
            }
        }
        WM_POWERBROADCAST
            if wparam.0 == PBT_APMRESUMEAUTOMATIC || wparam.0 == PBT_APMRESUMESUSPEND =>
        {
            if let Ok(guard) = SUBCLASS_ENGINE.lock() {
                if let Some(eng) = guard.as_ref() {
                    eng.request_probe();
                }
            }
        }
        _ => {}
    }
    windows::Win32::UI::Shell::DefSubclassProc(hwnd, msg, wparam, lparam)
}

/// The modal move/size loop blocks the event-loop thread, so a quit arriving
/// mid-drag would otherwise be ignored until the mouse is released. This
/// watchdog ends the modal loop by posting WM_CANCELMODE to our own HWND.
fn cancel_mode_on_quit(hwnd: HWND) -> std::sync::mpsc::Sender<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    // HWND wraps a raw pointer and is not Send; carry the handle as isize.
    let raw = hwnd.0 as isize;
    std::thread::spawn(move || loop {
        if QUIT_REQUESTED.load(Ordering::SeqCst) {
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(raw as *mut _)),
                    WM_CANCELMODE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
            return;
        }
        match rx.recv_timeout(std::time::Duration::from_millis(100)) {
            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
    });
    tx
}

/// A native-window command sent from the HTTP worker to Tao's owner thread.
/// Win32's move/size loops must run on the thread that owns the HWND, and
/// the capture release has to happen there as well.
enum NativeWindowEvent {
    Command {
        request: WindowRequest,
        reply: std::sync::mpsc::SyncSender<Result<WindowReply, String>>,
    },
    /// The page has painted its first frame (or the fallbacks fired): the
    /// window was created hidden so the user never sees the empty surface
    /// between creation and the first paint.
    Show,
    Reveal,
    /// A tray menu item was selected (forwarded by muda's event handler).
    TrayMenu(muda::MenuId),
    /// Generic wake-up posted by tray/icon handlers and watchers so the
    /// loop syncs tray state without a fast polling tick.
    TrayWake,
    /// PLT-W-09: Explorer restarted ("TaskbarCreated") — re-assert tray.
    TaskbarCreated,
}

/// Tear the tunnel down, drop the port file and end the process.
///
/// `tao::EventLoop::run` never returns (it calls `process::exit` on
/// `ControlFlow::Exit`), so shutdown has to happen here, on the app's
/// runtime, before the loop is torn down.
/// Wake the event loop as soon as QUIT_READY flips so shutdown stays prompt
/// under ControlFlow::Wait (request_quit sets it asynchronously).
fn wake_on_quit(proxy: tao::event_loop::EventLoopProxy<NativeWindowEvent>) {
    std::thread::spawn(move || {
        while !QUIT_READY.load(Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let _ = proxy.send_event(NativeWindowEvent::TrayWake);
    });
}

pub fn request_quit(engine: &Arc<Engine>, rt: &tokio::runtime::Handle, own_addr: &str) {
    if QUIT_REQUESTED.swap(true, Ordering::SeqCst) {
        return;
    }
    let eng = engine.clone();
    let own_addr = own_addr.to_string();
    // Must run on the app runtime: the proxy tasks live there.
    rt.spawn(async move {
        if tokio::time::timeout(std::time::Duration::from_secs(8), eng.disconnect())
            .await
            .is_err()
        {
            // REL-W-16: the timeout dropped the disconnect future at its
            // await point. Do not exit leaving the system proxy / NRPT /
            // suppressed routes pointing at this dying process until the
            // next launch — run the same idempotent synchronous recovery
            // as the WM_ENDSESSION path right now.
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                "tunnel disconnect timed out while shutting down; running synchronous proxy/DNS recovery before exit",
            );
            let _ = tod_net::sysproxy::SystemProxy::recover();
            broadcast_settings_change();
            tod_net::tun::netcfg::recover_block_rules();
        }
        // Only drop the port file if it still points at *our* listener:
        // another Todnet build may share %APPDATA% and own it now.
        let path = tod_core::appdir::path("port");
        if let Ok(cur) = std::fs::read_to_string(&path) {
            if cur.trim() == own_addr {
                let _ = std::fs::remove_file(&path);
                tod_api::server::remove_api_token_file();
            }
        }
        tod_core::log::info_at(tod_core::log::Layer::Platform, "Todnet exiting");
        QUIT_READY.store(true, Ordering::SeqCst);
    });
}

/// Give the process an explicit AppUserModelID so taskbar grouping, jump
/// lists and notifications attribute to Todnet instead of the host exe.
pub fn set_app_user_model_id() {
    use windows::core::w;
    use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(w!("Todnet.Todnet.1"));
    }
}

pub fn enable_dpi_awareness() {
    unsafe {
        if let Err(e) = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        ) {
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                format!("could not enable per-monitor DPI awareness: {e}"),
            );
        }
    }
}

pub struct InstanceGuard {
    handle: windows::Win32::Foundation::HANDLE,
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

/// REL-W-19: how long an elevated `-wait-instance` copy waits for the
/// single-instance mutex. This wait is the handover rendezvous: the new
/// copy cannot publish its port/token files until it holds the mutex, so
/// the old copy cannot poll for a port-file owner change before exiting —
/// it must simply quit promptly (bounded disconnect, 8 s in `request_quit`)
/// and release the mutex. The wait therefore has to exceed that teardown
/// plus process-exit and slow-start (AV) margin; the previous fixed 2 s
/// sleep in the old copy plus an 8 s wait here could miss each other on a
/// slow machine and bounce the elevated copy off the mutex.
pub const ELEVATED_INSTANCE_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// Wait for the lock, which an elevated restart needs: the old process is
/// still tearing itself down when the new one starts. Mirrors Go's
/// `AcquireSingleInstanceWait`.
pub fn acquire_single_instance_wait(wait: std::time::Duration) -> Option<InstanceGuard> {
    use windows::core::w;
    use windows::Win32::System::Threading::CreateMutexW;
    unsafe {
        let deadline = std::time::Instant::now() + wait;
        loop {
            let r = CreateMutexW(None, false, w!("Local\\Todnet.SingleInstance.9f2c"));
            if r.is_err() {
                tod_core::log::error_at(
                    tod_core::log::Layer::Platform,
                    format!("could not open the single-instance mutex: {r:?}"),
                );
                return None;
            }
            let handle = r.unwrap();
            let code = windows::Win32::Foundation::GetLastError();
            if code.0 != 183 {
                tod_core::log::info_at(
                    tod_core::log::Layer::Platform,
                    "acquired the single-instance lock",
                );
                return Some(InstanceGuard { handle });
            }
            // ERROR_ALREADY_EXISTS: another process holds the lock.
            let _ = windows::Win32::Foundation::CloseHandle(handle);
            if std::time::Instant::now() >= deadline {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Platform,
                    "timed out waiting for the single-instance lock",
                );
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(150));
        }
    }
}

/// Find the running GUI copy's main window by title, and only trust it
/// when the owning process image is this same executable — a lookalike
/// window owned by another program must never receive our show/quit
/// messages. Best effort (SEC-W-01 replaced the token-file hand-off).
fn find_existing_todnet_window() -> Option<HWND> {
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_FORMAT,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let hwnd = FindWindowW(windows::core::PCWSTR::null(), windows::core::w!("Todnet")).ok()?;
        if hwnd.0.is_null() {
            return None;
        }
        let mut pid: u32 = 0;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid as *mut u32));
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            windows::core::PWSTR(buf.as_mut_ptr()),
            &mut size,
        );
        let _ = windows::Win32::Foundation::CloseHandle(handle);
        ok.ok()?;
        let owner = String::from_utf16_lossy(&buf[..size as usize]);
        let mine = std::env::current_exe().ok()?;
        let norm = |p: &str| {
            std::fs::canonicalize(p)
                .map(|c| c.to_string_lossy().to_lowercase())
                .unwrap_or_else(|_| p.to_lowercase())
        };
        if norm(&owner) == norm(&mine.to_string_lossy()) {
            Some(hwnd)
        } else {
            None
        }
    }
}

/// Ask the running GUI copy (if any) to quit via its registered quit
/// window message. Returns true when the message was posted.
pub fn request_quit_via_window() -> bool {
    let Some(hwnd) = find_existing_todnet_window() else {
        return false;
    };
    if quit_msg() == 0 {
        return false;
    }
    unsafe { PostMessageW(Some(hwnd), quit_msg(), WPARAM(0), LPARAM(0)).is_ok() }
}

/// Ask an already-running copy to show its window, when we cannot take the
/// single-instance lock ourselves. Best effort.
pub async fn focus_existing_instance() -> bool {
    // Preferred path (no credential involved): raise the verified GUI
    // window directly. The API fallback below still serves a headless
    // instance, which publishes a token file for its operator.
    if let Some(hwnd) = find_existing_todnet_window() {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(
                std::process::id(),
            );
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(hwnd);
        }
        return true;
    }
    let path = tod_core::appdir::path("port");
    let Ok(data) = std::fs::read_to_string(&path) else {
        return false;
    };
    let addr = data.trim();
    // The port file is same-user writable and corruption must not aim the
    // API token at a third party: only a loopback socket address is ever a
    // legitimate control server.
    match addr.parse::<std::net::SocketAddr>() {
        Ok(parsed) if parsed.ip().is_loopback() => {}
        _ => {
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                "port file does not name a loopback address; ignoring it",
            );
            return false;
        }
    }
    // The control server is loopback-only. Talking to it must not depend on
    // (or be diverted by) whatever system proxy the app has just installed.
    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());
    // A second copy has to prove it is us, not a page that found the port.
    let token = std::fs::read_to_string(tod_core::appdir::path(tod_api::server::API_TOKEN_FILE))
        .unwrap_or_default();
    let token = token.trim().to_string();
    // Ask Windows to let this process raise the existing instance's window:
    // without it, foreground restrictions can leave the shown window behind
    // the current one when the second copy is launched from Explorer.
    unsafe {
        let _ =
            windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(std::process::id());
    }
    let mut request = client.post(format!("http://{addr}/api/show"));
    if !token.is_empty() {
        request = request.header(tod_api::server::API_TOKEN_HEADER, token.clone());
    }
    let result =
        tokio::time::timeout(std::time::Duration::from_secs(2), request.body("{}").send()).await;
    let shown = match result {
        Ok(Ok(response)) => response.status().is_success(),
        Ok(Err(e)) => {
            tod_core::log::debug_at(
                tod_core::log::Layer::Platform,
                format!("could not reach the existing instance: {e}"),
            );
            false
        }
        Err(_) => {
            tod_core::log::debug_at(
                tod_core::log::Layer::Platform,
                "the show request to the existing instance timed out",
            );
            false
        }
    };
    if !shown {
        return false;
    }
    // A stale port file may point at an unrelated service that happens to
    // answer /api/show. Prove the peer is really our control server before
    // claiming another Todnet instance is running.
    let mut state_request = client.get(format!("http://{addr}/api/state"));
    if !token.is_empty() {
        state_request = state_request.header(tod_api::server::API_TOKEN_HEADER, token);
    }
    let valid = tokio::time::timeout(std::time::Duration::from_secs(2), state_request.send())
        .await
        .ok()
        .and_then(|r| r.ok())
        .and_then(|r| r.status().is_success().then_some(()))
        .is_some();
    if !valid {
        tod_core::log::warn_at(
            tod_core::log::Layer::Platform,
            "port/api-token files look stale; not reporting another running instance",
        );
    }
    valid
}

/// SEC-W-04: return true only when `exe` lives under an admin-ACL
/// installation directory (`%ProgramFiles%` or `%ProgramFiles(x86)%`),
/// preventing a same-user implant in a writable folder (e.g. Downloads)
/// from obtaining UAC elevation under Todnet's prompt.
pub fn is_trusted_elevation_path(
    exe: &std::path::Path,
    program_files: Option<&std::path::Path>,
    program_files_x86: Option<&std::path::Path>,
) -> bool {
    let norm = |p: &std::path::Path| p.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
    let exe_norm = norm(exe);
    for base in [program_files, program_files_x86].into_iter().flatten() {
        let mut base_norm = norm(base);
        if !base_norm.ends_with('\\') {
            base_norm.push('\\');
        }
        if base_norm.len() > 1 && exe_norm.starts_with(&base_norm) {
            return true;
        }
    }
    false
}

/// Start another copy of the app through the UAC prompt. Mirrors Go's
/// `RelaunchElevated`: the caller is expected to exit afterwards.
pub fn relaunch_elevated(args: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{w, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let exe = std::env::current_exe().map_err(|e| format!("locating the executable: {e}"))?;
    let pf = std::env::var_os("ProgramFiles").map(std::path::PathBuf::from);
    let pf86 = std::env::var_os("ProgramFiles(x86)").map(std::path::PathBuf::from);
    if !is_trusted_elevation_path(&exe, pf.as_deref(), pf86.as_deref()) {
        tod_core::log::warn_at(
            tod_core::log::Layer::Security,
            format!(
                "refusing UAC elevation from writable location: {}",
                exe.display()
            ),
        );
        return Err(
            "For security, TUN elevation is only allowed when Todnet is installed in Program Files. Run the installer, or use Proxy mode."
                .to_string(),
        );
    }
    // PLT-W-02: pass the launching user's name so the elevated copy can warn
    // if UAC authenticated a different admin account (separate profile/HKCU).
    let expected_user = std::env::var("USERNAME").unwrap_or_default();
    let full_args = if !expected_user.is_empty() && !args.contains("--expected-user=") {
        format!("{args} --expected-user={expected_user}")
    } else {
        args.to_string()
    };
    let exe_w: Vec<u16> = exe
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let args_w: Vec<u16> = std::ffi::OsStr::new(&full_args)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SEC-W-07: ShellExecuteW offers no environment block, so strip the
    // endpoint overrides from our own environment for the relaunch (the
    // elevated child inherits it) and restore them afterwards. The
    // endpoints layer also ignores overrides while elevated (defense in
    // depth for other elevation paths).
    const ENDPOINT_ENV: [&str; 4] = [
        "TODNET_FXA_AUTH_URL",
        "TODNET_FXA_PROFILE_URL",
        "TODNET_GUARDIAN_URL",
        "TODNET_SERVERLIST_URL",
    ];
    let saved_env: Vec<(&str, Option<String>)> = ENDPOINT_ENV
        .iter()
        .map(|name| (*name, std::env::var(name).ok().filter(|v| !v.is_empty())))
        .collect();
    for (name, value) in &saved_env {
        if value.is_some() {
            std::env::remove_var(name);
        }
    }
    let r = unsafe {
        ShellExecuteW(
            None,
            w!("runas"),
            PCWSTR(exe_w.as_ptr()),
            PCWSTR(args_w.as_ptr()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    for (name, value) in saved_env {
        if let Some(v) = value {
            std::env::set_var(name, v);
        }
    }
    // ShellExecute returns a value greater than 32 on success.
    if (r.0 as usize) <= 32 {
        if (r.0 as usize) == 5 {
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                "the administrator prompt was cancelled",
            );
            return Err("the administrator prompt was cancelled".to_string());
        }
        tod_core::log::error_at(
            tod_core::log::Layer::Platform,
            format!("starting the elevated copy failed (code {})", r.0 as usize),
        );
        return Err(format!(
            "starting the elevated copy failed (code {})",
            r.0 as usize
        ));
    }
    tod_core::log::info_at(
        tod_core::log::Layer::Platform,
        "the elevated copy was launched",
    );
    Ok(())
}

/// PLT-W-15: the `pv` predicate shared with the installer gate
/// (Todnet.iss `WebView2VersionOK`): non-empty and not the placeholder.
fn webview2_pv_acceptable(version: &str) -> bool {
    let v = version.trim_end_matches('\0').trim();
    !v.is_empty() && v != "0.0.0.0"
}

/// RES-W-06: cache subdirectories (relative to a WebView2 user-data folder)
/// that are safe to delete from an orphaned legacy profile: they are pure
/// caches the runtime recreates, unlike the profile's own state files.
const LEGACY_PROFILE_CACHE_SUBDIRS: [&str; 11] = [
    "Cache",
    "Code Cache",
    "GPUCache",
    "GrShaderCache",
    "component_crx_cache",
    "ShaderCache",
    "DawnCache",
    "EBWebView\\GrShaderCache",
    "EBWebView\\component_crx_cache",
    "EBWebView\\Default\\Cache",
    "EBWebView\\Default\\Code Cache",
];

/// Total size in bytes of a directory tree, capped at `max_entries` files
/// visited (a runaway walk must never stall startup).
fn dir_total_size_capped(root: &std::path::Path, max_entries: usize) -> u64 {
    let mut total: u64 = 0;
    let mut seen = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > max_entries {
                return total;
            }
            let path = entry.path();
            match entry.metadata() {
                Ok(md) if md.is_dir() => stack.push(path),
                Ok(md) => total = total.saturating_add(md.len()),
                Err(_) => {}
            }
        }
    }
    total
}

/// RES-W-06: delete known-cache subdirs of the legacy Roaming WebView2
/// profile, gated on the active (Local) profile actually being in use
/// (its `EBWebView` marker exists) — never delete from a live profile.
/// Returns bytes freed. No-op when the two paths are the same.
fn cleanup_legacy_webview_profile(active: &std::path::Path, legacy: &std::path::Path) -> u64 {
    if active == legacy || !legacy.exists() {
        return 0;
    }
    if !active.join("EBWebView").exists() {
        tod_core::log::debug_at(
            tod_core::log::Layer::Platform,
            "legacy Roaming WebView2 profile found but the Local profile is not established yet; leaving it alone",
        );
        return 0;
    }
    let mut freed = 0u64;
    for sub in LEGACY_PROFILE_CACHE_SUBDIRS {
        let target = legacy.join(sub);
        if target.exists() {
            freed = freed.saturating_add(dir_total_size_capped(&target, 20_000));
            let _ = std::fs::remove_dir_all(&target);
        }
    }
    freed
}

/// RES-W-06: `--disk-cache-size` browser argument (64 MiB bound on the
/// HTTP cache), appended to any user-supplied additional arguments unless
/// the user already set a cache size themselves.
fn disk_cache_browser_args(existing: Option<String>) -> String {
    const ARG: &str = "--disk-cache-size=67108864";
    match existing {
        Some(v) if v.contains("disk-cache-size") => v,
        Some(v) if v.trim().is_empty() => ARG.to_string(),
        Some(v) => format!("{v} {ARG}"),
        None => ARG.to_string(),
    }
}

/// WebView2 is a runtime dependency, but the installer does not bootstrap it.
/// Detect a missing runtime before building the WebView so the user gets a
/// clear message instead of an app window that never appears.
pub fn webview2_available() -> bool {
    use windows::core::{w, PCWSTR};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE,
        KEY_READ,
    };
    const KEY: windows::core::PCWSTR =
        w!("Software\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}");
    const KEY_WOW64: windows::core::PCWSTR =
        w!("Software\\WOW6432Node\\Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}");
    // EdgeUpdate registers WebView2 in the 32-bit view on many systems, even
    // for 64-bit hosts, so check both paths before declaring it missing.
    for (root, key) in [
        (HKEY_LOCAL_MACHINE, KEY),
        (HKEY_LOCAL_MACHINE, KEY_WOW64),
        (HKEY_CURRENT_USER, KEY),
        (HKEY_CURRENT_USER, KEY_WOW64),
    ] {
        let mut handle = HKEY::default();
        if unsafe { RegOpenKeyExW(root, key, None, KEY_READ, &mut handle) }.is_err() {
            continue;
        }
        // Key existence alone is not enough: a stub/partial install can leave
        // the key with an empty or placeholder `pv` version value.
        let pv_name: Vec<u16> = "pv".encode_utf16().chain(std::iter::once(0)).collect();
        let mut data = [0u8; 128];
        let mut len = data.len() as u32;
        let r = unsafe {
            RegQueryValueExW(
                handle,
                PCWSTR(pv_name.as_ptr()),
                None,
                None,
                Some(data.as_mut_ptr()),
                Some(&mut len as *mut _),
            )
        };
        unsafe {
            let _ = RegCloseKey(handle);
        }
        if r.is_err() {
            continue;
        }
        let alloc = (len.min(data.len() as u32) as usize) / 2;
        // SAFETY (CQ-W-15): `data` is a fixed 128-byte stack array;
        // RegQueryValueExW wrote at most `len` bytes into it and len is
        // clamped to the array size above, so alloc u16s stay in bounds.
        let version = String::from_utf16_lossy(unsafe {
            std::slice::from_raw_parts(data.as_ptr() as *const u16, alloc)
        });
        if webview2_pv_acceptable(&version) {
            return true;
        }
    }
    false
}

pub fn message_box(text: &str, title: &str) {
    use std::os::windows::ffi::OsStrExt;
    unsafe {
        let t: Vec<u16> = std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let ti: Vec<u16> = std::ffi::OsStr::new(title)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let _ = windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
            None,
            windows::core::PCWSTR(t.as_ptr()),
            windows::core::PCWSTR(ti.as_ptr()),
            windows::Win32::UI::WindowsAndMessaging::MB_OK
                | windows::Win32::UI::WindowsAndMessaging::MB_ICONINFORMATION,
        );
    }
}

/// Old builds wrote the Run entry under different names. Remove them so an
/// upgrade cannot start two copies at sign-in.
pub fn remove_legacy_autostart() {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::*;
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut out = HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_WRITE,
            &mut out,
        )
    }
    .is_err()
    {
        return;
    }
    for name in ["Tod", "TodRust"] {
        let n: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let _ = RegDeleteValueW(out, PCWSTR(n.as_ptr()));
        }
    }
    unsafe {
        let _ = RegCloseKey(out);
    }
}

pub fn set_launch_at_startup(enabled: bool) -> std::io::Result<()> {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::*;
    let exe = std::env::current_exe().map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Platform,
            format!("could not locate the executable for autostart: {e}"),
        );
        std::io::Error::other(e)
    })?;
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut out = HKEY::default();
    let r = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_WRITE,
            &mut out,
        )
    };
    if r.is_err() {
        tod_core::log::error_at(
            tod_core::log::Layer::Platform,
            format!("could not open the autostart registry key: {r:?}"),
        );
        return Err(std::io::Error::other(format!("RegOpenKeyExW: {r:?}")));
    }
    let result = (|| -> std::io::Result<()> {
        if enabled {
            // Match the installer's Run value exactly so either writer can
            // replace the other without leaving two different commands.
            let v: Vec<u16> = format!("\"{}\" --minimized", exe.display())
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let bytes: Vec<u8> = v.iter().flat_map(|u| u.to_le_bytes()).collect();
            let n: Vec<u16> = "Todnet".encode_utf16().chain(std::iter::once(0)).collect();
            let r = unsafe { RegSetValueExW(out, PCWSTR(n.as_ptr()), None, REG_SZ, Some(&bytes)) };
            if r.is_err() {
                tod_core::log::error_at(
                    tod_core::log::Layer::Platform,
                    format!("could not write the autostart registry value: {r:?}"),
                );
                return Err(std::io::Error::other(format!("RegSetValueExW: {r:?}")));
            }
        } else {
            let n: Vec<u16> = "Todnet".encode_utf16().chain(std::iter::once(0)).collect();
            unsafe {
                let _ = RegDeleteValueW(out, PCWSTR(n.as_ptr()));
            }
        }
        Ok(())
    })();
    unsafe {
        let _ = RegCloseKey(out);
    }
    if result.is_ok() {
        tod_core::log::info_at(
            tod_core::log::Layer::Platform,
            format!("launch-at-startup setting changed enabled={enabled}"),
        );
    }
    result
}

/// PLT-W-03: whether our Run value currently exists (read-only check for
/// startup reconciliation against the settings source of truth).
pub fn launch_at_startup_registered() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::*;
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Run"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut out = HKEY::default();
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_READ,
            &mut out,
        )
    }
    .is_err()
    {
        return false;
    }
    let n: Vec<u16> = "Todnet".encode_utf16().chain(std::iter::once(0)).collect();
    let mut size: u32 = 0;
    let found =
        unsafe { RegQueryValueExW(out, PCWSTR(n.as_ptr()), None, None, None, Some(&mut size)) }
            .is_ok();
    unsafe {
        let _ = RegCloseKey(out);
    }
    found
}

/// PLT-W-09/REL-W-20: headless has no GUI window to subclass, so give it
/// a message-only window carrying the same lifecycle proc (power resume,
/// session change, session-end recovery). Process-lifetime; idempotent.
pub fn install_headless_power_watcher(engine: &Arc<Engine>) {
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, RegisterClassW, HWND_MESSAGE, WNDCLASSW,
    };
    static WATCHER: std::sync::OnceLock<isize> = std::sync::OnceLock::new();
    if WATCHER.get().is_some() {
        return;
    }
    if let Ok(mut slot) = SUBCLASS_ENGINE.lock() {
        *slot = Some(engine.clone());
    }
    // windows-rs DefWindowProcW is a plain unsafe fn; WNDPROC wants an
    // extern "system" pointer — shim it.
    unsafe extern "system" fn watcher_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> windows::Win32::Foundation::LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
    unsafe {
        let class_name = windows::core::w!("TodnetPowerWatch");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(watcher_wndproc),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);
        let hwnd = match CreateWindowExW(
            windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
            class_name,
            windows::core::w!("TodnetPowerWatch"),
            windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Platform,
                    format!("headless power watcher window failed: {e}"),
                );
                return;
            }
        };
        let _ =
            windows::Win32::UI::Shell::SetWindowSubclass(hwnd, Some(lifecycle_subclass_proc), 2, 0);
        if let Err(e) = windows::Win32::System::RemoteDesktop::WTSRegisterSessionNotification(
            hwnd,
            windows::Win32::System::RemoteDesktop::NOTIFY_FOR_THIS_SESSION,
        ) {
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                format!("headless session notification registration failed: {e}"),
            );
        }
        let _ = WATCHER.set(hwnd.0 as isize);
    }
}

pub fn broadcast_settings_change() {
    use windows::Win32::Networking::WinInet::InternetSetOptionW;
    unsafe {
        if let Err(e) = InternetSetOptionW(None, 37, Some(std::ptr::null::<std::ffi::c_void>()), 0)
        {
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                format!("WinINET did not accept the settings refresh: {e}"),
            );
        }
        if let Err(e) = InternetSetOptionW(None, 39, Some(std::ptr::null::<std::ffi::c_void>()), 0)
        {
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                format!("WinINET did not accept the settings change: {e}"),
            );
        }
    }
}

/// Restore a maximized window under the pointer before a drag starts.
///
/// The system's restore-on-drag assumes a system caption and frame. This
/// window has neither, so the restore is calculated here: the pointer keeps
/// the same relative position in the restored title bar and the window stays
/// inside the monitor's work area.
fn restore_maximized_under_cursor(hwnd: HWND) -> std::io::Result<()> {
    unsafe {
        if !IsZoomed(hwnd).as_bool() {
            return Ok(());
        }

        let mut placement = WINDOWPLACEMENT {
            length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
            ..Default::default()
        };
        GetWindowPlacement(hwnd, &mut placement)?;

        let mut maximized = RECT::default();
        GetWindowRect(hwnd, &mut maximized)?;

        let mut cursor = POINT::default();
        GetCursorPos(&mut cursor)?;

        let normal = placement.rcNormalPosition;
        let mut normal_width = normal.right - normal.left;
        let mut normal_height = normal.bottom - normal.top;
        let maximized_width = maximized.right - maximized.left;
        let maximized_height = maximized.bottom - maximized.top;
        if normal_width <= 0 || normal_height <= 0 || maximized_width <= 0 || maximized_height <= 0
        {
            return Ok(());
        }

        // Clamp the restored rectangle to the work area of the monitor under
        // the pointer. Without this, a secondary monitor above or left of the
        // primary one can put the restored window partly off-screen. Shrink
        // an old normal size that is larger than that work area as well.
        let mut work_area = None;
        {
            use windows::Win32::Graphics::Gdi::{
                GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
            };
            let monitor = MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                let work = info.rcWork;
                normal_width = normal_width.min((work.right - work.left).max(1));
                normal_height = normal_height.min((work.bottom - work.top).max(1));
                work_area = Some(work);
            }
        }

        let mut left = cursor.x
            - ((cursor.x - maximized.left) as i64 * normal_width as i64 / maximized_width as i64)
                as i32;
        let mut top = cursor.y
            - ((cursor.y - maximized.top) as i64 * normal_height as i64 / maximized_height as i64)
                as i32;
        if let Some(work) = work_area {
            left = left.clamp(work.left, (work.right - normal_width).max(work.left));
            top = top.clamp(work.top, (work.bottom - normal_height).max(work.top));
        }

        let _ = ShowWindow(hwnd, SW_RESTORE);
        SetWindowPos(
            hwnd,
            None,
            left,
            top,
            normal_width,
            normal_height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )?;
    }
    Ok(())
}

/// Map the browser's resize edge to Tao's platform-neutral direction.
fn resize_direction(edge: ResizeEdge) -> tao::window::ResizeDirection {
    use tao::window::ResizeDirection;
    match edge {
        ResizeEdge::Left => ResizeDirection::West,
        ResizeEdge::Right => ResizeDirection::East,
        ResizeEdge::Top => ResizeDirection::North,
        ResizeEdge::TopLeft => ResizeDirection::NorthWest,
        ResizeEdge::TopRight => ResizeDirection::NorthEast,
        ResizeEdge::Bottom => ResizeDirection::South,
        ResizeEdge::BottomLeft => ResizeDirection::SouthWest,
        ResizeEdge::BottomRight => ResizeDirection::SouthEast,
    }
}

/// Windows 11 rounds top-level windows by default; ask for it explicitly,
/// without the frame to carry the shape it still follows the window.
/// Ignored on Windows 10.
pub fn supports_rounded_corners() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::*;
    let subkey: Vec<u16> = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let n: Vec<u16> = "CurrentBuildNumber"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut out = HKEY::default();
    let r = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_READ,
            &mut out,
        )
    };
    if r.is_err() {
        return false;
    }
    let mut data = [0u8; 32];
    let mut len = data.len() as u32;
    let r = unsafe {
        RegQueryValueExW(
            out,
            PCWSTR(n.as_ptr()),
            None,
            None,
            Some(data.as_mut_ptr()),
            Some(&mut len as *mut _),
        )
    };
    unsafe {
        let _ = RegCloseKey(out);
    }
    let (r, len) = (r, len);
    if r.is_err() {
        return false;
    }
    let alloc = (len.min(data.len() as u32) as usize) / 2;
    // SAFETY (CQ-W-15): fixed 32-byte stack array; len clamped to its size
    // above before the u16 slice is formed.
    let text = String::from_utf16_lossy(unsafe {
        std::slice::from_raw_parts(data.as_ptr() as *const u16, alloc)
    });
    parse_build_number(&text)
}

/// `REG_SZ` values are NUL-terminated; strip trailing NULs (and surrounding
/// whitespace) before parsing, or `.parse()` always fails on real values.
fn parse_build_number(text: &str) -> bool {
    text.trim_end_matches('\0')
        .trim()
        .parse::<u32>()
        .is_ok_and(|build| build >= 22000)
}

/// Apply the Windows 11 rounded window shape. A no-op when Windows cannot.
fn apply_rounded_corners(hwnd: HWND) {
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
        DWM_WINDOW_CORNER_PREFERENCE,
    };
    if !supports_rounded_corners() {
        return;
    }
    unsafe {
        let pref = DWM_WINDOW_CORNER_PREFERENCE(DWMWCP_ROUND.0);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &pref as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
    }
}

/// UI-54 (LP-W-09): popup the Win32 system menu at the window's top-left.
/// Returns the chosen command back through WM_SYSCOMMAND so SC_CLOSE keeps
/// its close-to-tray routing. Blocks until dismissed (modal) — callers on
/// the HTTP path reply first via `WindowAction::is_modal`.
// PLT-W-13 note: Snap Layouts (HTMAXBUTTON hover flyout) still cannot work
// with the child WebView2 eating mouse input over the HTML caption area;
// that remains a documented frameless-WebView2 trade-off.
fn show_system_menu(hwnd: HWND) {
    unsafe {
        let menu = GetSystemMenu(hwnd, false);
        if menu.is_invalid() {
            return;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return;
        }
        let cmd = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN,
            rect.left + 8,
            rect.top + 8,
            Some(0),
            hwnd,
            None,
        );
        if cmd.0 != 0 {
            let _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(cmd.0 as usize), LPARAM(0));
        }
    }
}

fn execute_window_command(
    window: &tao::window::Window,
    state: &Arc<AppState>,
    request: WindowRequest,
) -> Result<WindowReply, String> {
    let action = request.action;
    tod_core::log::debug_at(
        tod_core::log::Layer::Platform,
        format!("native window action requested={action:?}"),
    );

    let hwnd = HWND(window.hwnd() as *mut _);
    let native_maximized = || unsafe { IsZoomed(hwnd).as_bool() };
    match action {
        WindowAction::Minimize => window.set_minimized(true),
        WindowAction::Maximize => window.set_maximized(true),
        WindowAction::Unmaximize | WindowAction::Restore => window.set_maximized(false),
        WindowAction::ToggleMaximize => window.set_maximized(!native_maximized()),
        // PLT-W-13: the HTML ✕ takes the same WM_CLOSE path as Alt+F4 /
        // taskbar Close, so the close-to-tray setting (and its tray notice)
        // applies uniformly instead of this button unconditionally hiding.
        WindowAction::Close => {
            let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        }
        WindowAction::Drag => {
            restore_maximized_under_cursor(hwnd).map_err(|e| {
                tod_core::log::error_at(
                    tod_core::log::Layer::Platform,
                    format!("could not restore the maximized window before dragging: {e}"),
                );
                format!("restoring the maximized window failed: {e}")
            })?;
            let _cancel_guard = cancel_mode_on_quit(hwnd);
            window.drag_window().map_err(|e| {
                tod_core::log::error_at(
                    tod_core::log::Layer::Platform,
                    format!("could not start the native move loop: {e}"),
                );
                format!("starting the native move loop failed: {e}")
            })?;
        }
        WindowAction::Resize => {
            let edge = request
                .edge
                .ok_or_else(|| "a resize action needs an edge".to_string())?;
            if !native_maximized() {
                let _cancel_guard = cancel_mode_on_quit(hwnd);
                window
                    .drag_resize_window(resize_direction(edge))
                    .map_err(|e| {
                        tod_core::log::error_at(
                            tod_core::log::Layer::Platform,
                            format!("could not start the native resize loop: {e}"),
                        );
                        format!("starting the native resize loop failed: {e}")
                    })?;
            }
        }
        // UI-54 (LP-W-09): Alt+Space affordance for the frameless window.
        // TrackPopupMenu blocks until a command is picked or dismissed;
        // the chosen SC_* command re-enters via WM_SYSCOMMAND (SC_CLOSE is
        // routed to the close-to-tray path by the subclass).
        WindowAction::SystemMenu => show_system_menu(hwnd),
    }

    let maximized = native_maximized();
    state
        .window_maximized
        .store(maximized, std::sync::atomic::Ordering::Relaxed);
    tod_core::log::debug_at(
        tod_core::log::Layer::Platform,
        format!("native window action completed={action:?} maximized={maximized}"),
    );
    Ok(WindowReply {
        ok: true,
        maximized,
    })
}

/// Persisted window geometry (physical pixels) from the previous run.
/// PLT-W-12: `pos` is None when the saved center is no longer on any
/// monitor's work area; size/maximized still apply (the caller then gets
/// the OS/builder default position at the saved size).
struct SavedGeometry {
    pos: Option<(i32, i32)>,
    w: u32,
    h: u32,
    maximized: bool,
}

/// Parse the geometry file contents (pure; OS work-area checks live in
/// `load_window_geometry`). The `maximized` flag defaults to false so
/// files written by older builds still load.
/// UI-52 (LP-W-08): width/height here are PHYSICAL pixels from
/// `SavedGeometry`, so the 480x360 floor is only a sanity bound (it
/// permits sub-100% DPI restores that the logical 760x560 minimum inner
/// size then clamps at window creation) — not the logical minimum itself.
fn parse_window_geometry(data: &str) -> Option<(i32, i32, u32, u32, bool)> {
    let value: serde_json::Value = serde_json::from_str(data).ok()?;
    let x = value.get("x")?.as_i64()? as i32;
    let y = value.get("y")?.as_i64()? as i32;
    let w = value.get("w")?.as_u64()? as u32;
    let h = value.get("h")?.as_u64()? as u32;
    if w < 480 || h < 360 || w > 16384 || h > 16384 {
        return None;
    }
    let maximized = value
        .get("maximized")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    Some((x, y, w, h, maximized))
}

fn load_window_geometry() -> Option<SavedGeometry> {
    let path = tod_core::appdir::path("window-geometry.json");
    let data = std::fs::read_to_string(path).ok()?;
    let (x, y, w, h, maximized) = parse_window_geometry(&data)?;
    // Drop only the position when its center is no longer on any monitor
    // (e.g. the display it was on got unplugged); the size still applies.
    let center = windows::Win32::Foundation::POINT {
        x: x + (w as i32) / 2,
        y: y + (h as i32) / 2,
    };
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    let on_work_area = unsafe {
        let monitor = MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        !GetMonitorInfoW(monitor, &mut info).as_bool()
            || (center.x >= info.rcWork.left
                && center.x < info.rcWork.right
                && center.y >= info.rcWork.top
                && center.y < info.rcWork.bottom)
    };
    Some(SavedGeometry {
        pos: if on_work_area { Some((x, y)) } else { None },
        w,
        h,
        maximized,
    })
}

/// Throttled geometry save for drag-resize/drag-move event streams.
fn persist_throttled(window: &tao::window::Window, last: &mut std::time::Instant) {
    if last.elapsed() > std::time::Duration::from_millis(500) {
        *last = std::time::Instant::now();
        persist_window_geometry(window);
    }
}

/// Write the current geometry for the next launch. PLT-W-12: the maximized
/// state is persisted too (with the last normal rect preserved), and a
/// minimized window saves nothing — its rect is the minimized thumbnail's,
/// which used to clobber the real geometry on minimize-then-close.
fn persist_window_geometry(window: &tao::window::Window) {
    let hwnd = windows::Win32::Foundation::HWND(window.hwnd() as *mut _);
    let iconic = unsafe { windows::Win32::UI::WindowsAndMessaging::IsIconic(hwnd).as_bool() };
    if iconic {
        return;
    }
    let maximized = unsafe { windows::Win32::UI::WindowsAndMessaging::IsZoomed(hwnd).as_bool() };
    let path = tod_core::appdir::path("window-geometry.json");
    let (x, y, w, h) = if maximized {
        // Keep the last normal rect so un-maximizing after a relaunch
        // lands where the user left it; fall back to the current rect only
        // when no previous geometry exists.
        match std::fs::read_to_string(&path)
            .ok()
            .and_then(|d| parse_window_geometry(&d))
        {
            Some((x, y, w, h, _)) => (x, y, w, h),
            None => {
                let Ok(pos) = window.outer_position() else {
                    return;
                };
                let size = window.inner_size();
                (pos.x, pos.y, size.width, size.height)
            }
        }
    } else {
        let Ok(pos) = window.outer_position() else {
            return;
        };
        let size = window.inner_size();
        (pos.x, pos.y, size.width, size.height)
    };
    let data = serde_json::json!({
        "x": x, "y": y, "w": w, "h": h, "maximized": maximized
    });
    if let Ok(bytes) = serde_json::to_vec(&data) {
        let _ = tod_core::atomic::write(&path, &bytes);
    }
}

pub fn run_window(
    url: &str,
    settings: &Store,
    engine: &Arc<Engine>,
    state: &Arc<AppState>,
    minimized: bool,
    hooks: &HostHooks,
    _version: &str,
) -> anyhow::Result<()> {
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::window::WindowBuilder;
    use wry::WebViewBuilder;

    if !webview2_available() {
        tod_core::log::error_at(
            tod_core::log::Layer::Platform,
            "Microsoft WebView2 Runtime is not installed",
        );
        return Err(anyhow::anyhow!(
            "Microsoft WebView2 Runtime is not installed. Install it from https://developer.microsoft.com/microsoft-edge/webview2/ and start Todnet again."
        ));
    }

    let start_hidden = minimized || settings.get().start_minimized;
    let rt = tokio::runtime::Handle::current();
    // "127.0.0.1:PORT" of our own control server, used to avoid deleting
    // another instance's port file on quit. The query part of the URL is
    // thrown away, so growth there (native=1, rounded=1) stays harmless.
    let own_addr = url
        .trim_start_matches("http://")
        .split('/')
        .next()
        .unwrap_or(url)
        .to_string();
    let event_loop = EventLoopBuilder::<NativeWindowEvent>::with_user_event().build();
    let window_proxy = event_loop.create_proxy();
    let mut window_builder = WindowBuilder::new()
        .with_title("Todnet")
        .with_inner_size(tao::dpi::LogicalSize::new(1000.0, 720.0))
        // The frame is gone: the interface draws its own title bar (and the
        // WebView covers the whole client area), so a native caption would
        // show up as a second one above it.
        .with_decorations(false)
        .with_min_inner_size(tao::dpi::LogicalSize::new(760.0, 560.0))
        // Never show the bare window: it is uncovered once the page has
        // painted (`Reveal`), or by one of its fallbacks. `start_hidden`
        // (tray start / start minimized) keeps it hidden until asked for.
        .with_visible(false);
    // Restore the previous window geometry (physical pixels). PLT-W-12:
    // size and maximized always apply; position only when its center still
    // lands on a connected monitor's work area.
    if let Some(geom) = load_window_geometry() {
        window_builder = window_builder
            .with_inner_size(tao::dpi::PhysicalSize::new(geom.w, geom.h))
            .with_maximized(geom.maximized);
        if let Some((x, y)) = geom.pos {
            window_builder = window_builder.with_position(tao::dpi::PhysicalPosition::new(x, y));
        }
    }
    let window = window_builder.build(&event_loop).map_err(|e| {
        tod_core::log::error_at(
            tod_core::log::Layer::Platform,
            format!("could not create the native application window: {e}"),
        );
        e
    })?;
    apply_rounded_corners(HWND(window.hwnd() as *mut _));

    // Icons: window (title bar / Alt-Tab small), taskbar (big) and the
    // tray later in `tray::create_tray` share the one embedded fox.
    // PLT-W-14: size them at this window's monitor DPI instead of fixed
    // 32/16 px, so they stay sharp on scaled displays.
    let window_dpi =
        unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(HWND(window.hwnd() as *mut _)) };
    let big = crate::icons::icon_size_for_dpi(32, window_dpi);
    let small = crate::icons::icon_size_for_dpi(16, window_dpi);
    if let Some(icon) = crate::icons::window_icon(crate::icons::APP_ICON, big) {
        window.set_taskbar_icon(Some(icon));
    }
    if let Some(icon) = crate::icons::window_icon(crate::icons::APP_ICON, small) {
        window.set_window_icon(Some(icon));
    }

    let hwnd = window.hwnd();
    if let Ok(mut slot) = SUBCLASS_ENGINE.lock() {
        *slot = Some(engine.clone());
    }
    if let Ok(mut slot) = SUBCLASS_STATE.lock() {
        *slot = Some(state.clone());
    }
    if let Ok(mut slot) = SUBCLASS_PROXY.lock() {
        *slot = Some(window_proxy.clone());
    }
    unsafe {
        let _ = windows::Win32::UI::Shell::SetWindowSubclass(
            HWND(hwnd as *mut _),
            Some(lifecycle_subclass_proc),
            1,
            0,
        );
        // PLT-W-09: session notifications (lock/unlock/switch/logon) to
        // the subclass above.
        if let Err(e) = windows::Win32::System::RemoteDesktop::WTSRegisterSessionNotification(
            HWND(hwnd as *mut _),
            windows::Win32::System::RemoteDesktop::NOTIFY_FOR_THIS_SESSION,
        ) {
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                format!("could not register session notifications: {e}"),
            );
        }
    }
    state.window_maximized.store(
        unsafe { IsZoomed(HWND(hwnd as *mut _)).as_bool() },
        std::sync::atomic::Ordering::Relaxed,
    );

    // Keep WebView2's profile next to settings, not beside the exe (which
    // is read-only under Program Files).
    let profile = std::env::var_os("LOCALAPPDATA")
        .map(|d| std::path::PathBuf::from(d).join("Todnet").join("webview2"))
        .unwrap_or_else(|| tod_core::appdir::path("webview2"));
    let _ = std::fs::create_dir_all(&profile);
    // RES-W-06: an older build kept the profile in Roaming (%APPDATA%);
    // that tree is now orphaned when LOCALAPPDATA is set. Clean its known
    // cache subdirs (gated on the Local profile being established) so the
    // ~100 MB duplicate does not linger forever, and log it once.
    let legacy_profile = tod_core::appdir::path("webview2");
    if legacy_profile.exists() && legacy_profile != profile {
        let legacy_size = dir_total_size_capped(&legacy_profile, 20_000);
        let freed = cleanup_legacy_webview_profile(&profile, &legacy_profile);
        tod_core::log::info_at(
            tod_core::log::Layer::Platform,
            format!(
                "legacy Roaming WebView2 profile at {} was {:.1} MB; removed cache subdirectories freeing {:.1} MB",
                legacy_profile.display(),
                legacy_size as f64 / (1024.0 * 1024.0),
                freed as f64 / (1024.0 * 1024.0),
            ),
        );
    }
    // SAFETY: set before the webview is created, on the main thread.
    unsafe {
        std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", &profile);
        let args =
            disk_cache_browser_args(std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").ok());
        std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", args);
    }

    // The surface between window creation and the page's first paint. It is
    // the interface's own background (`--bg` in tokens.css), so the window
    // never flashes white in dark mode or black in light mode.
    let backdrop: wry::RGBA = match settings.get().theme.as_str() {
        "light" => (0xF6, 0xF6, 0xF8, 0xFF),
        "dark" => (0x0E, 0x0E, 0x11, 0xFF),
        _ if system_uses_dark_theme() => (0x0E, 0x0E, 0x11, 0xFF),
        _ => (0xF6, 0xF6, 0xF8, 0xFF),
    };
    // The page is the authority on when it is worth showing, but a script
    // error must not leave the window invisible: a finished page load is the
    // first fallback, and the timer below is the last one.
    let reveal_proxy = window_proxy.clone();
    // SEC-W-01: the token-bearing page is only served to a navigation
    // carrying the boot header, so no other local process can learn the
    // API token from `GET /`. `with_headers` applies to this initial
    // load; later API calls carry the token the page reads from its meta.
    let mut boot_headers = wry::http::HeaderMap::new();
    if let Ok(v) = wry::http::HeaderValue::from_str(&tod_api::server::api_token(state)) {
        boot_headers.insert("x-todnet-boot", v);
    }
    let _webview = WebViewBuilder::new()
        .with_url(url)
        .with_headers(boot_headers)
        .with_devtools(cfg!(debug_assertions))
        .with_background_color(backdrop)
        .with_on_page_load_handler(move |event, _url| {
            if matches!(event, wry::PageLoadEvent::Finished) {
                let _ = reveal_proxy.send_event(NativeWindowEvent::Reveal);
            }
        })
        .build(&window)
        .map_err(|e| {
            tod_core::log::error_at(
                tod_core::log::Layer::Platform,
                format!("could not create the WebView2 host: {e}"),
            );
            anyhow::anyhow!("webview: {e}")
        })?;

    // Tray: polled from the event loop, no user-event channel needed.
    // Held in an Option so the quit path can drop it explicitly before
    // ControlFlow::Exit (tao exits via process::exit, which would otherwise
    // skip TrayIcon::drop and leave a ghost tray icon behind).
    let mut tray = Some(crate::tray::create_tray(
        engine,
        url,
        settings.get().language == "fa",
    )?);
    // PLT-W-10: wake the loop when a tray notice expires so the tooltip
    // reverts on time instead of sticking while idle.
    if let Some(tray_ref) = tray.as_ref() {
        let proxy = window_proxy.clone();
        crate::tray::set_wake_hook(
            tray_ref,
            Arc::new(move || {
                let _ = proxy.send_event(NativeWindowEvent::TrayWake);
            }),
        );
    }

    // Event-driven tray wakeups: muda/tray-icon handlers forward into the
    // event loop instead of the loop polling their channels at 150ms. The
    // loop keeps a 1s backstop tick for tray-notice/state sync (see below).
    {
        let proxy = window_proxy.clone();
        muda::MenuEvent::set_event_handler(Some(move |ev: muda::MenuEvent| {
            let _ = proxy.send_event(NativeWindowEvent::TrayMenu(ev.id.clone()));
        }));
        let proxy = window_proxy.clone();
        tray_icon::TrayIconEvent::set_event_handler(Some(move |ev| {
            if crate::tray::is_show_click(&ev) {
                let _ = proxy.send_event(NativeWindowEvent::Show);
            } else {
                let _ = proxy.send_event(NativeWindowEvent::TrayWake);
            }
        }));
    }
    // Engine-state watcher: posts TrayWake when (state, blocked) changes so
    // the tray icon/tooltip sync promptly without any loop polling. This
    // thread polls a cheap status snapshot at 500ms; the UI thread itself
    // sleeps in ControlFlow::Wait between events.
    {
        let proxy = window_proxy.clone();
        let engine_watcher = engine.clone();
        std::thread::Builder::new()
            .name("todnet-traywatch".to_string())
            .spawn(move || {
                let mut last: Option<(tod_core::ConnState, bool)> = None;
                loop {
                    // RES-W-05: 2 s interval cuts perpetual tray-resident
                    // wakeups 4x vs 500 ms while keeping tray icon lag minimal.
                    std::thread::sleep(std::time::Duration::from_millis(2000));
                    if QUIT_READY.load(Ordering::SeqCst) {
                        return;
                    }
                    let status = engine_watcher.status();
                    let current = (status.state, status.blocked);
                    if last.is_some_and(|prev| prev != current) {
                        let _ = proxy.send_event(NativeWindowEvent::TrayWake);
                    }
                    last = Some(current);
                }
            })
            .ok();
    }

    tod_core::log::info_at(
        tod_core::log::Layer::Platform,
        "native window and WebView2 host are ready",
    );

    {
        *hooks.on_launch_at_startup.lock() = Some(Box::new(|enabled| {
            set_launch_at_startup(enabled).map_err(|e| e.to_string())
        }));
    }
    // Title-bar hooks: forward the request to Tao's owner thread. Calling
    // Win32 directly from the Axum worker leaves WebView2's mouse capture
    // active, so Windows never enters the modal move/size loop.
    {
        let proxy = window_proxy.clone();
        let metrics = state.clone();
        *hooks.on_window.lock() = Some(Box::new(move |request| {
            let (reply_tx, reply_rx) = std::sync::mpsc::sync_channel(1);
            proxy
                .send_event(NativeWindowEvent::Command {
                    request,
                    reply: reply_tx,
                })
                .map_err(|_| "the native window event loop has stopped".to_string())?;
            reply_rx
                .recv_timeout(std::time::Duration::from_secs(3))
                .map_err(|_| {
                    metrics.metric_hook_timeouts.fetch_add(1, Ordering::SeqCst);
                    "the native window action timed out".to_string()
                })?
        }));
    }
    {
        let proxy = window_proxy.clone();
        *hooks.on_show.lock() = Some(Box::new(move || {
            let _ = proxy.send_event(NativeWindowEvent::Show);
        }));
    }
    {
        // `/api/ready` is posted by the page from its first frame; this is
        // the signal that uncovers the window.
        let proxy = window_proxy.clone();
        *hooks.on_ready.lock() = Some(Box::new(move || {
            let _ = proxy.send_event(NativeWindowEvent::Reveal);
        }));
        *hooks.on_quit.lock() = Some(Box::new({
            let engine = engine.clone();
            let rt = rt.clone();
            let own_addr = own_addr.clone();
            let proxy = window_proxy.clone();
            move || {
                request_quit(&engine, &rt, &own_addr);
                wake_on_quit(proxy.clone());
            }
        }));
        // Tray notices wake the loop immediately (consumed pre-match).
        {
            let proxy = window_proxy.clone();
            *hooks.on_tray_notice.lock() = Some(Box::new(move || {
                let _ = proxy.send_event(NativeWindowEvent::TrayWake);
            }));
        }
        *hooks.on_elevate.lock() = Some(Box::new({
            let engine = engine.clone();
            let rt = rt.clone();
            let own_addr = own_addr.clone();
            move || {
                // Elevated already: the caller checks that first, so reaching
                // here means raise-and-restart, like the Go build.
                relaunch_elevated("-wait-instance -connect-tun")?;
                // REL-W-19: hand over immediately instead of after a fixed
                // 2 s sleep. The elevated copy is already waiting on the
                // single-instance mutex (ELEVATED_INSTANCE_WAIT, well beyond
                // our bounded disconnect teardown); sleeping here only made
                // the two budgets race each other on slow machines.
                tod_core::log::info_at(
                    tod_core::log::Layer::Platform,
                    "elevated copy launched; handing over the single-instance lock now",
                );
                let engine = engine.clone();
                let rt2 = rt.clone();
                let own_addr = own_addr.clone();
                rt.spawn(async move {
                    request_quit(&engine, &rt2, &own_addr);
                });
                Ok(())
            }
        }));
    }

    let mut revealed = false;
    if !start_hidden {
        // Last resort: a page that never reports itself ready (a script error,
        // or a renderer that refuses to paint while hidden) must still get a
        // window, and the themed background is already in place.
        let proxy = window_proxy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(3));
            let _ = proxy.send_event(NativeWindowEvent::Reveal);
        });
    }
    let engine = engine.clone();
    let state_arc = state.clone();
    // Throttle geometry writes during drags (Moved/Resized fire continuously).
    let mut last_geo_save = std::time::Instant::now() - std::time::Duration::from_secs(1);
    event_loop.run(move |event, _, control_flow| {
        // Event-driven: tray/menu/quit/notice/status events all post to the
        // proxy (see handler registration above); the loop sleeps until one
        // arrives. (Was a 150ms poll waking the UI thread ~7x/sec.)
        *control_flow = ControlFlow::Wait;
        if QUIT_READY.load(Ordering::SeqCst) {
            // Drop the tray icon explicitly: tao's Exit path calls
            // process::exit, skipping destructors (ghost tray icon).
            tray = None;
            *control_flow = ControlFlow::Exit;
            return;
        }
        // Poll the tray every turn (menu + icon clicks).
        // The web UI posts notices through /api/tray-notice; consume them on
        // the tray-owning thread instead of leaving them as dead state.
        if let Some(tray_ref) = tray.as_ref() {
            let notice = state_arc.tray_notice.lock().clone();
            if !notice.0.is_empty() {
                crate::tray::notify(tray_ref, &notice.0, &notice.1);
                *state_arc.tray_notice.lock() = (String::new(), String::new());
            }
        }
        let show = || {
            window.set_visible(true);
            unsafe {
                let h = HWND(hwnd as *mut _);
                if IsIconic(h).as_bool() {
                    let _ = ShowWindow(h, SW_RESTORE);
                } else {
                    let _ = ShowWindow(h, SW_SHOW);
                }
                let _ = SetForegroundWindow(h);
            }
        };
        if tray
            .as_mut()
            .is_some_and(|t| crate::tray::poll_events(t, &engine, &state_arc, &rt, &show))
        {
            request_quit(&engine, &rt, &own_addr);
            wake_on_quit(window_proxy.clone());
            return;
        }
        match event {
            Event::UserEvent(NativeWindowEvent::Show) => {
                show();
            }
            Event::UserEvent(NativeWindowEvent::TrayMenu(id)) => {
                let quit = tray.as_ref().is_some_and(|t| {
                    crate::tray::handle_menu_event(t, &engine, &state_arc, &rt, &show, &id)
                });
                if quit {
                    request_quit(&engine, &rt, &own_addr);
                    wake_on_quit(window_proxy.clone());
                }
            }
            Event::UserEvent(NativeWindowEvent::TrayWake) => {
                // State sync already ran above via poll_events.
            }
            Event::UserEvent(NativeWindowEvent::TaskbarCreated) => {
                // PLT-W-09: Explorer restarted — re-assert the tray icon.
                if let Some(t) = tray.as_ref() {
                    crate::tray::reassert(t, state_arc.settings.get().language == "fa");
                }
            }
            Event::UserEvent(NativeWindowEvent::Command { request, reply }) => {
                let modal = request.action.is_modal();
                if modal {
                    // The modal move/size loop can last seconds. Acknowledge
                    // the HTTP call first so /api/window does not time out and
                    // the UI does not retry a drag that already succeeded.
                    let maximized = unsafe { IsZoomed(HWND(hwnd as *mut _)).as_bool() };
                    let _ = reply.send(Ok(WindowReply {
                        ok: true,
                        maximized,
                    }));
                }
                let result = execute_window_command(&window, &state_arc, request);
                if !modal {
                    let _ = reply.send(result);
                }
            }
            Event::UserEvent(NativeWindowEvent::Reveal) => {
                if !revealed && !start_hidden {
                    revealed = true;
                    tod_core::log::debug_at(
                        tod_core::log::Layer::Platform,
                        "native window revealed after the page's first frame",
                    );
                    window.set_visible(true);
                }
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::CloseRequested,
                ..
            } if window_id == window.id() => {
                // PLT-W-13: every OS-level close (✕, Alt+F4, taskbar Close,
                // SC_CLOSE via the subclass) lands here. Honour the
                // close-to-tray setting instead of always hiding.
                persist_window_geometry(&window);
                match close_action(state_arc.settings.get().close_to_tray) {
                    CloseAction::HideToTray => {
                        tod_core::log::debug_at(
                            tod_core::log::Layer::Platform,
                            "native close request received; hiding the window to the tray",
                        );
                        window.set_visible(false);
                        if let Some(tray_ref) = tray.as_ref() {
                            crate::tray::notify(
                                tray_ref,
                                "Todnet is still running",
                                "Your tunnel stays on. Use the notification area icon to reopen or quit.",
                            );
                        }
                    }
                    CloseAction::Quit => {
                        tod_core::log::info_at(
                            tod_core::log::Layer::Platform,
                            "native close request received; quitting (close-to-tray is off)",
                        );
                        if let Some(f) = state_arc.hooks.on_quit.lock().as_ref() {
                            f();
                        }
                    }
                }
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::Resized(_),
                ..
            } if window_id == window.id() => {
                let maximized = unsafe { IsZoomed(HWND(hwnd as *mut _)).as_bool() };
                tod_core::log::debug_at(
                    tod_core::log::Layer::Platform,
                    format!("native window resized maximized={maximized}"),
                );
                state_arc
                    .window_maximized
                    .store(maximized, std::sync::atomic::Ordering::Relaxed);
                if !maximized {
                    persist_throttled(&window, &mut last_geo_save);
                }
            }
            Event::WindowEvent {
                window_id,
                event: WindowEvent::Moved(_),
                ..
            } if window_id == window.id() => {
                persist_throttled(&window, &mut last_geo_save);
            }
            _ => {}
        }
    });
}

pub fn system_uses_dark_theme() -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::*;
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut out = HKEY::default();
    let r = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            None,
            KEY_READ,
            &mut out,
        )
    };
    if r.is_err() {
        return false;
    }
    let n: Vec<u16> = "AppsUseLightTheme"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut data = [0u8; 4];
    let mut len = 4u32;
    let r = unsafe {
        RegQueryValueExW(
            out,
            PCWSTR(n.as_ptr()),
            None,
            None,
            Some(data.as_mut_ptr()),
            Some(&mut len as *mut _),
        )
    };
    unsafe {
        let _ = RegCloseKey(out);
    }
    if r.is_err() {
        return false;
    }
    u32::from_le_bytes(data) == 0
}

/// Open the native Windows file dialog filtered to `.exe` executables.
/// Uses `comdlg32::GetOpenFileNameW` directly to avoid adding a Cargo
/// dependency or feature flag.
pub fn browse_exe_dialog() -> Result<Option<String>, String> {
    use std::ffi::c_void;

    #[repr(C)]
    #[allow(non_snake_case, clippy::upper_case_acronyms)]
    struct OPENFILENAMEW {
        lStructSize: u32,
        hwndOwner: isize,
        hInstance: isize,
        lpstrFilter: *const u16,
        lpstrCustomFilter: *mut u16,
        nMaxCustFilter: u32,
        nFilterIndex: u32,
        lpstrFile: *mut u16,
        nMaxFile: u32,
        lpstrFileTitle: *mut u16,
        nMaxFileTitle: u32,
        lpstrInitialDir: *const u16,
        lpstrTitle: *const u16,
        Flags: u32,
        nFileOffset: u16,
        nFileExtension: u16,
        lpstrDefExt: *const u16,
        lCustData: isize,
        lpfnHook: *const c_void,
        lpTemplateName: *const u16,
        pvReserved: *mut c_void,
        dwReserved: u32,
        FlagsEx: u32,
    }

    #[link(name = "comdlg32")]
    extern "system" {
        fn GetOpenFileNameW(lpofn: *mut OPENFILENAMEW) -> i32;
        fn CommDlgExtendedError() -> u32;
    }

    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;

    let filter: Vec<u16> = "Executable files (*.exe)\0*.exe\0All files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title: Vec<u16> = "Select executable to bypass\0".encode_utf16().collect();
    let mut file_buf = vec![0u16; 32768];
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: 0,
        hInstance: 0,
        lpstrFilter: filter.as_ptr(),
        lpstrCustomFilter: std::ptr::null_mut(),
        nMaxCustFilter: 0,
        nFilterIndex: 1,
        lpstrFile: file_buf.as_mut_ptr(),
        nMaxFile: file_buf.len() as u32,
        lpstrFileTitle: std::ptr::null_mut(),
        nMaxFileTitle: 0,
        lpstrInitialDir: std::ptr::null(),
        lpstrTitle: title.as_ptr(),
        Flags: OFN_PATHMUSTEXIST | OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR,
        nFileOffset: 0,
        nFileExtension: 0,
        lpstrDefExt: std::ptr::null(),
        lCustData: 0,
        lpfnHook: std::ptr::null(),
        lpTemplateName: std::ptr::null(),
        pvReserved: std::ptr::null_mut(),
        dwReserved: 0,
        FlagsEx: 0,
    };

    let ok = unsafe { GetOpenFileNameW(&mut ofn) };
    if ok == 0 {
        let err = unsafe { CommDlgExtendedError() };
        if err == 0 {
            return Ok(None);
        }
        return Err(format!("file dialog failed (error {err})"));
    }
    let len = file_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(file_buf.len());
    let path = String::from_utf16_lossy(&file_buf[..len])
        .trim()
        .to_string();
    Ok((!path.is_empty()).then_some(path))
}

#[cfg(test)]
mod tests {
    use super::parse_build_number;

    #[test]
    fn disk_cache_args_bound_without_clobbering_user_args() {
        // RES-W-06: default adds the 64 MiB bound exactly once; a user's own
        // cache size or other args are preserved untouched.
        use super::disk_cache_browser_args;
        assert_eq!(disk_cache_browser_args(None), "--disk-cache-size=67108864");
        assert_eq!(
            disk_cache_browser_args(Some("  ".into())),
            "--disk-cache-size=67108864"
        );
        assert_eq!(
            disk_cache_browser_args(Some("--force-dark-mode".into())),
            "--force-dark-mode --disk-cache-size=67108864"
        );
        assert_eq!(
            disk_cache_browser_args(Some("--disk-cache-size=1048576".into())),
            "--disk-cache-size=1048576"
        );
    }

    #[test]
    fn legacy_profile_cleanup_only_touches_caches_when_active() {
        // RES-W-06: with an established Local profile, only the listed
        // cache subdirs of the legacy tree go; state files stay. Without
        // the EBWebView marker nothing is deleted.
        use super::cleanup_legacy_webview_profile;
        let base = std::env::temp_dir().join(format!("todnet-resw06-test-{}", std::process::id()));
        let active = base.join("active");
        let legacy = base.join("legacy");
        let _ = std::fs::remove_dir_all(&base);
        // Not established yet: cleanup is a no-op.
        std::fs::create_dir_all(legacy.join("Cache")).unwrap();
        std::fs::write(legacy.join("Cache").join("f.bin"), b"1234").unwrap();
        assert_eq!(cleanup_legacy_webview_profile(&active, &legacy), 0);
        assert!(legacy.join("Cache").exists());
        // Established: cache freed, non-cache file kept.
        std::fs::create_dir_all(active.join("EBWebView")).unwrap();
        std::fs::create_dir_all(legacy.join("Default")).unwrap();
        std::fs::write(legacy.join("Default").join("Preferences"), b"{}").unwrap();
        let freed = cleanup_legacy_webview_profile(&active, &legacy);
        assert_eq!(freed, 4);
        assert!(!legacy.join("Cache").exists());
        assert!(legacy.join("Default").join("Preferences").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn webview2_pv_predicate_matches_installer_gate() {
        // PLT-W-15: installer (Todnet.iss) and app must agree — stub/partial
        // registrations (empty or 0.0.0.0 pv) are "not installed" on both.
        use super::webview2_pv_acceptable;
        assert!(webview2_pv_acceptable("109.0.1518.78"));
        assert!(webview2_pv_acceptable("109.0.1518.78\0"));
        assert!(!webview2_pv_acceptable(""));
        assert!(!webview2_pv_acceptable("\0"));
        assert!(!webview2_pv_acceptable("0.0.0.0"));
        assert!(!webview2_pv_acceptable(" 0.0.0.0 "));
    }

    #[test]
    fn close_action_honours_close_to_tray_setting() {
        // PLT-W-13: default (true) keeps hide-to-tray; false quits.
        assert_eq!(super::close_action(true), super::CloseAction::HideToTray);
        assert_eq!(super::close_action(false), super::CloseAction::Quit);
    }

    #[test]
    fn parse_window_geometry_handles_maximized_and_legacy_files() {
        // PLT-W-12: legacy files (no maximized key) default to false; the
        // flag round-trips; implausible sizes and garbage are rejected.
        use super::parse_window_geometry;
        assert_eq!(
            parse_window_geometry(r#"{"x":10,"y":20,"w":1000,"h":720}"#),
            Some((10, 20, 1000, 720, false))
        );
        assert_eq!(
            parse_window_geometry(r#"{"x":-5,"y":20,"w":1000,"h":720,"maximized":true}"#),
            Some((-5, 20, 1000, 720, true))
        );
        assert_eq!(
            parse_window_geometry(r#"{"x":0,"y":0,"w":100,"h":720}"#),
            None
        );
        assert_eq!(
            parse_window_geometry(r#"{"x":0,"y":0,"w":1000,"h":99999}"#),
            None
        );
        assert_eq!(parse_window_geometry("not json"), None);
        assert_eq!(parse_window_geometry(r#"{"x":0,"y":0}"#), None);
    }

    #[test]
    fn elevated_instance_wait_covers_bounded_quit_teardown() {
        // REL-W-19: the elevated copy's mutex wait must exceed the old
        // copy's worst-case handover: its 8 s bounded disconnect in
        // request_quit plus process exit, with margin for slow starts.
        // (The old code slept a fixed 2 s, then quit (≤8 s), against an
        // 8 s wait — the budgets could miss each other entirely.)
        assert!(
            super::ELEVATED_INSTANCE_WAIT > std::time::Duration::from_secs(8) * 2,
            "elevated wait {:?} must comfortably exceed the 8s quit teardown",
            super::ELEVATED_INSTANCE_WAIT
        );
    }

    #[test]
    fn parse_build_number_handles_reg_sz_nul() {
        assert!(parse_build_number("22621\0"));
        assert!(parse_build_number(" 22000 \0"));
        assert!(!parse_build_number("19045\0"));
        assert!(!parse_build_number(""));
        assert!(!parse_build_number("not-a-number\0"));
    }

    #[test]
    fn trusted_elevation_path_requires_program_files() {
        let pf = std::path::Path::new(r"C:\Program Files");
        let pf86 = std::path::Path::new(r"C:\Program Files (x86)");
        assert!(super::is_trusted_elevation_path(
            std::path::Path::new(r"C:\Program Files\Todnet\Todnet.exe"),
            Some(pf),
            Some(pf86),
        ));
        assert!(super::is_trusted_elevation_path(
            std::path::Path::new(r"c:/program files (x86)/todnet/Todnet.exe"),
            Some(pf),
            Some(pf86),
        ));
        assert!(!super::is_trusted_elevation_path(
            std::path::Path::new(r"C:\Users\alice\Downloads\Todnet.exe"),
            Some(pf),
            Some(pf86),
        ));
        assert!(!super::is_trusted_elevation_path(
            std::path::Path::new(r"C:\Program Files Evil\Todnet.exe"),
            Some(pf),
            Some(pf86),
        ));
    }
}
