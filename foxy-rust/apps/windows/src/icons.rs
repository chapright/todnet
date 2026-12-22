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

#[cfg(test)]
mod tests {
    use super::{decode_rgba, APP_ICON, TRAY_OFF_ICON};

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
    fn garbage_input_is_none_not_panic() {
        assert!(decode_rgba(b"not an icon", 32).is_none());
        assert!(decode_rgba(&[], 32).is_none());
    }
}
