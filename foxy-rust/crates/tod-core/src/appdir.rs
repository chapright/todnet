use std::path::PathBuf;
use std::sync::OnceLock;

/// Optional override set by platform hosts that know their private storage
/// location (the Android shell derives it from the Activity).
static OVERRIDE: OnceLock<PathBuf> = OnceLock::new();

/// Point the data directory at an explicit location. First call wins.
pub fn set_dir(p: impl Into<PathBuf>) {
    let p = p.into();
    let _ = std::fs::create_dir_all(&p);
    let _ = OVERRIDE.set(p);
}

/// Per-user data directory. Windows: `%APPDATA%\Todnet`.
#[cfg(target_os = "windows")]
pub fn dir() -> anyhow::Result<PathBuf> {
    if let Some(p) = OVERRIDE.get() {
        return Ok(p.clone());
    }
    let base = dirs::data_dir().ok_or_else(|| anyhow::anyhow!("no AppData directory"))?;
    let d = base.join("Todnet");
    std::fs::create_dir_all(&d)?;
    Ok(d)
}

/// Android uses app-private storage; the shell calls [`set_dir`] with the
/// Activity's `getFilesDir()`. Falls back to the process temp dir.
#[cfg(target_os = "android")]
pub fn dir() -> anyhow::Result<PathBuf> {
    if let Some(p) = OVERRIDE.get() {
        return Ok(p.clone());
    }
    let d = std::env::temp_dir().join("todnet");
    std::fs::create_dir_all(&d)?;
    Ok(d)
}

#[cfg(not(any(target_os = "windows", target_os = "android")))]
pub fn dir() -> anyhow::Result<PathBuf> {
    if let Some(p) = OVERRIDE.get() {
        return Ok(p.clone());
    }
    let mut p = dirs::data_dir().unwrap_or_else(std::env::temp_dir);
    p.push("Todnet");
    std::fs::create_dir_all(&p)?;
    Ok(p)
}

/// Whether this process carries an elevated (admin) token. Windows:
/// TokenElevation query; other platforms: false (no UAC equivalent —
/// Android's VpnService consent is the platform gate there).
#[cfg(target_os = "windows")]
pub fn is_elevated() -> bool {
    use windows::Win32::Security::{
        GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token = windows::Win32::Foundation::HANDLE::default();
        let cur = GetCurrentProcess();
        if OpenProcessToken(cur, TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elevation = TOKEN_ELEVATION::default();
        let mut ret = 0u32;
        let r = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut std::ffi::c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret,
        );
        let _ = windows::Win32::Foundation::CloseHandle(token);
        r.is_ok() && elevation.TokenIsElevated != 0
    }
}

#[cfg(not(target_os = "windows"))]
pub fn is_elevated() -> bool {
    false
}

pub fn path(name: &str) -> PathBuf {
    if let Ok(d) = dir() {
        d.join(name)
    } else {
        PathBuf::from(name)
    }
}
