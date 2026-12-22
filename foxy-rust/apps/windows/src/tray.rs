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

/// Small-icon size in physical pixels for the current system DPI
/// (SM_CXSMICON via GetSystemMetricsForDpi), falling back to 32px.
fn tray_icon_size() -> u32 {
    use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetSystemMetricsForDpi};
    use windows::Win32::UI::WindowsAndMessaging::SM_CXSMICON;
    unsafe {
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

fn tray_label_and_tip(state: tod_core::ConnState, blocked: bool) -> (&'static str, &'static str) {
    if blocked {
        ("Disconnect", "Todnet — Kill switch blocking")
    } else {
        match state {
            tod_core::ConnState::Connected => ("Disconnect", "Todnet — Connected"),
            tod_core::ConnState::Connecting => ("Cancel", "Todnet — Connecting…"),
            tod_core::ConnState::Disconnecting => ("Disconnecting…", "Todnet — Disconnecting…"),
            tod_core::ConnState::Error => ("Connect", "Todnet — Error"),
            tod_core::ConnState::Disconnected => ("Connect", "Todnet — Disconnected"),
        }
    }
}

pub fn create_tray(engine: &Arc<Engine>, _url: &str) -> anyhow::Result<Tray> {
    let menu = Menu::new();
    let show = MenuItem::new("Open Todnet", true, None);
    let sep = PredefinedMenuItem::separator();
    let st = engine.status();
    let (toggle_label, tooltip) = tray_label_and_tip(st.state, st.blocked);
    let toggle = MenuItem::new(toggle_label, true, None);
    let quit = MenuItem::new("Quit Todnet", true, None);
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
    let connected = st.state == tod_core::ConnState::Connected;
    let icon = crate::icons::tray_icon(
        if connected {
            crate::icons::APP_ICON
        } else {
            crate::icons::TRAY_OFF_ICON
        },
        tray_icon_size(),
    );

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
    // Keep the state-worth of the icon in step with the engine: the
    // connected fox is bright, the cold one is not, so the tray says what
    // the tunnel is doing without a hover.
    let st = engine.status();
    let cur = (st.state, st.blocked);
    if cur != tray.last_state {
        tray.last_state = cur;
        let connected = st.state == tod_core::ConnState::Connected;
        let _ = tray._tray.set_icon(Some(crate::icons::tray_icon(
            if connected {
                crate::icons::APP_ICON
            } else {
                crate::icons::TRAY_OFF_ICON
            },
            tray_icon_size(),
        )));
        let (label, tooltip) = tray_label_and_tip(st.state, st.blocked);
        tray.toggle.set_text(label);
        let _ = tray._tray.set_tooltip(Some(tooltip));
        *tray.notice_until.lock() = None;
    }
    // Restore the normal tooltip after a transient notice.
    let expired = notice_expired(*tray.notice_until.lock(), std::time::Instant::now());
    if expired {
        *tray.notice_until.lock() = None;
        let (_, tooltip) = tray_label_and_tip(tray.last_state.0, tray.last_state.1);
        let _ = tray._tray.set_tooltip(Some(tooltip));
    }
    false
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
    use super::{notice_expired, tray_label_and_tip};
    use tod_core::ConnState;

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
            tray_label_and_tip(ConnState::Connected, false),
            ("Disconnect", "Todnet — Connected")
        );
        assert_eq!(
            tray_label_and_tip(ConnState::Connected, true),
            ("Disconnect", "Todnet — Kill switch blocking")
        );
        assert_eq!(tray_label_and_tip(ConnState::Connecting, false).0, "Cancel");
        assert_eq!(
            tray_label_and_tip(ConnState::Disconnected, false),
            ("Connect", "Todnet — Disconnected")
        );
        assert_eq!(tray_label_and_tip(ConnState::Error, false).0, "Connect");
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
                tray_label_and_tip(state, true),
                ("Disconnect", "Todnet — Kill switch blocking"),
                "state={state:?}"
            );
        }
    }
}
