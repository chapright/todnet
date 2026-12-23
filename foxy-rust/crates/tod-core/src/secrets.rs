//! OAuth secret storage.
//!
//! Access and refresh tokens must not live in `accounts.json`: that file is
//! written on every quota refresh and is readable by anything running as the
//! user. Tokens go here instead — DPAPI-encrypted on Windows (so only the
//! current user can decrypt them), and under the app-private files directory
//! on platforms without a credential store.

use std::path::{Path, PathBuf};

/// Read the raw secret blob: hashed filename first, then the legacy
/// hex(email) filename so pre-upgrade secrets keep loading. The bool
/// reports whether the legacy filename was the source.
fn read_secret_bytes(key: &str) -> Option<(Vec<u8>, bool)> {
    match std::fs::read(path(key)) {
        Ok(data) => Some((data, false)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            match std::fs::read(legacy_path(key)) {
                Ok(data) => Some((data, true)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => {
                    crate::log::error_at(
                        crate::log::Layer::Security,
                        format!("could not read the stored token: {e}"),
                    );
                    None
                }
            }
        }
        Err(e) => {
            crate::log::error_at(
                crate::log::Layer::Security,
                format!("could not read the stored token: {e}"),
            );
            None
        }
    }
}

/// Read the token pair for a stable key (an account's email address).
/// SEC-W-10: a blob in a legacy format (no-entropy DPAPI, Keystore-less
/// plaintext, or the legacy hex filename) is migrated in place to the
/// current format on load, so legacy acceptance is a one-time bridge
/// rather than forever.
pub fn load(key: &str) -> Option<(String, String)> {
    let (data, from_legacy_file) = read_secret_bytes(key)?;
    let (plain, legacy_blob) = unprotect(&data);
    let plain = match plain {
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
    if legacy_blob || from_legacy_file {
        // Migrate in place to the current format + hashed filename.
        match save(key, &access, &refresh) {
            Ok(()) => {
                let legacy = legacy_path(key);
                if legacy != path(key) {
                    let _ = std::fs::remove_file(&legacy);
                }
            }
            Err(e) => {
                crate::log::warn_at(
                    crate::log::Layer::Security,
                    format!("stored token loaded from a legacy format but could not be re-saved in the current format: {e}"),
                );
            }
        }
    }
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
        // SEC-W-10: owner-only DACL on the secrets dir + file (Windows;
        // no-op elsewhere, where the 0o700/0o600 modes below apply).
        crate::appdir::restrict_path(dir);
    }
    // Write via a temp file so an interrupted save cannot leave a truncated
    // secret behind — that would silently sign the account out on next load.
    crate::atomic::write_with(&path, &blob, rename)?;
    crate::appdir::restrict_path(&path);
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

/// Delete one key's secret (both hashed and legacy filenames).
pub fn remove(key: &str) {
    let _ = std::fs::remove_file(path(key));
    let _ = std::fs::remove_file(legacy_path(key));
}

/// Secret filename: SHA-256 of the key, so the account email is not
/// recoverable from directory listings (the old hex(email) names were).
fn path(key: &str) -> PathBuf {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(key.as_bytes());
    let mut name = String::with_capacity(68);
    for byte in digest {
        name.push_str(&format!("{byte:02x}"));
    }
    crate::appdir::path("secrets").join(format!("{name}.bin"))
}

fn legacy_path(key: &str) -> PathBuf {
    crate::appdir::path("secrets").join(format!("{}.bin", hex_encode(key)))
}

fn hex_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for byte in s.as_bytes() {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

#[cfg(not(any(target_os = "windows", target_os = "android")))]
fn protect(data: &[u8]) -> anyhow::Result<Vec<u8>> {
    Ok(data.to_vec())
}

#[cfg(not(any(target_os = "windows", target_os = "android")))]
fn unprotect(data: &[u8]) -> (Option<Vec<u8>>, bool) {
    (Some(data.to_vec()), false)
}

/// Android Keystore hooks, registered by the app host (`TodnetVpnService`
/// AES/GCM via AndroidKeyStore). Blobs written through the hook carry a
/// `KS1` prefix; anything else is legacy plaintext (still readable).
#[cfg(target_os = "android")]
pub type SecretCryptoFn = std::sync::Arc<dyn Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync>;

#[cfg(target_os = "android")]
pub struct AndroidCryptoHooks {
    pub encrypt: SecretCryptoFn,
    pub decrypt: SecretCryptoFn,
}

#[cfg(target_os = "android")]
static ANDROID_HOOKS: parking_lot::Mutex<Option<AndroidCryptoHooks>> =
    parking_lot::Mutex::new(None);

#[cfg(target_os = "android")]
pub fn set_android_crypto_hooks(hooks: Option<AndroidCryptoHooks>) {
    *ANDROID_HOOKS.lock() = hooks;
}

/// CQ-A-06: blob layout shared with Java (TodnetVpnService): "KS1" ||
/// IV(12 bytes, Java-side SECRET_IV_LEN) || AES-GCM ciphertext+tag.
/// Changing either side breaks every saved secret — keep in sync.
#[cfg(target_os = "android")]
const KEYSTORE_PREFIX: &[u8] = b"KS1";

#[cfg(target_os = "android")]
fn protect(data: &[u8]) -> anyhow::Result<Vec<u8>> {
    let hooks = ANDROID_HOOKS.lock();
    if let Some(hooks) = hooks.as_ref() {
        if let Some(ciphertext) = (hooks.encrypt)(data) {
            let mut blob = Vec::with_capacity(KEYSTORE_PREFIX.len() + ciphertext.len());
            blob.extend_from_slice(KEYSTORE_PREFIX);
            blob.extend_from_slice(&ciphertext);
            return Ok(blob);
        }
        // CQ-A-02: with hooks registered, an encryption failure must fail
        // closed (the save errors and the caller surfaces it) — silently
        // writing plaintext made a failed encryption indistinguishable
        // from a successful save.
        crate::log::error_at(
            crate::log::Layer::Security,
            "Android Keystore encryption failed; refusing to save plaintext secrets",
        );
        return Err(anyhow::anyhow!("Android Keystore encryption failed"));
    }
    // SEC-A-03: no hook registered (boot-ordering window) — fail closed
    // too. The host registers hooks at nativeStart entry (with a static
    // Java fallback), so absence here means crypto is genuinely
    // unavailable; plaintext tokens must never be the silent outcome.
    // (Legacy plaintext blobs already on disk still *load* via unprotect
    // and are re-encrypted on the next successful save.)
    crate::log::error_at(
        crate::log::Layer::Security,
        "Android Keystore hooks not registered; refusing to save plaintext secrets",
    );
    Err(anyhow::anyhow!(
        "Android Keystore crypto not registered"
    ))
}

#[cfg(target_os = "android")]
fn unprotect(data: &[u8]) -> (Option<Vec<u8>>, bool) {
    if let Some(ciphertext) = data.strip_prefix(KEYSTORE_PREFIX) {
        let hooks = ANDROID_HOOKS.lock();
        let Some(hooks) = hooks.as_ref() else {
            return (None, false);
        };
        ((hooks.decrypt)(ciphertext), false)
    } else {
        // Legacy plaintext blob (pre-Keystore builds): readable once, then
        // migrated by load()'s re-save.
        (Some(data.to_vec()), true)
    }
}

/// CQ-W-15: copy a DPAPI output blob without ever forming a slice from a
/// null pointer or a zero length (both would be UB); empty/null output
/// yields an empty Vec and callers handle that as their error/empty case.
#[cfg(target_os = "windows")]
fn dpapi_output_bytes(pb_data: *mut u8, cb_data: u32) -> Vec<u8> {
    if pb_data.is_null() || cb_data == 0 {
        return Vec::new();
    }
    // SAFETY: CryptProtectData/CryptUnprotectData returned success with a
    // non-null buffer of exactly cb_data bytes owned by the caller.
    unsafe { std::slice::from_raw_parts(pb_data, cb_data as usize).to_vec() }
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
    // Optional entropy: other DPAPI consumers in this user profile cannot
    // decrypt these blobs without knowing the app-specific entropy value.
    let entropy_bytes = b"Todnet/secrets/v1";
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: entropy_bytes.len() as u32,
        pbData: entropy_bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &input,
            PCWSTR::null(),
            Some(std::ptr::addr_of!(entropy)),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
        .map_err(|e| anyhow::anyhow!("DPAPI protect failed: {e}"))?;
        let bytes = dpapi_output_bytes(output.pbData, output.cbData);
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(bytes)
    }
}

#[cfg(target_os = "windows")]
fn unprotect(data: &[u8]) -> (Option<Vec<u8>>, bool) {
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
        let entropy_bytes = b"Todnet/secrets/v1";
        let entropy = CRYPT_INTEGER_BLOB {
            cbData: entropy_bytes.len() as u32,
            pbData: entropy_bytes.as_ptr().cast_mut(),
        };
        // Try with entropy (current format) first; fall back to no entropy
        // so secrets written by older builds still load exactly once —
        // load() re-saves them with entropy immediately (SEC-W-10).
        let with_entropy = CryptUnprotectData(
            &input,
            None,
            Some(std::ptr::addr_of!(entropy)),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        );
        let legacy = with_entropy.is_err();
        let result = if legacy {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            with_entropy
        };
        let Some(bytes) = result
            .ok()
            .map(|_| dpapi_output_bytes(output.pbData, output.cbData))
        else {
            return (None, false);
        };
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        (Some(bytes), legacy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "windows")]
    #[test]
    fn legacy_no_entropy_blob_still_unprotects() {
        use windows::Win32::Foundation::{LocalFree, HLOCAL};
        use windows::Win32::Security::Cryptography::{
            CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        };
        let data = b"legacy-secret";
        let input = CRYPT_INTEGER_BLOB {
            cbData: data.len() as u32,
            pbData: data.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        unsafe {
            CryptProtectData(
                &input,
                windows::core::PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
            .unwrap();
            let blob = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            LocalFree(Some(HLOCAL(output.pbData.cast())));
            assert_eq!(unprotect(&blob), (Some(data.to_vec()), true));
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn legacy_no_entropy_blob_is_migrated_on_load() {
        // SEC-W-10: a pre-entropy DPAPI blob loads once, is re-saved with
        // entropy immediately, and the stored blob then requires entropy.
        use windows::Win32::Foundation::{LocalFree, HLOCAL};
        use windows::Win32::Security::Cryptography::{
            CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        };
        let key = format!("secret-migrate-{}", uuid::Uuid::new_v4());
        let plain = serde_json::to_vec(&serde_json::json!({
            "access_token": "old-access",
            "refresh_token": "old-refresh",
        }))
        .unwrap();
        let input = CRYPT_INTEGER_BLOB {
            cbData: plain.len() as u32,
            pbData: plain.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB::default();
        let blob = unsafe {
            CryptProtectData(
                &input,
                windows::core::PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
            .unwrap();
            let b = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
            LocalFree(Some(HLOCAL(output.pbData.cast())));
            b
        };
        let p = path(&key);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, &blob).unwrap();
        assert_eq!(
            load(&key),
            Some(("old-access".into(), "old-refresh".into()))
        );
        // Migrated: the stored blob now unprotects only as current format.
        let migrated = std::fs::read(&p).unwrap();
        let (_plain, legacy) = unprotect(&migrated);
        assert!(!legacy, "migrated blob must carry entropy");
        remove(&key);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn empty_plaintext_round_trip_never_forms_bad_slice() {
        // CQ-W-15: zero-length plaintext must either round-trip or error
        // cleanly — never UB via a null/zero-length slice. (DPAPI blobs
        // carry a header, so success with an empty decode is expected;
        // an API refusal is equally acceptable.)
        match protect(b"") {
            Ok(blob) => {
                let (plain, legacy) = unprotect(&blob);
                assert_eq!(plain, Some(Vec::new()));
                assert!(!legacy);
            }
            Err(_) => {}
        }
        assert!(dpapi_output_bytes(std::ptr::null_mut(), 0).is_empty());
        assert!(dpapi_output_bytes(std::ptr::null_mut(), 16).is_empty());
    }

    #[test]
    fn legacy_hex_filename_still_loads() {
        let key = format!("secret-test-{}", uuid::Uuid::new_v4());
        let plain = serde_json::to_vec(&serde_json::json!({
            "access_token": "legacy-access",
            "refresh_token": "legacy-refresh",
        }))
        .unwrap();
        let blob = protect(&plain).unwrap();
        let legacy = legacy_path(&key);
        if let Some(dir) = legacy.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(&legacy, &blob).unwrap();
        assert_eq!(
            load(&key),
            Some(("legacy-access".into(), "legacy-refresh".into()))
        );
        remove(&key);
        assert!(!legacy.exists());
        assert!(load(&key).is_none());
    }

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
