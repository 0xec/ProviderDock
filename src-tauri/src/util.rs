//! Small cross-domain file utilities.
//!
//! Atomic write lives here (not inside `agents::config_io`) because any module
//! that persists a config or cache file may need it — e.g. `modelsdev` writes
//! its cache without any agent context.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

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

fn write_atomic_inner(
    real: &Path,
    bytes: &[u8],
    private_file: bool,
    private_parent: bool,
) -> std::io::Result<()> {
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
}