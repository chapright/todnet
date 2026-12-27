use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::appdir;

/// Persisted user configuration. JSON field names match Go `store.Settings`
/// exactly so an existing `%APPDATA%\Todnet\settings.json` is read as-is.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub theme: String,    // "system" | "light" | "dark"
    pub language: String, // "en" | "fa"
    #[serde(rename = "countryCode")]
    pub country_code: String,
    #[serde(rename = "cityCode")]
    pub city_code: String,
    pub transport: String, // "auto" | "h2" (CQ-W-12: h3 rejected; legacy stored h3 heals to auto)
    #[serde(rename = "verifyExit")]
    pub verify_exit: bool,
    #[serde(rename = "socksPort")]
    pub socks_port: u16,
    #[serde(rename = "httpPort")]
    pub http_port: u16,
    #[serde(rename = "setSystemProxy")]
    pub set_system_proxy: bool,
    #[serde(rename = "tunMode")]
    pub tun_mode: bool,
    #[serde(rename = "directFallback")]
    pub direct_fallback: bool,
    /// Block traffic instead of falling back to direct access if the tunnel
    /// fails. In TUN mode the adapter and its routes stay up but no packets
    /// are forwarded; in proxy mode the system proxy is left pointing at the
    /// now-dead local listeners.
    #[serde(rename = "killSwitch", default)]
    pub kill_switch: bool,
    #[serde(rename = "bypassDomains")]
    pub bypass_domains: Vec<String>,
    /// Full exe paths (normalized at match time) whose traffic is dialed
    /// direct instead of through the tunnel. In TUN mode this is a
    /// userspace splice decision per flow; the kill switch still wins.
    #[serde(rename = "bypassProcesses", default)]
    pub bypass_processes: Vec<String>,
    #[serde(rename = "launchAtStartup")]
    pub launch_at_startup: bool,
    #[serde(rename = "startMinimized")]
    pub start_minimized: bool,
    #[serde(rename = "verboseLogs")]
    pub verbose_logs: bool,
    /// Persist the complete application log to `app.log` automatically.
    /// Defaults to enabled so profiles created by older builds keep the
    /// diagnostics they already had.
    #[serde(rename = "saveLogsToFile", default = "default_save_logs_to_file")]
    pub save_logs_to_file: bool,
    #[serde(rename = "autoConnect")]
    pub auto_connect: bool,
    /// Optional DNS-over-HTTPS hostname for TUN mode. Empty = Mozilla default.
    #[serde(rename = "dohEndpoint", default)]
    pub doh_endpoint: String,
    /// PLT-W-13 (Windows): window close (✕, Alt+F4, taskbar Close) hides to
    /// the tray instead of quitting. Default true preserves the original
    /// behaviour; false makes OS-level close quit the app.
    #[serde(rename = "closeToTray", default = "default_close_to_tray")]
    pub close_to_tray: bool,
}

fn default_close_to_tray() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            language: "en".into(),
            country_code: String::new(),
            city_code: String::new(),
            transport: "auto".into(),
            verify_exit: true,
            socks_port: 1080,
            http_port: 8080,
            set_system_proxy: true,
            // Android is a VPN-first platform: default to TUN there.
            tun_mode: cfg!(target_os = "android"),
            direct_fallback: false,
            kill_switch: false,
            bypass_domains: vec![],
            bypass_processes: vec![],
            launch_at_startup: false,
            start_minimized: false,
            verbose_logs: false,
            save_logs_to_file: default_save_logs_to_file(),
            auto_connect: false,
            doh_endpoint: String::new(),
            close_to_tray: true,
        }
    }
}

fn default_save_logs_to_file() -> bool {
    true
}

/// Thin wrapper kept for API compatibility (`store::Defaults()` in Go).
pub struct Defaults;

pub const MAX_BYPASS_DOMAINS: usize = 100;
pub const MAX_BYPASS_DOMAIN_LEN: usize = 200;

pub const MAX_BYPASS_PROCESSES: usize = 100;
pub const MAX_BYPASS_PROCESS_LEN: usize = 520;

/// Cleans the per-app bypass list (full exe paths). Matching is
/// case-insensitive Windows-path equality, so de-dupe on the lowercased
/// slash-normalized form but keep the first spelling for display.
pub fn clean_bypass_processes(inp: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(inp.len().min(MAX_BYPASS_PROCESSES));
    let mut seen = std::collections::HashSet::new();
    for raw in inp {
        let p = raw.trim().trim_matches('"').to_string();
        if p.is_empty() || p.len() > MAX_BYPASS_PROCESS_LEN || p.chars().any(|c| c.is_control()) {
            continue;
        }
        let key = p.replace('/', "\\").to_lowercase();
        if !seen.insert(key) {
            continue;
        }
        out.push(p);
        if out.len() >= MAX_BYPASS_PROCESSES {
            break;
        }
    }
    out
}

/// RFC 1123 hostname: labels of letters/digits/hyphens (not starting or
/// ending with a hyphen), dot-separated, each 1-63 chars, total <= 253.
/// Rejects control characters, whitespace and every other punctuation —
/// these values end up in DNS queries, log lines and proxy rules.
fn is_rfc1123_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

pub fn clean_bypass_domains(inp: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(inp.len().min(MAX_BYPASS_DOMAINS));
    for raw in inp {
        let p = raw.trim().to_string();
        if p.is_empty() || p.len() > MAX_BYPASS_DOMAIN_LEN {
            continue;
        }
        // "*.example.com" wildcard patterns are supported by the matcher.
        let bare = p.strip_prefix("*.").unwrap_or(&p);
        if !is_rfc1123_hostname(bare.trim_end_matches('.')) {
            continue;
        }
        out.push(p);
        if out.len() >= MAX_BYPASS_DOMAINS {
            break;
        }
    }
    out
}

pub struct Store {
    path: PathBuf,
    cur: Mutex<Settings>,
    load_err: Mutex<Option<String>>,
}

impl Store {
    pub fn new() -> anyhow::Result<Self> {
        let base = appdir::dir()?;
        let path = base.join("settings.json");
        let s = Self {
            path,
            cur: Mutex::new(Settings::default()),
            load_err: Mutex::new(None),
        };
        s.load();
        Ok(s)
    }

    pub fn with_path(path: PathBuf) -> Self {
        let s = Self {
            path,
            cur: Mutex::new(Settings::default()),
            load_err: Mutex::new(None),
        };
        s.load();
        s
    }

    fn load(&self) {
        // A crash mid atomic-write can strand the previous file as a backup.
        crate::atomic::recover(&self.path);
        let data = match std::fs::read(&self.path) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => {
                // A permissions or I/O failure must not silently leave
                // defaults in memory that a later save would write over the
                // user's real settings.
                let message = format!("reading {}: {e}", self.path.display());
                *self.load_err.lock() = Some(message.clone());
                crate::log::error_at(crate::log::Layer::Application, message);
                return;
            }
        };
        // Skip UTF-8 BOM, matching Go.
        let data = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&data);
        match serde_json::from_slice::<Settings>(data) {
            Ok(parsed) => {
                let defaults = Settings::default();
                let merged = Settings {
                    theme: pick_theme(&parsed.theme),
                    language: pick_language(&parsed.language),
                    country_code: parsed.country_code.clone(),
                    city_code: parsed.city_code.clone(),
                    transport: pick_transport(&parsed.transport),
                    verify_exit: parsed.verify_exit,
                    socks_port: if parsed.socks_port > 0 {
                        parsed.socks_port
                    } else {
                        defaults.socks_port
                    },
                    http_port: if parsed.http_port > 0 {
                        parsed.http_port
                    } else {
                        defaults.http_port
                    },
                    set_system_proxy: parsed.set_system_proxy,
                    tun_mode: parsed.tun_mode,
                    // Kill switch and direct fallback are mutually exclusive;
                    // fail closed on load if both are set in settings.json.
                    direct_fallback: parsed.direct_fallback && !parsed.kill_switch,
                    kill_switch: parsed.kill_switch,
                    bypass_domains: clean_bypass_domains(&parsed.bypass_domains),
                    bypass_processes: clean_bypass_processes(&parsed.bypass_processes),
                    launch_at_startup: parsed.launch_at_startup,
                    start_minimized: parsed.start_minimized,
                    verbose_logs: parsed.verbose_logs,
                    save_logs_to_file: parsed.save_logs_to_file,
                    auto_connect: parsed.auto_connect,
                    doh_endpoint: clean_host(parsed.doh_endpoint),
                    close_to_tray: parsed.close_to_tray,
                };
                *self.cur.lock() = merged;
            }
            Err(e) => {
                *self.load_err.lock() = Some(format!("reading {}: {e}", self.path.display()));
            }
        }
    }

    pub fn get(&self) -> Settings {
        self.cur.lock().clone()
    }

    pub fn load_error(&self) -> Option<String> {
        self.load_err.lock().clone()
    }

    pub fn dir(&self) -> PathBuf {
        self.path
            .parent()
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn save(&self, next: Settings) -> anyhow::Result<()> {
        let mut next = next;
        anyhow::ensure!(
            next.socks_port >= 1,
            "SOCKS5 port must be between 1 and 65535"
        );
        anyhow::ensure!(
            next.http_port >= 1,
            "HTTP proxy port must be between 1 and 65535"
        );
        anyhow::ensure!(
            next.socks_port != next.http_port,
            "SOCKS5 and HTTP proxy ports must differ"
        );
        anyhow::ensure!(
            ["system", "light", "dark"].contains(&next.theme.as_str()),
            "theme must be system, light or dark"
        );
        anyhow::ensure!(
            ["", "en", "fa"].contains(&next.language.as_str()),
            "language must be en or fa"
        );
        if next.language.is_empty() {
            next.language = "en".into();
        }
        // CQ-W-12: "h3" used to validate here but could never connect
        // (this build is HTTP/2-only) — reject it at save time with the
        // engine's own explanation instead of a delayed connect failure.
        anyhow::ensure!(
            ["auto", "h2"].contains(&next.transport.as_str()),
            "transport must be auto or h2 (this build implements HTTP/2 only; HTTP/3 is not available)"
        );
        // A direct fallback would bypass the kill switch as soon as the
        // upstream session drops. Persist a coherent configuration instead of
        // relying on every caller to check the combination.
        if next.kill_switch {
            next.direct_fallback = false;
            // REL-W-05: on Windows, proxy mode without the system proxy
            // leaves every proxy-aware app direct — persist a coherent
            // kill-switch configuration instead of a hollow one.
            #[cfg(target_os = "windows")]
            if !next.tun_mode {
                next.set_system_proxy = true;
            }
        }
        next.doh_endpoint = clean_host(next.doh_endpoint);
        next.bypass_domains = clean_bypass_domains(&next.bypass_domains);
        next.bypass_processes = clean_bypass_processes(&next.bypass_processes);

        let data = serde_json::to_string_pretty(&next)?;
        let data = format!("{data}\n");
        crate::atomic::write(&self.path, data.as_bytes())?;
        *self.cur.lock() = next;
        Ok(())
    }
}

fn pick_theme(t: &str) -> String {
    match t {
        "light" | "dark" => t.to_string(),
        _ => "system".to_string(),
    }
}
fn pick_language(l: &str) -> String {
    match l {
        "fa" => "fa".to_string(),
        _ => "en".to_string(),
    }
}
/// Accept a bare hostname only: the DoH client supplies its own https:// and
/// path, so a scheme or extra path would make the request go somewhere else.
fn clean_host(value: String) -> String {
    let host = value.trim().trim_end_matches('.').to_string();
    if !is_rfc1123_hostname(&host) {
        return String::new();
    }
    host
}

fn pick_transport(t: &str) -> String {
    match t {
        "h2" | "auto" => t.to_string(),
        // CQ-W-12: stored-config migration — a legacy "h3" can never
        // connect in this build; heal it to "auto" (HTTP/2) and say so.
        "h3" => {
            crate::log::warn_at(
                crate::log::Layer::Application,
                "stored transport=h3 is not supported by this build; falling back to auto (HTTP/2)",
            );
            "auto".to_string()
        }
        _ => "auto".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_host_and_bypass_domains_reject_loose_syntax() {
        assert_eq!(clean_host("dns.example.com".into()), "dns.example.com");
        assert_eq!(clean_host("dns.example.com.".into()), "dns.example.com");
        assert_eq!(clean_host("bad host".into()), "");
        assert_eq!(clean_host("bad\thost".into()), "");
        assert_eq!(clean_host("bad/host".into()), "");
        assert_eq!(clean_host("-bad.example.com".into()), "");
        assert_eq!(clean_host("bad..example.com".into()), "");
        let cleaned = clean_bypass_domains(&[
            "good.example.com".into(),
            "*.wild.example.com".into(),
            "bad\x01.example.com".into(),
            "bad host".into(),
        ]);
        assert_eq!(cleaned, vec!["good.example.com", "*.wild.example.com"]);
    }

    #[test]
    fn legacy_settings_without_save_logs_to_file_defaults_to_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");

        let mut legacy = serde_json::to_value(Settings::default()).unwrap();
        legacy.as_object_mut().unwrap().remove("saveLogsToFile");
        std::fs::write(&path, serde_json::to_vec_pretty(&legacy).unwrap()).unwrap();

        let store = Store::with_path(path);
        assert!(store.get().save_logs_to_file);
        assert!(store.load_error().is_none());
    }

    #[test]
    fn transport_h3_is_rejected_on_save_and_healed_on_load() {
        // CQ-W-12: h3 can never connect in this build — save must refuse
        // it, and a legacy stored h3 heals to auto on load.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let store = Store::with_path(path.clone());
        let bad = Settings {
            transport: "h3".into(),
            ..Settings::default()
        };
        assert!(store.save(bad).is_err(), "h3 must not validate");
        std::fs::write(&path, r#"{"transport":"h3"}"#).unwrap();
        let healed = Store::with_path(path);
        assert_eq!(healed.get().transport, "auto");
        assert!(healed.load_error().is_none());
    }

    #[test]
    fn close_to_tray_defaults_true_and_survives_reload() {
        // PLT-W-13: legacy files without closeToTray keep the hide-to-tray
        // behaviour; an explicit false must survive save + reload (it is in
        // load()'s merge list, not silently reset).
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, r#"{"theme":"dark"}"#).unwrap();
        let store = Store::with_path(path.clone());
        assert!(store.get().close_to_tray, "legacy default");
        let settings = Settings {
            close_to_tray: false,
            ..Settings::default()
        };
        store.save(settings).unwrap();
        assert!(!Store::with_path(path).get().close_to_tray);
    }

    #[test]
    fn explicit_save_logs_to_file_false_is_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");

        let mut settings = serde_json::to_value(Settings::default()).unwrap();
        settings["saveLogsToFile"] = serde_json::Value::Bool(false);
        std::fs::write(&path, serde_json::to_vec_pretty(&settings).unwrap()).unwrap();

        let store = Store::with_path(path);
        assert!(!store.get().save_logs_to_file);
        assert!(store.load_error().is_none());
    }

    #[test]
    fn partial_legacy_profile_merges_with_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        // A profile written by an older build may only contain a few keys.
        std::fs::write(
            &path,
            r#"{"theme":"dark","language":"fa","socksPort":1081}"#,
        )
        .unwrap();

        let store = Store::with_path(path);
        let settings = store.get();
        assert_eq!(settings.theme, "dark");
        assert_eq!(settings.language, "fa");
        assert_eq!(settings.socks_port, 1081);
        // Missing fields fall back to defaults instead of rejecting the file.
        assert_eq!(settings.http_port, 8080);
        assert_eq!(settings.transport, "auto");
        assert!(store.load_error().is_none());
    }

    #[test]
    fn bypass_processes_are_cleaned_and_survive_reload() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let store = Store::with_path(path.clone());
        let settings = Settings {
            bypass_processes: vec![
                "C:\\Apps\\RustDesk\\rustdesk.exe".into(),
                "c:/apps/rustdesk/RUSTDESK.EXE".into(), // duplicate after normalization
                "  ".into(),
                "bad\u{0007}path.exe".into(),
            ],
            ..Settings::default()
        };
        store.save(settings).unwrap();
        assert_eq!(
            store.get().bypass_processes,
            vec!["C:\\Apps\\RustDesk\\rustdesk.exe".to_string()]
        );
        // Reload from disk: the field must be in load()'s merge list or it
        // silently resets to the default.
        let reloaded = Store::with_path(path);
        assert_eq!(
            reloaded.get().bypass_processes,
            vec!["C:\\Apps\\RustDesk\\rustdesk.exe".to_string()]
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn kill_switch_forces_system_proxy_in_windows_proxy_mode() {
        // REL-W-05: kill + proxy mode + system proxy off is hollow for
        // proxy-aware apps; the saved config must cohere.
        let dir = tempfile::tempdir().unwrap();
        let store = Store::with_path(dir.path().join("settings.json"));
        let settings = Settings {
            kill_switch: true,
            tun_mode: false,
            set_system_proxy: false,
            ..Settings::default()
        };
        store.save(settings).unwrap();
        assert!(store.get().set_system_proxy);
    }

    #[test]
    fn kill_switch_disables_direct_fallback_on_save() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::with_path(dir.path().join("settings.json"));
        let settings = Settings {
            kill_switch: true,
            direct_fallback: true,
            ..Settings::default()
        };
        store.save(settings).unwrap();
        assert!(store.get().kill_switch);
        assert!(!store.get().direct_fallback);
    }
}
