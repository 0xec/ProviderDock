//! Small cross-domain file utilities.
//!
//! Atomic write lives here (not inside `agents::config_io`) because any module
//! that persists a config or cache file may need it — e.g. `modelsdev` writes
//! its cache without any agent context.

use serde_json::{Map, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Placeholder shown to the frontend instead of stored secret values. Sending
/// it back on save keeps the previously stored value unchanged.
pub const MASKED_SECRET_VALUE: &str = "••••••••";

/// Mask every non-empty string value in a JSON map with [`MASKED_SECRET_VALUE`].
pub fn mask_secret_map(value: &Value) -> Value {
    let mut out = Map::new();
    if let Some(obj) = value.as_object() {
        for (k, v) in obj {
            let masked = match v.as_str() {
                Some(text) if !text.is_empty() => Value::String(MASKED_SECRET_VALUE.to_string()),
                Some(_) => Value::String(String::new()),
                None => v.clone(),
            };
            out.insert(k.clone(), masked);
        }
    }
    Value::Object(out)
}

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Create `dir` (and parents) and tighten permissions to `0o700` on Unix.
pub fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Follow a symlinked destination (including dangling and relative links) so an
/// atomic rename updates the link target instead of replacing the link itself.
fn resolve_write_target(real: &Path) -> PathBuf {
    let mut current = real.to_path_buf();
    for _ in 0..16 {
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => match fs::read_link(&current) {
                Ok(target) => {
                    current = if target.is_absolute() {
                        target
                    } else {
                        match current.parent() {
                            Some(parent) => parent.join(target),
                            None => target,
                        }
                    };
                }
                Err(_) => break,
            },
            _ => break,
        }
    }
    current
}

#[cfg_attr(not(unix), allow(unused_variables))]
fn write_atomic_inner(
    target: &Path,
    bytes: &[u8],
    private_file: bool,
    private_parent: bool,
) -> std::io::Result<()> {
    let resolved = resolve_write_target(target);
    let real = resolved.as_path();
    if let Some(parent) = real.parent() {
        if private_parent {
            ensure_private_dir(parent)?;
        } else {
            fs::create_dir_all(parent)?;
        }
    }
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = real
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_else(|| "config".to_string());
    let tmp = real.with_file_name(format!(
        ".{}.{}.{}.tmp",
        file_name,
        std::process::id(),
        seq
    ));

    #[cfg(unix)]
    let desired_mode = {
        if private_file {
            0o600
        } else {
            // Preserve an existing destination's permission bits so overwriting a
            // secret-bearing config (e.g. 0600 MCP/agent config) never widens it;
            // brand-new files default to owner-only 0600 as well.
            match fs::symlink_metadata(real) {
                Ok(meta) if meta.file_type().is_file() => {
                    use std::os::unix::fs::PermissionsExt;
                    meta.permissions().mode() & 0o777
                }
                _ => 0o600,
            }
        }
    };

    let write_res: std::io::Result<()> = (|| {
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt;
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            opts.mode(desired_mode);
            let file = opts.open(&tmp)?;
            // `mode` is masked by umask; apply the exact bits afterwards since the
            // temp file is owned by us and not yet published.
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(desired_mode))?;
            file
        };
        #[cfg(not(unix))]
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }

    match fs::rename(&tmp, real) {
        Ok(()) => Ok(()),
        #[cfg(windows)]
        Err(first_err) => {
            // On Windows, rename fails if destination already exists; swap via backup file.
            let bak = real.with_file_name(format!(
                ".{}.{}.{}.swap",
                file_name,
                std::process::id(),
                seq
            ));
            let moved_old = real.symlink_metadata().is_ok() && fs::rename(real, &bak).is_ok();
            match fs::rename(&tmp, real) {
                Ok(()) => {
                    if moved_old {
                        let _ = fs::remove_file(&bak);
                    }
                    Ok(())
                }
                Err(e) => {
                    if moved_old {
                        let _ = fs::rename(&bak, real);
                    }
                    let _ = fs::remove_file(&tmp);
                    Err(if moved_old { e } else { first_err })
                }
            }
        }
        #[cfg(not(windows))]
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            Err(e)
        }
    }
}

/// Write `bytes` to `real` atomically: write to a unique temp file in the same
/// directory, `sync_all`, then rename over the target. Never falls back to
/// non-atomic in-place writes.
pub fn write_atomic(real: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_atomic_inner(real, bytes, false, false)
}

/// Write `bytes` to `real` atomically with owner-only permissions (`0o600`) on
/// Unix applied at temp-file creation time, AND tighten the parent directory to
/// `0o700` (only use for app-owned private directories, never `$HOME` or `/tmp`).
pub fn write_atomic_private(real: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_atomic_inner(real, bytes, true, true)
}

/// Write `bytes` to `real` atomically with owner-only file permissions (`0o600`)
/// on Unix without changing the permissions of an existing parent directory.
pub fn write_atomic_mode_0600(real: &Path, bytes: &[u8]) -> std::io::Result<()> {
    write_atomic_inner(real, bytes, true, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_atomic_roundtrips_and_leaves_no_temp_files() {
        let dir =
            std::env::temp_dir().join(format!("providerdock-util-test-{}", std::process::id()));
        let path = dir.join("out.txt");
        std::fs::create_dir_all(&dir).ok();
        write_atomic(&path, b"hello").expect("write_atomic");
        assert_eq!(std::fs::read(&path).unwrap(), b"hello");
        // Overwrite through the same path exercised by config writers.
        write_atomic(&path, b"world").expect("overwrite");
        assert_eq!(std::fs::read(&path).unwrap(), b"world");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_preserves_private_mode_and_defaults_to_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("providerdock-util-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // New file defaults to 0600.
        let fresh = dir.join("fresh.json");
        write_atomic(&fresh, b"{}").unwrap();
        assert_eq!(fs::metadata(&fresh).unwrap().permissions().mode() & 0o777, 0o600);

        // Overwriting a 0600 secret-bearing config must not widen it.
        let secret = dir.join("settings.json");
        std::fs::write(&secret, b"{}").unwrap();
        std::fs::set_permissions(&secret, fs::Permissions::from_mode(0o600)).unwrap();
        write_atomic(&secret, b"{\"a\":1}").unwrap();
        assert_eq!(
            fs::metadata(&secret).unwrap().permissions().mode() & 0o777,
            0o600
        );

        // Existing non-private modes are preserved exactly.
        let shared = dir.join("shared.json");
        std::fs::write(&shared, b"{}").unwrap();
        std::fs::set_permissions(&shared, fs::Permissions::from_mode(0o640)).unwrap();
        write_atomic(&shared, b"{}").unwrap();
        assert_eq!(
            fs::metadata(&shared).unwrap().permissions().mode() & 0o777,
            0o640
        );

        std::fs::remove_dir_all(&dir).ok();
    }
    #[cfg(unix)]
    #[test]
    fn write_atomic_follows_symlink_destination() {
        let dir = std::env::temp_dir().join(format!(
            "pd-util-symlink-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let real_target = dir.join("real.txt");
        fs::write(&real_target, b"old").unwrap();
        let link = dir.join("link.txt");
        std::os::unix::fs::symlink(&real_target, &link).unwrap();

        write_atomic(&link, b"new").unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read(&real_target).unwrap(), b"new");
        let _ = fs::remove_dir_all(&dir);
    }

}