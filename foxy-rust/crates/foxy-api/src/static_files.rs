//! Embedded web bundle. Populated at compile time from `../../web`
//! (the shared UI, copied from the Go build). In development the files
//! are loaded from disk so UI edits show up without a rebuild.

use rust_embed::RustEmbed;

#[derive(RustEmbed)]
#[folder = "../../web"]
pub struct WebAssets;

pub fn lookup(path: &str) -> Option<(Vec<u8>, &'static str)> {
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
    Some((file.data.into_owned(), mime))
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
