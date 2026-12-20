//! OAuth secret storage.
//!
//! Access and refresh tokens must not live in `accounts.json`: that file is
//! written on every quota refresh and is readable by anything running as the
//! user. Tokens go here instead — DPAPI-encrypted on Windows (so only the
//! current user can decrypt them), and under the app-private files directory
//! on platforms without a credential store.

use std::path::{Path, PathBuf};

/// Read the token pair for a stable key (an account's email address).
pub fn load(key: &str) -> Option<(String, String)> {
    let path = path(key);
    let data = match std::fs::read(&path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            crate::log::error_at(
                crate::log::Layer::Security,
                format!("could not read the stored token: {e}"),
            );
            return None;
        }
    };
    let plain = match unprotect(&data) {
        Some(plain) => plain,
        None => {
            crate::log::error_at(
                crate::log::Layer::Security,
                "the stored token could not be decrypted; sign in again",
            );
            return None;
        }
    };
    let value: serde_json::Value = match serde_json::from_slice(&plain) {
        Ok(value) => value,
        Err(e) => {
            crate::log::error_at(
                crate::log::Layer::Security,
                format!("the stored token is malformed: {e}"),
            );
            return None;
        }
    };
    let access = value.get("access_token")?.as_str()?.to_string();
    let refresh = value.get("refresh_token")?.as_str()?.to_string();
    Some((access, refresh))
}

/// Persist a token pair, replacing any previous value for the key.
pub fn save(key: &str, access: &str, refresh: &str) -> anyhow::Result<()> {
    save_with(key, access, refresh, |from, to| std::fs::rename(from, to))
}

/// Same as `save`, with the rename step injectable for failure-injection
/// tests. Behavior is unchanged: production always passes `std::fs::rename`.
fn save_with<F>(key: &str, access: &str, refresh: &str, rename: F) -> anyhow::Result<()>
where
    F: Fn(&Path, &Path) -> std::io::Result<()>,
{
    let plain = serde_json::to_vec(&serde_json::json!({
        "access_token": access,
        "refresh_token": refresh,
    }))?;
    let blob = protect(&plain)?;
    let path = path(key);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Write via a temp file so an interrupted save cannot leave a truncated
    // secret behind — that would silently sign the account out on next load.
    crate::atomic::write_with(&path, &blob, rename)?;
    // Android is app-private and Windows uses DPAPI, but a generic Unix build
    // would otherwise leave the plaintext token readable by other local users.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Some(dir) = path.parent() {
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// Delete one key's secret.
pub fn remove(key: &str) {
    let _ = std::fs::remove_file(path(key));
}

fn path(key: &str) -> PathBuf {
    crate::appdir::path("secrets").join(format!("{}.bin", hex_encode(key)))
}

fn hex_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for byte in s.as_bytes() {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(not(target_os = "windows"))]
fn protect(data: &[u8]) -> anyhow::Result<Vec<u8>> {
    // Android's files directory is app-private; there is no cross-user read.
    Ok(data.to_vec())
}

#[cfg(not(target_os = "windows"))]
fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    Some(data.to_vec())
}

#[cfg(target_os = "windows")]
fn protect(data: &[u8]) -> anyhow::Result<Vec<u8>> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            PCWSTR::null(),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|e| anyhow::anyhow!("DPAPI protect failed: {e}"))?;
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(bytes)
    }
}

#[cfg(target_os = "windows")]
fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .ok()?;
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let key = format!("secret-test-{}", uuid::Uuid::new_v4());
        save(&key, "access-value", "refresh-value").unwrap();
        assert_eq!(
            load(&key),
            Some(("access-value".into(), "refresh-value".into()))
        );
        assert!(load(&key).is_some());
        remove(&key);
        assert!(load(&key).is_none());
    }

    #[test]
    fn a_failed_write_keeps_the_previous_secret() {
        let key = format!("secret-test-{}", uuid::Uuid::new_v4());
        save(&key, "old-access", "old-refresh").unwrap();
        let result = save_with(&key, "new-access", "new-refresh", |_from, _to| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "injected failure",
            ))
        });
        // The old secret must survive a failed replacement — that is the
        // whole point of the backup-and-restore writer.
        assert!(result.is_err());
        assert_eq!(
            load(&key),
            Some(("old-access".into(), "old-refresh".into()))
        );
        // A later save with a working rename replaces it cleanly.
        save(&key, "new-access", "new-refresh").unwrap();
        assert_eq!(
            load(&key),
            Some(("new-access".into(), "new-refresh".into()))
        );
        remove(&key);
    }

    #[test]
    fn failed_replacement_never_deletes_the_existing_secret() {
        let key = format!("secret-test-{}", uuid::Uuid::new_v4());
        save(&key, "old-access", "old-refresh").unwrap();
        let result = save_with(&key, "new-access", "new-refresh", |_from, _to| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "injected permanent failure",
            ))
        });
        assert!(result.is_err());
        assert_eq!(
            load(&key),
            Some(("old-access".into(), "old-refresh".into()))
        );
        remove(&key);
    }
}
