//! Filesystem primitives: safe replacement, copying, symlinks and junctions.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(super) fn remove_symlink(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        std::fs::remove_dir(path).or_else(|_| std::fs::remove_file(path))
    }
    #[cfg(not(windows))]
    {
        std::fs::remove_file(path)
    }
}

// Junctions may echo the target in a different but equivalent form (case,
// short paths, `\\?\` prefix), so compare on canonical paths rather than
// exact string equality.
pub(super) fn link_points_to(path: &Path, expected: &Path) -> bool {
    let raw = match std::fs::read_link(path) {
        Ok(t) => t,
        Err(_) => return false,
    };
    let raw = if raw.is_relative() {
        path.parent().map(|p| p.join(&raw)).unwrap_or(raw)
    } else {
        raw
    };
    if raw == expected {
        return true;
    }
    match (std::fs::canonicalize(&raw), std::fs::canonicalize(expected)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

pub(super) fn replace_dir_safely(src_dir: &Path, dst_dir: &Path) -> Result<(), String> {
    let parent = dst_dir
        .parent()
        .ok_or_else(|| format!("无效目标目录: {}", dst_dir.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("无法创建目录 {}: {}", parent.display(), e))?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let base_name = dst_dir
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "skill".to_string());
    let stage_dir = parent.join(format!(".stage_{}_{}_{}", base_name, pid, seq));
    let backup_dir = parent.join(format!(".bak_{}_{}_{}", base_name, pid, seq));

    let _ = std::fs::remove_dir_all(&stage_dir);
    if !copy_dir_recursive(src_dir, &stage_dir) {
        let _ = std::fs::remove_dir_all(&stage_dir);
        return Err("复制文件失败".into());
    }
    if stage_dir.join(".git").exists() {
        let _ = std::fs::remove_dir_all(stage_dir.join(".git"));
    }

    let had_existing = dst_dir.symlink_metadata().is_ok();
    if had_existing {
        let _ = std::fs::remove_dir_all(&backup_dir);
        if let Err(e) = std::fs::rename(dst_dir, &backup_dir) {
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err(format!("替换目录失败: {}", e));
        }
    }
    if let Err(e) = std::fs::rename(&stage_dir, dst_dir) {
        let _ = std::fs::remove_dir_all(&stage_dir);
        if had_existing && backup_dir.exists() {
            let _ = std::fs::rename(&backup_dir, dst_dir);
        }
        return Err(format!("替换目录失败: {}", e));
    }
    if had_existing && backup_dir.exists() {
        let _ = std::fs::remove_dir_all(&backup_dir);
    }
    Ok(())
}

pub(super) fn copy_dir_recursive(src: &Path, dst: &Path) -> bool {
    let Ok(meta) = src.symlink_metadata() else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
        return false;
    }
    if std::fs::create_dir_all(dst).is_err() {
        return false;
    }
    let entries = match std::fs::read_dir(src) {
        Ok(e) => e,
        Err(_) => return false,
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let from = entry.path();
        let to = dst.join(&name);
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if ft.is_symlink() {
            // Do not traverse symlinks recursively to avoid symlink cycles.
            continue;
        }
        if ft.is_dir() {
            if !copy_dir_recursive(&from, &to) {
                return false;
            }
        } else if ft.is_file() && std::fs::copy(&from, &to).is_err() {
            return false;
        }
    }
    true
}

#[cfg(windows)]
pub(super) fn link_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    match std::os::windows::fs::symlink_dir(src, dst) {
        Ok(()) => Ok(()),
        // Creating a symlink needs Developer Mode or elevation; a directory
        // junction works for standard users with no special privilege.
        Err(e) => match create_dir_junction(src, dst) {
            Ok(()) => Ok(()),
            Err(jerr) => Err(std::io::Error::new(
                e.kind(),
                format!("symlink: {}; junction: {}", e, jerr),
            )),
        },
    }
}

/// Create a directory junction without elevation, via the NTFS reparse-point
/// API (DeviceIoControl + FSCTL_SET_REPARSE_POINT) wrapped by the `junction`
/// crate instead of shelling out to `cmd`/`mklink`. The junction path must
/// not exist yet (callers remove any stale link beforehand) and the target
/// must exist; works on NTFS volumes only.
#[cfg(windows)]
pub(super) fn create_dir_junction(target: &Path, junction: &Path) -> std::io::Result<()> {
    if let Some(parent) = junction.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    junction::create(target, junction)
}

#[cfg(not(windows))]
pub(super) fn link_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(src, dst)
}
