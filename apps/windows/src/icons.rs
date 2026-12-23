//! .ico decoding for the window, taskbar and notification-area icons.
//!
//! The complete .ico files are embedded straight from `assets/`, the same
//! files the Go build used (`ui/icon.ico`, `ui/icon-tray-off.ico`). The
//! exe's own Explorer icon comes separately from `build.rs`.

use tao::window::Icon;

/// The app icon: window, taskbar and connected tray state.
pub const APP_ICON: &[u8] = include_bytes!("../assets/icon.ico");

/// The cold mark shown in the notification area while the tunnel is down.
pub const TRAY_OFF_ICON: &[u8] = include_bytes!("../assets/icon-tray-off.ico");

/// Decode a complete .ico file into raw RGBA, scaled to `size` pixels
/// (0 keeps the largest frame's native size). ICOs written by modern tools
/// carry PNG-compressed frames, so `image` is what reads them.
pub fn decode_rgba(ico: &[u8], size: u32) -> Option<(Vec<u8>, u32, u32)> {
    let img = image::load_from_memory(ico).ok()?;
    let img = if size > 0 && (img.width() != size || img.height() != size) {
        image::DynamicImage::ImageRgba8(image::imageops::resize(
            &img.to_rgba8(),
            size,
            size,
            image::imageops::FilterType::Lanczos3,
        ))
    } else {
        img
    };
    let rgba = img.to_rgba8().into_raw();
    Some((rgba, img.width(), img.height()))
}

/// A tao window icon of `size` pixels from a complete .ico file.
pub fn window_icon(ico: &[u8], size: u32) -> Option<Icon> {
    let (rgba, w, h) = decode_rgba(ico, size)?;
    Icon::from_rgba(rgba, w, h).ok()
}

/// A tray icon of `size` pixels from a complete .ico file. Means no panic
/// and a 1×1 black square when the assets are unreadable, so the tray still
/// exists in a broken build instead of aborting.
pub fn tray_icon(ico: &[u8], size: u32) -> tray_icon::Icon {
    let (rgba, w, h) = decode_rgba(ico, size).unwrap_or((vec![0, 0, 0, 255], 1, 1));
    tray_icon::Icon::from_rgba(rgba, w, h)
        .unwrap_or_else(|_| tray_icon::Icon::from_rgba(vec![0, 0, 0, 255], 1, 1).unwrap())
}

/// PLT-W-14: physical pixel size for a logical icon size at `dpi`
/// (96 = 100%). Zero DPI (query failed) keeps the logical size.
pub fn icon_size_for_dpi(logical_px: u32, dpi: u32) -> u32 {
    if dpi == 0 || logical_px == 0 {
        return logical_px.max(1);
    }
    (((logical_px as u64) * (dpi as u64) + 48) / 96).max(1) as u32
}

/// PLT-W-08: tray art per engine state. The icon used to be binary (bright
/// fox only for Connected, cold fox for everything else — blocked, the most
/// "protected" state, got the disconnected art). Badged variants are drawn
/// procedurally over the embedded fox art, so no new assets are needed:
/// Blocked = bright fox + red "!" badge, Connecting = bright fox + amber
/// "…" badge, Error = cold fox + red "×" badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayArtKind {
    On,
    Off,
    Blocked,
    Connecting,
    Error,
}

fn set_px(rgba: &mut [u8], w: i32, h: i32, x: i32, y: i32, c: [u8; 4]) {
    if x < 0 || y < 0 || x >= w || y >= h {
        return;
    }
    let i = ((y * w + x) * 4) as usize;
    if i + 4 <= rgba.len() {
        rgba[i..i + 4].copy_from_slice(&c);
    }
}

/// Draws the state badge for `kind` into an RGBA buffer (no-op for On/Off).
pub fn apply_tray_badge(rgba: &mut [u8], w: u32, h: u32, kind: TrayArtKind) {
    let (badge, glyph): ([u8; 4], char) = match kind {
        TrayArtKind::On | TrayArtKind::Off => return,
        TrayArtKind::Blocked => ([220, 38, 38, 255], '!'),
        TrayArtKind::Connecting => ([217, 160, 38, 255], '…'),
        TrayArtKind::Error => ([220, 38, 38, 255], '×'),
    };
    let (wi, hi) = (w as i32, h as i32);
    if wi < 8 || hi < 8 {
        return;
    }
    let r = (wi.min(hi) / 5).clamp(3, 6);
    let (cx, cy) = (wi - r - 1, hi - r - 1);
    let white: [u8; 4] = [255, 255, 255, 255];
    for dy in -r..=r {
        for dx in -r..=r {
            if dx * dx + dy * dy <= r * r {
                set_px(rgba, wi, hi, cx + dx, cy + dy, badge);
            }
        }
    }
    match glyph {
        '!' => {
            for dy in (-(r - 1))..=1 {
                set_px(rgba, wi, hi, cx, cy + dy, white);
            }
            set_px(rgba, wi, hi, cx, cy + r - 1, white);
        }
        '…' => {
            for dx in [-(r - 1), 0, r - 1] {
                set_px(rgba, wi, hi, cx + dx, cy, white);
                if r >= 4 {
                    set_px(rgba, wi, hi, cx + dx, cy + 1, white);
                }
            }
        }
        _ => {
            // '×': both diagonals.
            for t in (-(r - 1))..=(r - 1) {
                set_px(rgba, wi, hi, cx + t, cy + t, white);
                set_px(rgba, wi, hi, cx + t, cy - t, white);
            }
        }
    }
}

/// Tray icon for `kind`, badged variants drawn over the embedded art.
pub fn tray_icon_art(kind: TrayArtKind, size: u32) -> tray_icon::Icon {
    let base = match kind {
        TrayArtKind::Blocked | TrayArtKind::Connecting | TrayArtKind::On => APP_ICON,
        TrayArtKind::Off | TrayArtKind::Error => TRAY_OFF_ICON,
    };
    match decode_rgba(base, size) {
        Some((mut rgba, w, h)) => {
            apply_tray_badge(&mut rgba, w, h, kind);
            tray_icon::Icon::from_rgba(rgba, w, h)
                .unwrap_or_else(|_| tray_icon::Icon::from_rgba(vec![0, 0, 0, 255], 1, 1).unwrap())
        }
        None => tray_icon(base, size),
    }
}

#[cfg(test)]
mod tests {
    use super::{apply_tray_badge, decode_rgba, TrayArtKind, APP_ICON, TRAY_OFF_ICON};

    #[test]
    fn embedded_icons_decode_at_requested_size() {
        let (rgba, w, h) = decode_rgba(APP_ICON, 32).expect("app icon decodes");
        assert_eq!((w, h), (32, 32));
        assert_eq!(rgba.len(), 32 * 32 * 4);
        let (rgba, w, h) = decode_rgba(TRAY_OFF_ICON, 16).expect("tray icon decodes");
        assert_eq!((w, h), (16, 16));
        assert_eq!(rgba.len(), 16 * 16 * 4);
    }

    #[test]
    fn tray_badges_change_only_the_corner_and_differ_per_state() {
        // PLT-W-08: every non-On/Off state must be visibly distinct from the
        // plain art, the badge must stay in the corner, and On/Off are no-ops.
        let (base, w, h) = decode_rgba(APP_ICON, 32).expect("app icon decodes");
        let mut on = base.clone();
        apply_tray_badge(&mut on, w, h, TrayArtKind::On);
        assert_eq!(on, base, "On must not draw a badge");

        let mut blocked = base.clone();
        apply_tray_badge(&mut blocked, w, h, TrayArtKind::Blocked);
        let mut connecting = base.clone();
        apply_tray_badge(&mut connecting, w, h, TrayArtKind::Connecting);
        assert_ne!(blocked, base);
        assert_ne!(connecting, base);
        assert_ne!(blocked, connecting, "blocked and connecting badges differ");

        // The badge region is the bottom-right corner; the top-left and the
        // top-right of the fox are untouched by every badge.
        let px = |buf: &[u8], x: u32, y: u32| -> [u8; 4] {
            let i = ((y * w + x) * 4) as usize;
            buf[i..i + 4].try_into().unwrap()
        };
        for buf in [&blocked, &connecting] {
            assert_eq!(px(buf, 1, 1), px(&base, 1, 1), "top-left changed");
            assert_eq!(px(buf, w - 1, 1), px(&base, w - 1, 1), "top-right changed");
        }
        // Red badge present for Blocked, amber for Connecting (corner pixel).
        assert_eq!(px(&blocked, w - 3, h - 3)[0], 220);
        assert_eq!(px(&connecting, w - 3, h - 3)[0], 217);
    }

    #[test]
    fn icon_size_scales_with_dpi() {
        // PLT-W-14: 16px small icon at 96/144/192 dpi, zero-dpi fallback.
        use super::icon_size_for_dpi;
        assert_eq!(icon_size_for_dpi(16, 96), 16);
        assert_eq!(icon_size_for_dpi(16, 144), 24);
        assert_eq!(icon_size_for_dpi(16, 192), 32);
        assert_eq!(icon_size_for_dpi(32, 120), 40);
        assert_eq!(icon_size_for_dpi(16, 0), 16);
        assert_eq!(icon_size_for_dpi(16, 72), 12);
    }

    #[test]
    fn garbage_input_is_none_not_panic() {
        assert!(decode_rgba(b"not an icon", 32).is_none());
        assert!(decode_rgba(&[], 32).is_none());
    }
}
