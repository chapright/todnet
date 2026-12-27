use std::path::PathBuf;
use std::sync::OnceLock;

/// Optional override set by platform hosts that know their private storage
/// location (the Android shell derives it from the Activity).
static OVERRIDE: OnceLock<PathBuf> = OnceLock::new();

/// Point the data directory at an explicit location. First call wins.
pub fn set_dir(p: impl Into<PathBuf>) {
    let p = p.into();
    let _ = std::fs::create_dir_all(&p);
    restrict_path(&p);
    let _ = OVERRIDE.set(p);
}

#[cfg(test)]
fn ensure_test_dir() {
    static TEST_DIR: OnceLock<PathBuf> = OnceLock::new();
    let _ = TEST_DIR.get_or_init(|| {
        let d = std::env::temp_dir().join(format!("tod-core-test-appdir-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&d);
        let _ = OVERRIDE.set(d.clone());
        d
    });
}

/// Per-user data directory. Windows: `%APPDATA%\Todnet`.
#[cfg(target_os = "windows")]
pub fn dir() -> anyhow::Result<PathBuf> {
    #[cfg(test)]
    ensure_test_dir();
    if let Some(p) = OVERRIDE.get() {
        return Ok(p.clone());
    }
    let base = dirs::data_dir().ok_or_else(|| anyhow::anyhow!("no AppData directory"))?;
    let d = base.join("Todnet");
    std::fs::create_dir_all(&d)?;
    // SEC-W-10: owner-only DACL on the data dir (once per process).
    restrict_appdir_once(&d);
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

/// SEC-W-10: best-effort owner-only DACL (protected, full control for the
/// current user's SID and nobody else) on sensitive paths — defence in
/// depth if the profile ACL is loosened/copied. Any failure is logged and
/// ignored: the inherited profile DACL still applies, and startup must
/// never fail (or lock the user out) over hardening.
#[cfg(target_os = "windows")]
pub fn restrict_path(path: &std::path::Path) {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Foundation::{CloseHandle, LocalFree, HLOCAL};
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SetNamedSecurityInfoW, SE_FILE_OBJECT,
    };
    use windows::Win32::Security::{
        TokenUser, DACL_SECURITY_INFORMATION, PSID, TOKEN_QUERY, TOKEN_USER,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let apply = |target: &std::path::Path| -> Result<(), String> {
            // Current user SID as an SDDL string.
            let mut token = windows::Win32::Foundation::HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
                .map_err(|e| format!("OpenProcessToken: {e}"))?;
            let mut needed = 0u32;
            let _ = windows::Win32::Security::GetTokenInformation(
                token,
                TokenUser,
                None,
                0,
                &mut needed,
            );
            let mut buf = vec![0u8; needed as usize];
            let r = windows::Win32::Security::GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                needed,
                &mut needed,
            );
            let _ = CloseHandle(token);
            r.map_err(|e| format!("GetTokenInformation(TokenUser): {e}"))?;
            let user = &*(buf.as_ptr().cast::<TOKEN_USER>());
            let mut sid_str: windows::core::PWSTR = windows::core::PWSTR::null();
            ConvertSidToStringSidW(user.User.Sid, &mut sid_str)
                .map_err(|e| format!("ConvertSidToStringSidW: {e}"))?;
            let sid = sid_str.to_string().map_err(|e| format!("SID utf16: {e}"))?;
            let _ = LocalFree(Some(HLOCAL(sid_str.0.cast())));
            let sddl = format!("D:P(A;;FA;;;{sid})");
            let sddl_w: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
            let mut sd = windows::Win32::Security::PSECURITY_DESCRIPTOR(std::ptr::null_mut());
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                windows::core::PCWSTR(sddl_w.as_ptr()),
                1,
                &mut sd,
                None,
            )
            .map_err(|e| format!("ConvertStringSecurityDescriptor: {e}"))?;
            let target_w: Vec<u16> = target
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let dacl = if sd.0.is_null() {
                None
            } else {
                Some(sd.0.cast::<windows::Win32::Security::ACL>() as *const _)
            };
            let rc = SetNamedSecurityInfoW(
                windows::core::PCWSTR(target_w.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None::<PSID>,
                None::<PSID>,
                dacl,
                None,
            );
            if !sd.0.is_null() {
                let _ = LocalFree(Some(HLOCAL(sd.0.cast())));
            }
            if rc.0 != 0 {
                return Err(format!(
                    "SetNamedSecurityInfoW({}): {}",
                    target.display(),
                    rc.0
                ));
            }
            Ok(())
        };
        if let Err(e) = apply(path) {
            crate::log::warn_at(
                crate::log::Layer::Security,
                format!("could not set owner-only DACL on {}: {e}", path.display()),
            );
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn restrict_path(_path: &std::path::Path) {}

/// SEC-W-10: apply the owner-only DACL to the data directory once per
/// process (and to its token file when present).
#[cfg(target_os = "windows")]
fn restrict_appdir_once(d: &std::path::Path) {
    use std::collections::HashSet;
    use std::sync::Mutex as StdMutex;
    static DONE: OnceLock<StdMutex<HashSet<PathBuf>>> = OnceLock::new();
    let set = DONE.get_or_init(|| StdMutex::new(HashSet::new()));
    let fresh = set
        .lock()
        .map(|mut g| g.insert(d.to_path_buf()))
        .unwrap_or(false);
    if fresh {
        restrict_path(d);
        let token_file = d.join("api-token");
        if token_file.exists() {
            restrict_path(&token_file);
        }
    }
}
