use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::appdir;

pub const ACCOUNTS_FILE: &str = "accounts.json";
pub const TOKENS_FILE: &str = "tokens.json";

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SavedTokens {
    #[serde(rename = "access_token", default)]
    pub access_token: String,
    #[serde(rename = "refresh_token", default)]
    pub refresh_token: String,
    #[serde(rename = "scope", default)]
    pub scope: String,
    #[serde(rename = "obtained_at", skip_serializing_if = "Option::is_none")]
    pub obtained_at: Option<String>,
    #[serde(rename = "expires_in", default)]
    pub expires_in: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
}

impl SavedTokens {
    pub fn new(access: String, refresh: String, scope: String, expires_in: i64) -> Self {
        Self {
            access_token: access,
            refresh_token: refresh,
            scope,
            obtained_at: Some(chrono::Utc::now().to_rfc3339()),
            expires_in,
            email: None,
        }
    }

    pub fn valid(&self) -> bool {
        if self.access_token.is_empty() {
            return false;
        }
        let Some(at) = &self.obtained_at else {
            return false;
        };
        let Ok(obtained) = chrono::DateTime::parse_from_rfc3339(at) else {
            return false;
        };
        (obtained.with_timezone(&chrono::Utc) + chrono::Duration::seconds(self.expires_in)
            - chrono::Duration::seconds(60))
            > chrono::Utc::now()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub uid: i64,
    #[serde(default, rename = "subscribed")]
    pub subscribed: bool,
    #[serde(default, rename = "max_bytes")]
    pub max_bytes: i64,
    #[serde(default, rename = "quota_left")]
    pub quota_left: i64,
    #[serde(default, rename = "quota_max")]
    pub quota_max: i64,
    #[serde(default, rename = "quota_at", skip_serializing_if = "Option::is_none")]
    pub quota_at: Option<String>,
    #[serde(rename = "added_at")]
    pub added_at: String,
    #[serde(default, rename = "last_used", skip_serializing_if = "Option::is_none")]
    pub last_used: Option<String>,
    pub tokens: SavedTokens,
}

impl Account {
    pub fn label(&self) -> String {
        if self.email.is_empty() {
            "Firefox account".to_string()
        } else {
            self.email.clone()
        }
    }
    pub fn exhausted(&self) -> bool {
        self.quota_max > 0 && self.quota_left <= 0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AccountStore {
    #[serde(default)]
    pub active: String,
    #[serde(default)]
    pub accounts: Vec<Account>,
    /// Explicit sign-out. Without it, an empty `active` is indistinguishable
    /// from a legacy profile, and `normalize()` would silently sign the first
    /// saved account back in on the next launch — a sign-out that does not
    /// stick. Signing out sets this and clears `active`; saved accounts and
    /// their secrets are kept (removing an account is a separate action).
    #[serde(default, skip_serializing_if = "is_false")]
    pub signed_out: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

impl AccountStore {
    pub fn load() -> anyhow::Result<Self> {
        Self::load_from(&accounts_path())
    }

    /// Load from an explicit path. Tokens are hydrated from the secret store;
    /// token values still present in an older JSON file are migrated once and
    /// then erased from disk.
    pub fn load_from(path: &std::path::Path) -> anyhow::Result<Self> {
        // A crash mid atomic-write can leave only the backup behind.
        crate::atomic::recover(path);
        match std::fs::read(path) {
            Ok(data) => {
                let mut store: AccountStore = serde_json::from_slice(&data)?;
                let legacy: serde_json::Value = serde_json::from_slice(&data).unwrap_or_default();
                let mut migrated = false;
                for acc in &mut store.accounts {
                    // Any plaintext token still in the JSON must be erased by
                    // a rewrite below — even when the secret store already
                    // has the pair. A crash between writing the secrets and
                    // blanking the JSON (save_at) otherwise leaves refresh
                    // tokens in a profile-readable file forever, because the
                    // next load finds the secret and skips the legacy branch.
                    let (legacy_access, legacy_refresh) = legacy_tokens(&legacy, &acc.email);
                    if !legacy_access.is_empty() || !legacy_refresh.is_empty() {
                        migrated = true;
                    }
                    let key = secret_key(&acc.email);
                    if let Some((access, refresh)) = crate::secrets::load(&key) {
                        acc.tokens.access_token = access;
                        acc.tokens.refresh_token = refresh;
                    } else if !legacy_access.is_empty() || !legacy_refresh.is_empty() {
                        acc.tokens.access_token = legacy_access;
                        acc.tokens.refresh_token = legacy_refresh;
                    }
                }
                store.normalize();
                if migrated {
                    // Persist the secrets first; save_at() only blanks the JSON
                    // fields after that succeeds.
                    store.save_at(path)?;
                }
                // A crash between that save and the tokens.json removal in the
                // migration path below can strand a plaintext tokens.json next
                // to a healthy accounts.json. It is never read again.
                let stale = tokens_path();
                if path != stale.as_path() && stale.exists() {
                    let _ = std::fs::remove_file(&stale);
                }
                Ok(store)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Migrate legacy tokens.json (matching Go `LoadAccounts`).
                if let Ok(tok) = load_tokens_file() {
                    if !tok.access_token.is_empty() || !tok.refresh_token.is_empty() {
                        let email = tok.email.clone().unwrap_or_default();
                        let mut store = AccountStore::default();
                        store.accounts.push(Account {
                            email: email.clone(),
                            uid: 0,
                            subscribed: false,
                            max_bytes: 0,
                            quota_left: 0,
                            quota_max: 0,
                            quota_at: None,
                            added_at: chrono::Utc::now().to_rfc3339(),
                            last_used: None,
                            tokens: tok,
                        });
                        store.active = email;
                        // Unlike the old code, never delete the source until
                        // the new store has been written successfully.
                        store.save_at(path)?;
                        let _ = std::fs::remove_file(tokens_path());
                        return Ok(store);
                    }
                }
                Ok(AccountStore::default())
            }
            Err(e) => Err(e.into()),
        }
    }

    fn normalize(&mut self) {
        self.accounts.sort_by(|a, b| a.email.cmp(&b.email));
        if self.signed_out {
            // An explicit sign-out must survive reloads: never auto-activate.
            self.active.clear();
            return;
        }
        if self.active.is_empty() {
            if let Some(first) = self.accounts.first() {
                self.active = first.email.clone();
            }
        }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        self.save_at(&accounts_path())
    }

    /// Persist secrets, then write the JSON snapshot with token fields blanked.
    pub fn save_at(&self, path: &std::path::Path) -> anyhow::Result<()> {
        for acc in &self.accounts {
            let key = secret_key(&acc.email);
            crate::secrets::save(&key, &acc.tokens.access_token, &acc.tokens.refresh_token)?;
        }

        let mut value = serde_json::to_value(self)?;
        if let Some(accounts) = value.get_mut("accounts").and_then(|v| v.as_array_mut()) {
            for acc in accounts {
                if let Some(tokens) = acc.get_mut("tokens").and_then(|v| v.as_object_mut()) {
                    tokens.insert(
                        "access_token".to_string(),
                        serde_json::Value::String(String::new()),
                    );
                    tokens.insert(
                        "refresh_token".to_string(),
                        serde_json::Value::String(String::new()),
                    );
                }
            }
        }
        let data = format!("{}\n", serde_json::to_string_pretty(&value)?);
        crate::atomic::write(path, data.as_bytes())
    }

    pub fn active_account(&self) -> Option<&Account> {
        // Addresses are compared case-insensitively, as Go's `ActiveAccount`
        // does, so a stored `Me@Example.test` still matches `active`.
        self.accounts
            .iter()
            .find(|a| a.email.eq_ignore_ascii_case(&self.active))
    }

    pub fn find_mut(&mut self, email: &str) -> Option<&mut Account> {
        self.accounts
            .iter_mut()
            .find(|a| a.email.eq_ignore_ascii_case(email))
    }

    pub fn upsert(&mut self, acc: Account) {
        if let Some(existing) = self
            .accounts
            .iter_mut()
            .find(|a| a.email.eq_ignore_ascii_case(&acc.email))
        {
            *existing = acc;
        } else {
            self.accounts.push(acc);
        }
        self.normalize();
    }

    /// Remove an account from the store. The encrypted secret is deliberately
    /// NOT deleted here: callers must persist the store first and only then
    /// call `forget_secret`. Deleting the secret before the JSON save lands
    /// (disk full, AV lock) strands a ghost account on the next load — a
    /// listed profile whose tokens can never be read or refreshed.
    pub fn remove(&mut self, email: &str) {
        self.accounts
            .retain(|a| !a.email.eq_ignore_ascii_case(email));
        if self.active.eq_ignore_ascii_case(email) {
            self.active = self
                .accounts
                .first()
                .map(|a| a.email.clone())
                .unwrap_or_default();
            // Removing the signed-in account activates the next one (the
            // account-switcher semantics); that is a sign-in, not a sign-out.
            self.signed_out = false;
        }
    }

    /// Delete an account's encrypted secret. Call only after the store
    /// without the account has been saved successfully.
    pub fn forget_secret(email: &str) {
        crate::secrets::remove(&secret_key(email));
    }

    /// Name nameless accounts once the real address is known; merge duplicates.
    /// Returns true when a rename/merge happened.
    pub fn adopt_email(&mut self, email: &str) -> bool {
        let email = email.trim().to_string();
        if email.is_empty() {
            return false;
        }
        let mut changed = false;
        if self
            .accounts
            .iter()
            .any(|a| a.email.eq_ignore_ascii_case(&email))
        {
            // Merge nameless into the named one.
            let before = self.accounts.len();
            let mut merged_tok: Option<SavedTokens> = None;
            self.accounts.retain(|a| {
                if a.email.is_empty() {
                    merged_tok = Some(a.tokens.clone());
                    changed = true;
                    false
                } else {
                    true
                }
            });
            if before != self.accounts.len() {
                if let Some(tok) = merged_tok {
                    if let Some(named) = self
                        .accounts
                        .iter_mut()
                        .find(|a| a.email.eq_ignore_ascii_case(&email))
                    {
                        if named.tokens.access_token.is_empty() && !tok.access_token.is_empty() {
                            named.tokens = tok;
                        }
                    }
                }
            }
            return changed;
        }
        for a in self.accounts.iter_mut() {
            if a.email.is_empty() {
                let tok_email = a.tokens.email.clone().unwrap_or_default();
                if tok_email.eq_ignore_ascii_case(&email) || tok_email.is_empty() {
                    a.email = email.clone();
                    changed = true;
                    break;
                }
            }
        }
        if self.active.is_empty() {
            self.active = email;
            changed = true;
        }
        self.normalize();
        changed
    }
}

pub fn accounts_path() -> PathBuf {
    appdir::path(ACCOUNTS_FILE)
}
pub fn tokens_path() -> PathBuf {
    appdir::path(TOKENS_FILE)
}

fn secret_key(email: &str) -> String {
    if email.is_empty() {
        "nameless".to_string()
    } else {
        email.to_ascii_lowercase()
    }
}

/// Token values left in an old plaintext `accounts.json`, used only for the
/// one-time migration into the secret store.
fn legacy_tokens(value: &serde_json::Value, email: &str) -> (String, String) {
    let account = value
        .get("accounts")
        .and_then(|v| v.as_array())
        .and_then(|accounts| {
            accounts.iter().find(|a| {
                a.get("email")
                    .and_then(|e| e.as_str())
                    .unwrap_or_default()
                    .eq_ignore_ascii_case(email)
            })
        });
    let tokens = account.and_then(|a| a.get("tokens"));
    let field = |name: &str| {
        tokens
            .and_then(|t| t.get(name))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    (field("access_token"), field("refresh_token"))
}

fn load_tokens_file() -> std::io::Result<SavedTokens> {
    let data = std::fs::read(tokens_path())?;
    serde_json::from_slice(&data).map_err(std::io::Error::other)
}

pub fn apply_token_fields(
    acc: &mut Account,
    access_token: &str,
    refresh_token: &str,
    scope: &str,
    expires_in: i64,
) {
    let refresh = if refresh_token.is_empty() {
        acc.tokens.refresh_token.clone()
    } else {
        refresh_token.to_string()
    };
    acc.tokens = SavedTokens {
        access_token: access_token.to_string(),
        refresh_token: refresh,
        scope: scope.to_string(),
        obtained_at: Some(chrono::Utc::now().to_rfc3339()),
        expires_in,
        email: Some(acc.email.clone()),
    };
}

pub fn apply_token(acc: &mut Account, tok: &TokenResponseLike) {
    apply_token_fields(
        acc,
        &tok.access_token,
        &tok.refresh_token,
        &tok.scope,
        tok.expires_in,
    )
}

/// Shape shared with `foxy-auth::TokenResponse` (avoids a circular dep).
#[derive(Debug, Clone)]
pub struct TokenResponseLike {
    pub access_token: String,
    pub refresh_token: String,
    pub scope: String,
    pub expires_in: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_account(email: &str, access: &str, refresh: &str) -> Account {
        Account {
            email: email.to_string(),
            uid: 0,
            subscribed: false,
            max_bytes: 0,
            quota_left: 0,
            quota_max: 0,
            quota_at: None,
            added_at: "2026-01-01T00:00:00+00:00".into(),
            last_used: None,
            tokens: SavedTokens::new(access.into(), refresh.into(), String::new(), 3600),
        }
    }

    #[test]
    fn tokens_leave_the_json_file_and_survive_a_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        let email = format!("tokens-test-{}@example.test", uuid::Uuid::new_v4());
        let store = AccountStore {
            active: email.clone(),
            accounts: vec![test_account(&email, "access-secret", "refresh-secret")],
            ..Default::default()
        };
        store.save_at(&path).unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(
            !raw.contains("access-secret"),
            "token leaked into accounts.json"
        );
        assert!(
            !raw.contains("refresh-secret"),
            "token leaked into accounts.json"
        );
        assert_eq!(
            crate::secrets::load(&secret_key(&email)),
            Some(("access-secret".into(), "refresh-secret".into()))
        );

        let loaded = AccountStore::load_from(&path).unwrap();
        assert_eq!(loaded.accounts[0].tokens.access_token, "access-secret");
        assert_eq!(loaded.accounts[0].tokens.refresh_token, "refresh-secret");
        crate::secrets::remove(&secret_key(&email));
    }

    #[test]
    fn legacy_plaintext_tokens_are_migrated_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        let email = format!("legacy-test-{}@example.test", uuid::Uuid::new_v4());
        let mut legacy = serde_json::to_value(AccountStore {
            active: email.clone(),
            accounts: vec![test_account(&email, "legacy-access", "legacy-refresh")],
            ..Default::default()
        })
        .unwrap();
        legacy["accounts"][0]["tokens"]["access_token"] =
            serde_json::Value::String("legacy-access".into());
        legacy["accounts"][0]["tokens"]["refresh_token"] =
            serde_json::Value::String("legacy-refresh".into());
        std::fs::write(&path, serde_json::to_string_pretty(&legacy).unwrap()).unwrap();

        let loaded = AccountStore::load_from(&path).unwrap();
        assert_eq!(loaded.accounts[0].tokens.access_token, "legacy-access");
        assert_eq!(loaded.accounts[0].tokens.refresh_token, "legacy-refresh");
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(
            !raw.contains("legacy-access"),
            "legacy token was not erased"
        );
        assert_eq!(
            crate::secrets::load(&secret_key(&email)),
            Some(("legacy-access".into(), "legacy-refresh".into()))
        );
        crate::secrets::remove(&secret_key(&email));
    }

    #[test]
    fn plaintext_tokens_surviving_a_crash_mid_migration_are_erased() {
        // Simulate a crash between writing the secrets and blanking the
        // JSON: the secret store has the pair, but accounts.json still
        // carries plaintext tokens. The next load must rewrite the file
        // blanked instead of leaving refresh tokens profile-readable.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        let email = format!("crash-test-{}@example.test", uuid::Uuid::new_v4());
        let store = AccountStore {
            active: email.clone(),
            accounts: vec![test_account(&email, "access-secret", "refresh-secret")],
            ..Default::default()
        };
        store.save_at(&path).unwrap();
        let mut crashed = serde_json::to_value(&store).unwrap();
        crashed["accounts"][0]["tokens"]["access_token"] =
            serde_json::Value::String("access-secret".into());
        crashed["accounts"][0]["tokens"]["refresh_token"] =
            serde_json::Value::String("refresh-secret".into());
        std::fs::write(&path, serde_json::to_string_pretty(&crashed).unwrap()).unwrap();

        let loaded = AccountStore::load_from(&path).unwrap();
        assert_eq!(loaded.accounts[0].tokens.access_token, "access-secret");
        let rewritten = std::fs::read_to_string(&path).unwrap();
        assert!(
            !rewritten.contains("access-secret") && !rewritten.contains("refresh-secret"),
            "plaintext tokens survived the load: {rewritten}"
        );
        crate::secrets::remove(&secret_key(&email));
    }

    #[test]
    fn adopt_renames_nameless() {
        let mut s = AccountStore::default();
        s.accounts.push(Account {
            email: String::new(),
            uid: 0,
            subscribed: false,
            max_bytes: 0,
            quota_left: 0,
            quota_max: 0,
            quota_at: None,
            added_at: "2026-01-01T00:00:00+00:00".into(),
            last_used: None,
            tokens: SavedTokens::new("a".into(), "r".into(), "".into(), 3600),
        });
        assert!(s.adopt_email("user@example.com"));
        assert_eq!(s.accounts[0].email, "user@example.com");
    }
}
