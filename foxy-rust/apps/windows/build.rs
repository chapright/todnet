//! Windows resources for Todnet.exe: the fox icon and the VERSIONINFO block.
//!
//! The Go build carried these in `rsrc_windows_amd64.syso`; without an
//! equivalent the exe had no Explorer icon and — worse for the trojan
//! detection (Trojan:Win32/Bearfoos.A!ml, an ML verdict) — no identity at
//! all. Company, product name, version and the original filename are the
//! provenance those scanners read first; a bare, resource-less binary is
//! exactly the shape they distrust.

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());

    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/icon.ico");
    res.set("FileDescription", "Todnet");
    res.set("ProductName", "Todnet");
    res.set("OriginalFilename", "Todnet.exe");
    res.set("CompanyName", "Todnet");
    res.set("LegalCopyright", "MIT");
    res.set("FileVersion", &version);
    res.set("ProductVersion", &version);
    if let Err(e) = res.compile() {
        // A missing rc.exe should not break a dev build, but an exe without
        // its icon/VERSIONINFO is exactly the shape AV heuristics distrust —
        // a release binary must never ship resource-less, so fail the build.
        if std::env::var("PROFILE").as_deref() == Ok("release") {
            panic!("could not compile Windows resources for release build (rc.exe missing?): {e}");
        }
        println!("cargo:warning=could not compile Windows resources (icon/VERSIONINFO): {e}");
    }
}
