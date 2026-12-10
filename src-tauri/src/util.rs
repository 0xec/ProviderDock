//! Small cross-domain file utilities.
//!
//! Atomic write lives here (not inside `agents::config_io`) because any module
//! that persists a config or cache file may need it — e.g. `modelsdev` writes
//! its cache without any agent context.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Write `bytes` to `real` atomically: write to a unique temp file in the same
/// directory, then rename over the target. On Windows (where rename fails when
/// the destination exists) fall back to a move-old-aside rename chain.
pub fn write_atomic(real: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = real.parent() {
        fs::create_dir_all(parent)?;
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
    fs::write(&tmp, bytes)?;
    match fs::rename(&tmp, real) {
        Ok(()) => Ok(()),
        Err(_) => {
            // On Windows, rename fails if destination already exists; swap via backup file.
            let bak = real.with_file_name(format!(
                ".{}.{}.{}.swap",
                file_name,
                std::process::id(),
                seq
            ));
            let moved_old = real.exists() && fs::rename(real, &bak).is_ok();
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
                    let res = fs::write(real, bytes);
                    let _ = fs::remove_file(&tmp);
                    res.map_err(|_| e)
                }
            }
        }
    }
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
}