//! Windows WinINET system proxy. Matches Go `internal/win/sysproxy.go`:
//! snapshot pre-tunnel settings, persist a crash-recovery copy
//! (`proxy-restore.json`), point `ProxyServer` at `127.0.0.1:<http>`,
//! restore exactly on disconnect. Non-Windows builds are no-ops.

use parking_lot::Mutex;

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct ProxySnapshot {
    valid: bool,
    proxy_enable: u32,
    had_proxy_enable: bool,
    proxy_server: String,
    had_proxy_server: bool,
    proxy_override: String,
    had_proxy_override: bool,
    auto_config_url: String,
    had_auto_config: bool,
}

pub struct SystemProxy {
    inner: Mutex<SystemProxyInner>,
}

struct SystemProxyInner {
    snapshot: Option<ProxySnapshot>,
    applied: bool,
    /// PLT-W-05: the exact `ProxyServer` value Todnet wrote, so restore()
    /// skips overwriting a mid-session external/GPO change.
    applied_server: Option<String>,
}

impl SystemProxy {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(SystemProxyInner {
                snapshot: None,
                applied: false,
                applied_server: None,
            }),
        }
    }

    pub fn recover() -> bool {
        let path = tod_core::appdir::path("proxy-restore.json");
        tod_core::atomic::recover(&path);
        let data = match std::fs::read(&path) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
            Err(e) => {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Platform,
                    format!("could not read the system-proxy recovery snapshot: {e}"),
                );
                return false;
            }
        };
        let snap = match serde_json::from_slice::<ProxySnapshot>(&data) {
            Ok(snap) => snap,
            Err(e) => {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Platform,
                    format!("the system-proxy recovery snapshot is invalid: {e}"),
                );
                return false;
            }
        };
        if !snap.valid {
            tod_core::log::warn_at(
                tod_core::log::Layer::Platform,
                "the system-proxy recovery snapshot is not marked valid",
            );
            return false;
        }
        let p = SystemProxy::new();
        let mut inner = p.inner.lock();
        inner.snapshot = Some(snap);
        let ok = restore_snapshot(inner.snapshot.as_ref().unwrap());
        if !ok {
            // REL-W-18: keep the snapshot (never deleted on failure) and say
            // so at error level — the next launch retries the same restore.
            tod_core::log::error_at(
                tod_core::log::Layer::Platform,
                "could not restore the system proxy from the crash-recovery snapshot; the snapshot was kept for the next launch",
            );
        }
        if ok {
            if let Err(e) = std::fs::remove_file(&path) {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Platform,
                    format!("could not remove the restored system-proxy snapshot: {e}"),
                );
            }
            tod_core::log::info_at(
                tod_core::log::Layer::Platform,
                "restored the system proxy from the crash-recovery snapshot",
            );
        }
        ok
    }

    pub fn apply(&self, host: &str, port: u16) -> std::io::Result<()> {
        self.apply_with_bypass(host, port, &[])
    }

    /// Apply the system proxy, mirroring the user's bypass domains into
    /// WinINET's `ProxyOverride` so bypassed hosts skip the proxy at the OS
    /// level too (previously hardcoded to just `<local>`).
    pub fn apply_with_bypass(
        &self,
        host: &str,
        port: u16,
        bypass_domains: &[String],
    ) -> std::io::Result<()> {
        let proxy_override = build_proxy_override(bypass_domains);
        // Non-Windows has no system-proxy concept here: succeed as a no-op
        // WITHOUT snapshot/applied bookkeeping (callers must not conclude
        // proxy protection exists — the engine also skips this off-Windows).
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (host, port, &proxy_override);
            return Ok(());
        }
        #[allow(unreachable_code)]
        let mut inner = self.inner.lock();
        if inner.applied {
            write_proxy(host, port, &proxy_override)?;
            tod_core::log::info_at(
                tod_core::log::Layer::Platform,
                format!("system proxy reapplied at {host}:{port}"),
            );
            return Ok(());
        }
        let snap = capture_proxy().map_err(|e| {
            tod_core::log::error_at(
                tod_core::log::Layer::Platform,
                format!("could not capture the current system-proxy settings: {e}"),
            );
            e
        })?;
        inner.snapshot = Some(snap.clone());
        // Persist before touching the registry (crash safety), atomically:
        // a plain truncate-and-write could leave a corrupt snapshot after a
        // power loss in exactly the window this file exists for, and
        // recover() would then refuse to restore anything.
        let path = tod_core::appdir::path("proxy-restore.json");
        let data = serde_json::to_string_pretty(&snap).map_err(|e| {
            tod_core::log::error_at(
                tod_core::log::Layer::Platform,
                format!("could not serialize the system-proxy recovery snapshot: {e}"),
            );
            std::io::Error::new(std::io::ErrorKind::InvalidData, e)
        })?;
        tod_core::atomic::write(&path, data.as_bytes()).map_err(|e| {
            tod_core::log::error_at(
                tod_core::log::Layer::Platform,
                format!("could not persist the system-proxy recovery snapshot: {e}"),
            );
            std::io::Error::other(format!("{e}"))
        })?;
        match write_proxy(host, port, &proxy_override) {
            Ok(()) => {
                inner.applied = true;
                inner.applied_server = Some(format!("{host}:{port}"));
                tod_core::log::info_at(
                    tod_core::log::Layer::Platform,
                    format!("system proxy applied at {host}:{port}"),
                );
                Ok(())
            }
            Err(e) => {
                tod_core::log::error_at(
                    tod_core::log::Layer::Platform,
                    format!("could not apply the system proxy: {e}"),
                );
                if !restore_snapshot(&snap) {
                    tod_core::log::error_at(
                        tod_core::log::Layer::Platform,
                        "could not roll back the system proxy after an apply failure",
                    );
                }
                Err(e)
            }
        }
    }

    pub fn applied(&self) -> bool {
        self.inner.lock().applied
    }

    pub fn restore(&self) {
        let mut inner = self.inner.lock();
        // Also attempt when a snapshot exists but `applied` is false: an
        // apply whose write_proxy failed and whose immediate rollback also
        // failed leaves exactly that state, and restore() must be able to
        // retry from the snapshot instead of early-returning forever.
        if !inner.applied && inner.snapshot.is_none() {
            return;
        }
        let snap = inner.snapshot.clone();
        // PLT-W-05: if a third party (user, GPO, another app) changed
        // ProxyServer while Todnet was connected, do not overwrite their
        // newer setting on disconnect.
        if let Some(expected) = inner.applied_server.as_deref() {
            if let Some(current) = read_current_proxy_server() {
                if current != expected {
                    tod_core::log::warn_at(
                        tod_core::log::Layer::Platform,
                        "system ProxyServer changed externally during session; keeping the newer value instead of restoring snapshot",
                    );
                    inner.applied = false;
                    inner.applied_server = None;
                    let _ = std::fs::remove_file(tod_core::appdir::path("proxy-restore.json"));
                    return;
                }
            }
        }
        let restored = snap.as_ref().is_some_and(restore_snapshot);
        if !restored {
            tod_core::log::error_at(
                tod_core::log::Layer::Platform,
                "could not restore the previous system-proxy settings; the recovery snapshot was kept",
            );
            return;
        }
        inner.applied = false;
        inner.applied_server = None;
        let path = tod_core::appdir::path("proxy-restore.json");
        if let Err(e) = std::fs::remove_file(&path) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Platform,
                    format!("could not remove the system-proxy recovery snapshot: {e}"),
                );
            }
        }
        tod_core::log::info_at(
            tod_core::log::Layer::Platform,
            "previous system-proxy settings restored",
        );
    }
}

impl Default for SystemProxy {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(not(target_os = "windows"))]
fn read_current_proxy_server() -> Option<String> {
    None
}

#[cfg(not(target_os = "windows"))]
fn restore_snapshot(_snap: &ProxySnapshot) -> bool {
    true
}

#[cfg(not(target_os = "windows"))]
fn capture_proxy() -> std::io::Result<ProxySnapshot> {
    Ok(ProxySnapshot::default())
}

#[cfg(not(target_os = "windows"))]
fn write_proxy(_host: &str, _port: u16, _proxy_override: &str) -> std::io::Result<()> {
    Ok(())
}

/// Build the WinINET `ProxyOverride` value: `<local>` plus the bypass
/// domains (a bare domain also gets a `*.` entry so subdomains bypass too,
/// mirroring the proxy's own suffix matching).
fn build_proxy_override(bypass_domains: &[String]) -> String {
    let mut parts: Vec<String> = vec!["<local>".to_string()];
    for domain in bypass_domains {
        let domain = domain.trim().trim_end_matches('.');
        if domain.is_empty() {
            continue;
        }
        if let Some(bare) = domain.strip_prefix("*.") {
            parts.push(format!("*.{bare}"));
        } else {
            parts.push(domain.to_string());
            parts.push(format!("*.{domain}"));
        }
    }
    parts.join(";")
}

#[cfg(target_os = "windows")]
fn read_current_proxy_server() -> Option<String> {
    let key = open_key(false).ok()?;
    let mut found = None;
    let _ = with_key(&key, |k| {
        found = get_str(k, "ProxyServer");
        Ok(())
    });
    found
}

#[cfg(target_os = "windows")]
fn restore_snapshot(snap: &ProxySnapshot) -> bool {
    let r = (|| -> std::io::Result<()> {
        let key = open_key(true)?;
        with_key(&key, |k| {
            if snap.had_proxy_enable {
                set_u32(k, "ProxyEnable", snap.proxy_enable)
            } else {
                delete_value(k, "ProxyEnable");
                Ok(())
            }
        })?;
        with_key(&key, |k| {
            if snap.had_proxy_server {
                set_str(k, "ProxyServer", &snap.proxy_server)
            } else {
                delete_value(k, "ProxyServer");
                Ok(())
            }
        })?;
        with_key(&key, |k| {
            if snap.had_proxy_override {
                set_str(k, "ProxyOverride", &snap.proxy_override)
            } else {
                delete_value(k, "ProxyOverride");
                Ok(())
            }
        })?;
        with_key(&key, |k| {
            if snap.had_auto_config {
                set_str(k, "AutoConfigURL", &snap.auto_config_url)
            } else {
                delete_value(k, "AutoConfigURL");
                Ok(())
            }
        })?;
        Ok(())
    })();
    if r.is_ok() {
        broadcast_settings_change();
        true
    } else {
        tod_core::log::error_at(
            tod_core::log::Layer::Platform,
            "the Windows registry rejected the system-proxy restore",
        );
        false
    }
}

#[cfg(target_os = "windows")]
fn capture_proxy() -> std::io::Result<ProxySnapshot> {
    let mut snap = ProxySnapshot {
        valid: true,
        ..Default::default()
    };
    let key = open_key(false)?;
    with_key(&key, |k| {
        if let Some(v) = get_u32(k, "ProxyEnable") {
            snap.proxy_enable = v;
            snap.had_proxy_enable = true;
        }
        if let Some(v) = get_str(k, "ProxyServer") {
            snap.proxy_server = v;
            snap.had_proxy_server = true;
        }
        if let Some(v) = get_str(k, "ProxyOverride") {
            snap.proxy_override = v;
            snap.had_proxy_override = true;
        }
        if let Some(v) = get_str(k, "AutoConfigURL") {
            snap.auto_config_url = v;
            snap.had_auto_config = true;
        }
        Ok(())
    })?;
    tod_core::log::debug_at(
        tod_core::log::Layer::Platform,
        format!(
            "captured system-proxy snapshot proxy_enable={} proxy_server={} proxy_override={} auto_config={}",
            snap.had_proxy_enable,
            snap.had_proxy_server,
            snap.had_proxy_override,
            snap.had_auto_config
        ),
    );
    Ok(snap)
}

#[cfg(target_os = "windows")]
fn write_proxy(host: &str, port: u16, proxy_override: &str) -> std::io::Result<()> {
    let key = open_key(true)?;
    with_key(&key, |k| {
        set_u32(k, "ProxyEnable", 1)?;
        let server = format!("{host}:{port}");
        set_str(k, "ProxyServer", &server)?;
        set_str(k, "ProxyOverride", proxy_override)?;
        delete_value(k, "AutoConfigURL");
        Ok(())
    })?;
    broadcast_settings_change();
    Ok(())
}

#[cfg(target_os = "windows")]
mod winreg {
    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinInet::InternetSetOptionW;
    use windows::Win32::System::Registry::*;

    pub struct RegKey(pub HKEY);

    impl Drop for RegKey {
        fn drop(&mut self) {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }

    pub fn open_key(write: bool) -> std::io::Result<RegKey> {
        const SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings";
        use std::sync::OnceLock;
        static SUB: OnceLock<Vec<u16>> = OnceLock::new();
        let wide = SUB.get_or_init(|| SUBKEY.encode_utf16().chain(std::iter::once(0)).collect());
        let pc = PCWSTR(wide.as_ptr());
        let mut out = HKEY::default();
        let access = if write { KEY_WRITE } else { KEY_READ };
        let r = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, pc, None, access, &mut out) };
        if r.is_err() {
            return Err(std::io::Error::other(format!("RegOpenKeyExW: {r:?}")));
        }
        Ok(RegKey(out))
    }

    pub fn with_key<F: FnOnce(&HKEY) -> std::io::Result<()>>(
        key: &RegKey,
        f: F,
    ) -> std::io::Result<()> {
        f(&key.0)
    }

    fn name_wide(name: &str) -> Vec<u16> {
        name.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn get_u32(key: &HKEY, name: &str) -> Option<u32> {
        let wide = name_wide(name);
        let mut data = [0u8; 4];
        let mut len = data.len() as u32;
        let mut ty = REG_VALUE_TYPE(0);
        let r = unsafe {
            RegQueryValueExW(
                *key,
                PCWSTR(wide.as_ptr()),
                None,
                Some(&mut ty as *mut _),
                Some(data.as_mut_ptr()),
                Some(&mut len as *mut _),
            )
        };
        if r.is_err() {
            None
        } else {
            Some(u32::from_le_bytes(data))
        }
    }

    pub fn get_str(key: &HKEY, name: &str) -> Option<String> {
        let wide = name_wide(name);
        let mut len = 0u32;
        let r = unsafe {
            RegQueryValueExW(
                *key,
                PCWSTR(wide.as_ptr()),
                None,
                None,
                None,
                Some(&mut len as *mut _),
            )
        };
        if r.is_err() || len == 0 {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        let r = unsafe {
            RegQueryValueExW(
                *key,
                PCWSTR(wide.as_ptr()),
                None,
                None,
                Some(buf.as_mut_ptr()),
                Some(&mut len as *mut _),
            )
        };
        if r.is_err() {
            return None;
        }
        let usable = buf.len().saturating_sub(buf.len() % 2);
        let units: Vec<u16> = buf[..usable]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        let s = String::from_utf16_lossy(&units);
        Some(s.trim_end_matches('\0').to_string())
    }

    pub fn set_u32(key: &HKEY, name: &str, val: u32) -> std::io::Result<()> {
        let wide = name_wide(name);
        let bytes = val.to_le_bytes();
        let r =
            unsafe { RegSetValueExW(*key, PCWSTR(wide.as_ptr()), None, REG_DWORD, Some(&bytes)) };
        if r.is_err() {
            Err(std::io::Error::other(format!("RegSetValueExW: {r:?}")))
        } else {
            Ok(())
        }
    }

    pub fn set_str(key: &HKEY, name: &str, val: &str) -> std::io::Result<()> {
        let wide = name_wide(name);
        let data: Vec<u16> = val.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes: Vec<u8> = data.iter().flat_map(|u| u.to_le_bytes()).collect();
        let r = unsafe { RegSetValueExW(*key, PCWSTR(wide.as_ptr()), None, REG_SZ, Some(&bytes)) };
        if r.is_err() {
            Err(std::io::Error::other(format!("RegSetValueExW: {r:?}")))
        } else {
            Ok(())
        }
    }

    pub fn delete_value(key: &HKEY, name: &str) {
        let wide = name_wide(name);
        unsafe {
            let _ = RegDeleteValueW(*key, PCWSTR(wide.as_ptr()));
        }
    }

    pub fn broadcast_settings_change() {
        const INTERNET_OPTION_REFRESH: u32 = 37;
        const INTERNET_OPTION_SETTINGS_CHANGED: u32 = 39;
        unsafe {
            if let Err(e) = InternetSetOptionW(
                None,
                INTERNET_OPTION_REFRESH,
                Some(std::ptr::null::<std::ffi::c_void>()),
                0,
            ) {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Platform,
                    format!("WinINET did not accept the proxy-settings refresh: {e}"),
                );
            }
            if let Err(e) = InternetSetOptionW(
                None,
                INTERNET_OPTION_SETTINGS_CHANGED,
                Some(std::ptr::null::<std::ffi::c_void>()),
                0,
            ) {
                tod_core::log::warn_at(
                    tod_core::log::Layer::Platform,
                    format!("WinINET did not accept the proxy-settings change: {e}"),
                );
            }
        }
    }
}

#[cfg(target_os = "windows")]
use winreg::{
    broadcast_settings_change, delete_value, get_str, get_u32, open_key, set_str, set_u32, with_key,
};

#[cfg(test)]
mod tests {
    use super::build_proxy_override;

    #[test]
    fn proxy_override_mirrors_bypass_domains() {
        assert_eq!(build_proxy_override(&[]), "<local>");
        assert_eq!(
            build_proxy_override(&["example.com".to_string(), "*.wild.org".to_string()]),
            "<local>;example.com;*.example.com;*.wild.org"
        );
    }
}
