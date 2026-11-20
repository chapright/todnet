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
    }

    let backup = if path.exists() {
        let b = dir.join(format!(".{name}.bak-{}", uuid::Uuid::new_v4()));
        rename(path, &b)?;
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
