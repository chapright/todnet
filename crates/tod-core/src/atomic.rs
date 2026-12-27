//! Atomic-ish file replacement that never leaves the target missing.
//!
//! `std::fs::rename` cannot replace an existing file on Windows. The old
//! approach removed the target first and then renamed the temp file over it;
//! a failure in the second step lost the only copy of the file. Here the old
//! file is moved aside to a backup first and restored if the new one cannot
//! be installed.

use std::io::Write;
use std::path::Path;

pub fn write(path: &Path, data: &[u8]) -> anyhow::Result<()> {
    write_with(path, data, |from, to| std::fs::rename(from, to))
}

/// Same backup-and-restore algorithm, with the rename injectable so failure
/// paths can be tested without depending on filesystem permissions.
pub fn write_with<F>(path: &Path, data: &[u8], rename: F) -> anyhow::Result<()>
where
    F: Fn(&Path, &Path) -> std::io::Result<()>,
{
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let tmp = dir.join(format!(".{name}.tmp-{}", uuid::Uuid::new_v4()));
    {
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp)?;
        file.write_all(data)?;
        // Make the new contents durable before the rename installs them.
        file.sync_all()?;
        drop(file);
        // Restrict the temp file before it becomes the target: after the
        // rename there is a window (and a crash window) where a post-hoc
        // chmod has not run yet, leaving e.g. a secret readable by other
        // local users under the umask default.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
    }

    let backup = if path.exists() {
        let b = dir.join(format!(".{name}.bak-{}", uuid::Uuid::new_v4()));
        if let Err(e) = rename(path, &b) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        Some(b)
    } else {
        None
    };

    if let Err(e) = rename(&tmp, path) {
        if let Some(b) = &backup {
            let _ = rename(b, path);
        }
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    if let Some(b) = backup {
        let _ = std::fs::remove_file(b);
    }
    Ok(())
}

/// Restore a stranded backup. If the process dies between moving the target
/// aside and installing the temp file, the only copy of the target is a
/// `.<name>.bak-<uuid>` sibling and the target itself is missing; loaders
/// would otherwise treat the file as absent (defaults for settings, empty
/// store for accounts) and the next save would overwrite the real data.
/// Best effort: when the target is missing and a backup exists, put the
/// newest one back. A no-op in every other case.
pub fn recover(path: &Path) {
    if path.exists() {
        return;
    }
    let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) else {
        return;
    };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let prefix = format!(".{name}.bak-");
    let mut newest: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(&prefix) {
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        let candidate = entry.path();
        if newest.as_ref().is_none_or(|(time, _)| modified > *time) {
            newest = Some((modified, candidate));
        }
    }
    if let Some((_, backup)) = newest {
        let _ = std::fs::rename(&backup, path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recover_restores_a_stranded_backup() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("settings.json");
        write(&target, b"v1").unwrap();
        // Simulate a crash between moving the target aside and installing
        // the replacement: only the backup remains.
        let backup = dir.path().join(".settings.json.bak-test");
        std::fs::rename(&target, &backup).unwrap();
        recover(&target);
        assert_eq!(std::fs::read(&target).unwrap(), b"v1");
        // Idempotent when the target exists.
        recover(&target);
        assert_eq!(std::fs::read(&target).unwrap(), b"v1");
    }

    #[test]
    fn a_failed_first_rename_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("settings.json");
        write(&target, b"v1").unwrap();
        let result = write_with(&target, b"v2", |_from, _to| {
            Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "injected failure",
            ))
        });
        assert!(result.is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"v1");
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "temp files leaked: {leftovers:?}");
    }
}
