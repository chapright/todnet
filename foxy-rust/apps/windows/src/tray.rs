//! Notification-area tray via `tray-icon` + `muda`.
//! Matches Go `internal/win/tray.go`: show/toggle/quit + tooltip.

use std::sync::Arc;

use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tod_api::server::AppState;
use tod_net::engine::Engine;
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

pub struct Tray {
    _menu: Menu,
    _tray: TrayIcon,
    show_id: muda::MenuId,
    toggle_id: muda::MenuId,
    quit_id: muda::MenuId,
    toggle: MenuItem,
    last_state: (tod_core::ConnState, bool),
    /// PLT-W-14: physical icon size last applied; poll_events re-queries it
    /// so a DPI change (monitor move, scaling toggle) resizes the icon even
    /// between connection-state changes.
    icon_size: u32,
    notice_until: parking_lot::Mutex<Option<std::time::Instant>>,
    /// PLT-W-10: posts an event-loop wake at notice expiry (the loop
    /// otherwise sleeps in ControlFlow::Wait and the tooltip never reverts).
    wake_hook: parking_lot::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

/// Register the event-loop wake-up used to expire tray notices on time.
pub fn set_wake_hook(tray: &Tray, hook: Arc<dyn Fn() + Send + Sync>) {
    *tray.wake_hook.lock() = Some(hook);
}

fn notice_expired(until: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    until.is_some_and(|deadline| deadline <= now)
}

/// PLT-W-08: tray art per state (was binary: bright only for Connected).
/// Blocked — arguably the most "protected" state — no longer reuses the
/// disconnected art; Connecting and Error are distinct at a glance too.
fn tray_art_for(state: tod_core::ConnState, blocked: bool) -> crate::icons::TrayArtKind {
    use crate::icons::TrayArtKind;
    if blocked {
        return TrayArtKind::Blocked;
    }
    match state {
        tod_core::ConnState::Connected => TrayArtKind::On,
        tod_core::ConnState::Connecting => TrayArtKind::Connecting,
        tod_core::ConnState::Error => TrayArtKind::Error,
        tod_core::ConnState::Disconnected | tod_core::ConnState::Disconnecting => TrayArtKind::Off,
    }
}

/// Small-icon size in physical pixels. PLT-W-14: sized from the primary
/// monitor's effective DPI (the tray lives on the primary taskbar in the
/// common case; system DPI is the fallback). SM_CXSMICON is 16 logical px.
fn tray_icon_size() -> u32 {
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForSystem, GetSystemMetricsForDpi};
    use windows::Win32::UI::WindowsAndMessaging::SM_CXSMICON;
    unsafe {
        let monitor = MonitorFromPoint(
            windows::Win32::Foundation::POINT { x: 0, y: 0 },
            MONITOR_DEFAULTTOPRIMARY,
        );
        let (mut dpi_x, mut dpi_y) = (0u32, 0u32);
        // MONITOR_DPI_TYPE MDT_EFFECTIVE_DPI = 0.
        let _ = GetDpiForMonitor(
            monitor,
            windows::Win32::UI::HiDpi::MONITOR_DPI_TYPE(0),
            &mut dpi_x,
            &mut dpi_y,
        );
        if dpi_x > 0 {
            return crate::icons::icon_size_for_dpi(16, dpi_x);
        }
        let dpi = GetDpiForSystem();
        if dpi > 0 {
            let px = GetSystemMetricsForDpi(SM_CXSMICON, dpi);
            if px > 0 {
                return px as u32;
            }
        }
    }
    32
}

/// UX-W-12: tray strings follow the app language (settings), not always
/// English. `fa` selects Persian.
fn tray_label_and_tip_for(
    state: tod_core::ConnState,
    blocked: bool,
    fa: bool,
) -> (&'static str, &'static str) {
    if blocked {
        return if fa {
            ("قطع اتصال", "Todnet — ترافیک مسدود است")
        } else {
            ("Disconnect", "Todnet — Kill switch blocking")
        };
    }
    match state {
        tod_core::ConnState::Connected => {
            if fa {
                ("قطع اتصال", "Todnet — متصل شد")
            } else {
                ("Disconnect", "Todnet — Connected")
            }
        }
        tod_core::ConnState::Connecting => {
            if fa {
                ("لغو", "Todnet — در حال اتصال…")
            } else {
                ("Cancel", "Todnet — Connecting…")
            }
        }
        tod_core::ConnState::Disconnecting => {
            if fa {
                ("در حال قطع…", "Todnet — در حال قطع…")
            } else {
                ("Disconnecting…", "Todnet — Disconnecting…")
            }
        }
        tod_core::ConnState::Error => {
            if fa {
                ("اتصال", "Todnet — خطا")
            } else {
                ("Connect", "Todnet — Error")
            }
        }
        tod_core::ConnState::Disconnected => {
            if fa {
                ("اتصال", "Todnet — قطع‌شده")
            } else {
                ("Connect", "Todnet — Disconnected")
            }
        }
    }
}

/// PLT-W-07: tray-connect failure surfacing text (notice title + body),
/// with the not-elevated TUN case named explicitly.
fn tray_failure_text(error: &str, fa: bool) -> (String, String) {
    if error.contains("administrator") {
        if fa {
            (
                "دسترسی مدیر لازم است".to_string(),
                "حالت تمام‌برنامه نیازمند دسترسی مدیر است — Todnet را به‌عنوان مدیر دوباره اجرا کنید.".to_string(),
            )
        } else {
            (
                "Administrator rights required".to_string(),
                "All-apps mode needs administrator rights — restart Todnet as administrator to connect.".to_string(),
            )
        }
    } else if fa {
        (
            "اتصال ناموفق بود".to_string(),
            error.chars().take(160).collect(),
        )
    } else {
        (
            "Connection failed".to_string(),
            error.chars().take(160).collect(),
        )
    }
}

pub fn create_tray(engine: &Arc<Engine>, _url: &str, fa: bool) -> anyhow::Result<Tray> {
    let menu = Menu::new();
    let show = MenuItem::new(
        if fa {
            "باز کردن Todnet"
        } else {
            "Open Todnet"
        },
        true,
        None,
    );
    let sep = PredefinedMenuItem::separator();
    let st = engine.status();
    let (toggle_label, tooltip) = tray_label_and_tip_for(st.state, st.blocked, fa);
    let toggle = MenuItem::new(toggle_label, true, None);
    let quit = MenuItem::new(
        if fa {
            "خروج از Todnet"
        } else {
            "Quit Todnet"
        },
        true,
        None,
    );
    menu.append(&show)
        .context("adding the Open item to the tray menu")?;
    menu.append(&toggle)
        .context("adding the Connect item to the tray menu")?;
    menu.append(&sep)
        .context("adding the tray menu separator")?;
    menu.append(&quit)
        .context("adding the Quit item to the tray menu")?;

    let show_id = show.id().clone();
    let toggle_id = toggle.id().clone();
    let quit_id = quit.id().clone();
    let icon = crate::icons::tray_icon_art(tray_art_for(st.state, st.blocked), tray_icon_size());

    let tray = TrayIconBuilder::new()
        .with_tooltip(tooltip)
        .with_menu(Box::new(menu.clone()))
        .with_icon(icon)
        .with_title("Todnet")
        .build()
        .context("creating the tray icon")?;

    Ok(Tray {
        _menu: menu,
        _tray: tray,
        show_id,
        toggle_id,
        quit_id,
        toggle,
        last_state: (st.state, st.blocked),
        icon_size: tray_icon_size(),
        notice_until: parking_lot::Mutex::new(None),
        wake_hook: parking_lot::Mutex::new(None),
    })
}

use anyhow::Context;

// make_icon is gone; the complete .ico files live in `assets/` and are
// decoded in `crate::icons`.

/// Handle one menu selection (dispatched via the muda event handler ->
/// window proxy). Returns true when the app should quit.
pub fn handle_menu_event(
    tray: &Tray,
    engine: &Arc<Engine>,
    state: &Arc<AppState>,
    rt: &tokio::runtime::Handle,
    show: &dyn Fn(),
    id: &muda::MenuId,
) -> bool {
    if *id == tray.show_id {
        show();
    } else if *id == tray.toggle_id {
        let eng = engine.clone();
        let st = state.clone();
        // Spawn on the app's runtime: proxies live there, so a
        // short-lived runtime would kill the tasks on drop.
        rt.spawn(async move {
            let st_now = eng.status();
            if st_now.blocked || st_now.state == tod_core::ConnState::Connected {
                eng.disconnect().await;
            } else if st_now.state == tod_core::ConnState::Connecting {
                eng.cancel().await;
            } else if let Err(e) = tod_api::server::connect_default(&st).await {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Application,
                    format!("tray connect failed: {e}"),
                );
                // PLT-W-07: never silent — queue a tray notice (consumed
                // by the event loop into a tooltip) and surface the
                // window so the elevation/error affordances are visible.
                let fa = st.settings.get().language == "fa";
                *st.tray_notice.lock() = tray_failure_text(&e, fa);
                if let Some(f) = st.hooks.on_show.lock().as_ref() {
                    f();
                }
            }
        });
    } else if *id == tray.quit_id {
        return true;
    }
    false
}

/// True when a tray icon event is a left-click release (surface window).
pub fn is_show_click(ev: &TrayIconEvent) -> bool {
    matches!(
        ev,
        TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        }
    )
}

/// Drain tray + menu events. `show` is called to surface the window.
/// Returns true when the app should quit.
///
/// With muda/tray-icon event handlers registered (see win32.rs), menu and
/// icon events arrive as window-proxy events instead of the receiver
/// channels, so this only drains any stragglers and syncs icon state.
pub fn poll_events(
    tray: &mut Tray,
    engine: &Arc<Engine>,
    state: &Arc<AppState>,
    rt: &tokio::runtime::Handle,
    show: &dyn Fn(),
) -> bool {
    // Menu selections (fallback drain; primary path is handle_menu_event).
    while let Ok(ev) = MenuEvent::receiver().try_recv() {
        if handle_menu_event(tray, engine, state, rt, show, &ev.id) {
            return true;
        }
    }
    // Icon clicks (left-click surfaces the window).
    while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
        if is_show_click(&ev) {
            show();
        }
    }
    // PLT-W-14: resize the icon if the display DPI changed since it was
    // last applied (WM_DPICHANGED wakes the loop; this check is the belt).
    let size = tray_icon_size();
    if size != tray.icon_size {
        tray.icon_size = size;
        let st0 = engine.status();
        let _ = tray._tray.set_icon(Some(crate::icons::tray_icon_art(
            tray_art_for(st0.state, st0.blocked),
            size,
        )));
    }
    // Keep the state-worth of the icon in step with the engine: the
    // connected fox is bright, the cold one is not, so the tray says what
    // the tunnel is doing without a hover.
    let st = engine.status();
    let fa = state.settings.get().language == "fa";
    let cur = (st.state, st.blocked);
    if cur != tray.last_state {
        tray.last_state = cur;
        let _ = tray._tray.set_icon(Some(crate::icons::tray_icon_art(
            tray_art_for(st.state, st.blocked),
            tray_icon_size(),
        )));
        let (label, tooltip) = tray_label_and_tip_for(st.state, st.blocked, fa);
        tray.toggle.set_text(label);
        let _ = tray._tray.set_tooltip(Some(tooltip));
        *tray.notice_until.lock() = None;
    }
    // Restore the normal tooltip after a transient notice.
    let expired = notice_expired(*tray.notice_until.lock(), std::time::Instant::now());
    if expired {
        *tray.notice_until.lock() = None;
        let (_, tooltip) = tray_label_and_tip_for(tray.last_state.0, tray.last_state.1, fa);
        let _ = tray._tray.set_tooltip(Some(tooltip));
    }
    false
}

/// PLT-W-09: re-assert icon + tooltip after Explorer restarts
/// ("TaskbarCreated") — the old icon vanished with the old shell.
pub fn reassert(tray: &Tray, fa: bool) {
    let _ = tray._tray.set_icon(Some(crate::icons::tray_icon_art(
        tray_art_for(tray.last_state.0, tray.last_state.1),
        tray_icon_size(),
    )));
    let (_, tooltip) = tray_label_and_tip_for(tray.last_state.0, tray.last_state.1, fa);
    let _ = tray._tray.set_tooltip(Some(tooltip));
}

/// Show a short tray notice. The tray-icon crate does not expose a balloon
/// API, so the message is put in the tooltip for a few seconds — it is visible
/// on hover and, unlike the previous no-op, it is never silently discarded.
pub fn notify(tray: &Tray, title: &str, text: &str) {
    let message = if text.is_empty() {
        title.to_string()
    } else {
        format!("{title} — {text}")
    };
    let _ = tray._tray.set_tooltip(Some(&message));
    let ttl = std::time::Duration::from_secs(6);
    *tray.notice_until.lock() = Some(std::time::Instant::now() + ttl);
    // PLT-W-10: schedule the expiry wake — the event loop sleeps in
    // ControlFlow::Wait, so without this the notice tooltip sticks until
    // the next unrelated event. An earlier wake from a superseded notice
    // just re-checks `notice_expired` and leaves the newer notice alone.
    if let Some(hook) = tray.wake_hook.lock().clone() {
        std::thread::spawn(move || {
            std::thread::sleep(ttl + std::time::Duration::from_millis(100));
            hook();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{notice_expired, tray_art_for, tray_failure_text, tray_label_and_tip_for};
    use tod_core::ConnState;

    #[test]
    fn tray_art_per_state_is_not_binary() {
        // PLT-W-08: blocked/connecting/error must not reuse disconnected art.
        use crate::icons::TrayArtKind;
        assert_eq!(tray_art_for(ConnState::Connected, false), TrayArtKind::On);
        assert_eq!(
            tray_art_for(ConnState::Disconnected, false),
            TrayArtKind::Off
        );
        assert_eq!(
            tray_art_for(ConnState::Disconnecting, false),
            TrayArtKind::Off
        );
        assert_eq!(
            tray_art_for(ConnState::Connecting, false),
            TrayArtKind::Connecting
        );
        assert_eq!(tray_art_for(ConnState::Error, false), TrayArtKind::Error);
        // Blocked wins over every state, incl. Connected/Error.
        assert_eq!(
            tray_art_for(ConnState::Connected, true),
            TrayArtKind::Blocked
        );
        assert_eq!(
            tray_art_for(ConnState::Disconnected, true),
            TrayArtKind::Blocked
        );
        assert_eq!(tray_art_for(ConnState::Error, true), TrayArtKind::Blocked);
    }

    #[test]
    fn notice_expiry_predicate_boundaries() {
        // PLT-W-10: expiry is a pure deadline check; the scheduled wake
        // (notify) is what guarantees this gets evaluated while idle.
        let now = std::time::Instant::now();
        assert!(!notice_expired(None, now));
        assert!(!notice_expired(
            Some(now + std::time::Duration::from_secs(6)),
            now
        ));
        assert!(notice_expired(Some(now), now));
        assert!(notice_expired(
            Some(now - std::time::Duration::from_millis(1)),
            now
        ));
    }

    #[test]
    fn label_and_tip_per_state() {
        assert_eq!(
            tray_label_and_tip_for(ConnState::Connected, false, false),
            ("Disconnect", "Todnet — Connected")
        );
        assert_eq!(
            tray_label_and_tip_for(ConnState::Connected, true, false),
            ("Disconnect", "Todnet — Kill switch blocking")
        );
        assert_eq!(
            tray_label_and_tip_for(ConnState::Connecting, false, false).0,
            "Cancel"
        );
        assert_eq!(
            tray_label_and_tip_for(ConnState::Disconnected, false, false),
            ("Connect", "Todnet — Disconnected")
        );
        assert_eq!(
            tray_label_and_tip_for(ConnState::Error, false, false).0,
            "Connect"
        );
    }

    #[test]
    fn persian_tray_strings_and_failure_text() {
        // UX-W-12: FA tray follows the app language; PLT-W-07: the
        // not-elevated failure names the remedy in both languages.
        assert_eq!(
            tray_label_and_tip_for(ConnState::Connected, false, true),
            ("قطع اتصال", "Todnet — متصل شد")
        );
        assert_eq!(
            tray_label_and_tip_for(ConnState::Disconnected, false, true).0,
            "اتصال"
        );
        let (title, body) = tray_failure_text("TUN mode requires administrator rights", false);
        assert!(title.contains("Administrator"));
        assert!(body.contains("administrator rights"));
        let (fa_title, _) = tray_failure_text("TUN mode requires administrator rights", true);
        assert!(fa_title.contains("مدیر"));
        let (generic_title, generic_body) = tray_failure_text("edge refused", false);
        assert_eq!(generic_title, "Connection failed");
        assert_eq!(generic_body, "edge refused");
    }

    #[test]
    fn blocked_wins_over_every_state() {
        for state in [
            ConnState::Connected,
            ConnState::Connecting,
            ConnState::Disconnecting,
            ConnState::Error,
            ConnState::Disconnected,
        ] {
            assert_eq!(
                tray_label_and_tip_for(state, true, false),
                ("Disconnect", "Todnet — Kill switch blocking"),
                "state={state:?}"
            );
        }
    }
}
