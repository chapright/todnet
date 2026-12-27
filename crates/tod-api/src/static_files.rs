//! Embedded UI bundle. Populated at compile time from `../../ui`.

use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../ui"]
pub struct WebAssets;

pub fn lookup(path: &str) -> Option<(std::borrow::Cow<'static, [u8]>, &'static str)> {
    let p = path.trim_start_matches('/');
    let p = if p.is_empty() { "index.html" } else { p };
    // The interface lives at icon.ico; browsers look for favicon.ico.
    let fallback = |p: &str| -> Option<&str> {
        if p == "favicon.ico" {
            Some("icon.ico")
        } else {
            None
        }
    };
    let file = WebAssets::get(p)
        .map(|f| (f, p))
        .or_else(|| fallback(p).and_then(|alt| WebAssets::get(alt).map(|f| (f, alt))));
    let (file, p) = file?;
    let mime = mime_for(p);
    // Borrowed straight from the embedded bundle: requesting a static asset
    // no longer copies its bytes on every hit.
    Some((file.data, mime))
}

pub fn mime_for(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "png" => "image/png",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}
