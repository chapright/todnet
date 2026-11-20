//! Notification-area tray via `tray-icon` + `muda`.
//! Matches Go `internal/win/tray.go`: show/toggle/quit + tooltip.

use std::sync::Arc;

use foxy_api::server::AppState;
use foxy_net::engine::Engine;
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

pub struct Tray {
    _menu: Menu,
    _tray: TrayIcon,
    show_id: muda::MenuId,
    toggle_id: muda::MenuId,
    quit_id: muda::MenuId,
    toggle: MenuItem,
    is_connected: bool,
    notice_until: std::sync::Mutex<Option<std::time::Instant>>,
}

pub fn create_tray(engine: &Arc<Engine>, _url: &str) -> anyhow::Result<Tray> {
    let menu = Menu::new();
    let show = MenuItem::new("Open Todnet", true, None);
    let sep = PredefinedMenuItem::separator();
    let toggle_label = if engine.status().state == foxy_core::ConnState::Connected {
        "Disconnect"
    } else {
        "Connect"
    };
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
    let connected = engine.status().state == foxy_core::ConnState::Connected;
    let icon = crate::icons::tray_icon(
        if connected {
            crate::icons::APP_ICON
        } else {
            crate::icons::TRAY_OFF_ICON
        },
        32,
    );

    let tray = TrayIconBuilder::new()
        .with_tooltip("Todnet")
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
        is_connected: connected,
        notice_until: std::sync::Mutex::new(None),
    })
}

use anyhow::Context;

// make_icon is gone; the complete .ico files live in `assets/` and are
// decoded in `crate::icons`.

/// Drain tray + menu events. `show` is called to surface the window.
/// Returns true when the app should quit.
pub fn poll_events(
    tray: &mut Tray,
    engine: &Arc<Engine>,
    state: &Arc<AppState>,
    rt: &tokio::runtime::Handle,
    show: &dyn Fn(),
) -> bool {
    // Menu selections.
    while let Ok(ev) = MenuEvent::receiver().try_recv() {
        if ev.id == tray.show_id {
            show();
        } else if ev.id == tray.toggle_id {
            let eng = engine.clone();
            let st = state.clone();
            // Spawn on the app's runtime: proxies live there, so a
            // short-lived runtime would kill the tasks on drop.
            rt.spawn(async move {
                if eng.status().state == foxy_core::ConnState::Connected {
                    eng.disconnect().await;
                } else if let Err(e) = foxy_api::server::connect_default(&st).await {
                    foxy_core::log::warn_at(
                        foxy_core::log::Layer::Application,
                        format!("tray connect failed: {e}"),
                    );
                }
            });
        } else if ev.id == tray.quit_id {
            return true;
        }
    }
    // Icon clicks (left-click surfaces the window).
    while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = ev
        {
            show();
        }
    }
    // Keep the state-worth of the icon in step with the engine: the
    // connected fox is bright, the cold one is not, so the tray says what
    // the tunnel is doing without a hover.
    let connected = engine.status().state == foxy_core::ConnState::Connected;
    if connected != tray.is_connected {
        tray.is_connected = connected;
        let _ = tray._tray.set_icon(Some(crate::icons::tray_icon(
            if connected {
                crate::icons::APP_ICON
            } else {
                crate::icons::TRAY_OFF_ICON
            },
            32,
        )));
        let label = if connected { "Disconnect" } else { "Connect" };
        tray.toggle.set_text(label);
        let _ = tray._tray.set_tooltip(Some("Todnet"));
        *tray.notice_until.lock().unwrap() = None;
    }
    // Restore the normal tooltip after a transient notice.
    let expired = tray
        .notice_until
        .lock()
        .unwrap()
        .is_some_and(|until| until <= std::time::Instant::now());
    if expired {
        *tray.notice_until.lock().unwrap() = None;
        let _ = tray._tray.set_tooltip(Some("Todnet"));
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
    *tray.notice_until.lock().unwrap() =
        Some(std::time::Instant::now() + std::time::Duration::from_secs(6));
}

#[allow(dead_code)]
fn _unused(_t: Arc<()>) {}
