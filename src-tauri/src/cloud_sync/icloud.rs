//! 基于系统 iCloud Drive 目录的原子文件同步后端（macOS 自动为服务目录应用应用图标徽章）。

use std::fs;
use std::path::{Component, Path, PathBuf};

#[cfg(target_os = "macos")]
const APP_ICON_PNG: &[u8] = include_bytes!("../../icons/icon.png");

#[cfg(target_os = "macos")]
extern "C" {
    fn pd_set_badged_folder_icon(
        folder_path_utf8: *const std::ffi::c_char,
        icon_png_bytes: *const u8,
        icon_png_len: usize,
    ) -> i32;
}

/// 为 macOS 上的指定目录应用「蓝色文件夹 + ProviderDock 图标徽章」自定义图标。
/// 若目录已存在 `Icon\r` 自定义图标资源则跳过，避免重复写入触发 iCloud 冗余同步。
pub fn apply_folder_icon(dir: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        if !dir.is_dir() {
            return Ok(());
        }
        if dir.join("Icon\r").exists() {
            return Ok(());
        }
        let path_str = dir
            .to_str()
            .ok_or_else(|| "iCloud 服务目录路径包含无效 UTF-8 字符".to_string())?;
        let c_path = std::ffi::CString::new(path_str)
            .map_err(|_| "iCloud 服务目录路径包含空字符".to_string())?;
        let rc = unsafe {
            pd_set_badged_folder_icon(c_path.as_ptr(), APP_ICON_PNG.as_ptr(), APP_ICON_PNG.len())
        };
        if rc != 0 {
            return Err(format!("设置文件夹程序图标失败（错误码 {}）", rc));
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = dir;
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct IcloudStorage {
    service_dir: PathBuf,
    profile_dir: PathBuf,
    apply_icon: bool,
}

pub fn validate_profile_name(profile: &str) -> Result<String, String> {
    let trimmed = profile.trim();
    if trimmed.is_empty() {
        return Ok("default".to_string());
    }
    if trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains('\0')
        || trimmed.chars().any(|c| c.is_control())
    {
        return Err(format!("非法的同步配置名: {}", profile));
    }
    let mut comps = Path::new(trimmed).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => {}
        _ => return Err(format!("非法的同步配置名: {}", profile)),
    }
    let stem = trimmed.split('.').next().unwrap_or(trimmed).to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        return Err(format!("非法的同步配置名: {}", profile));
    }
    Ok(trimmed.to_string())
}

impl IcloudStorage {
    pub fn from_system(profile: &str) -> Result<Self, String> {
        let base = crate::paths::icloud_service_dir().ok_or_else(|| {
            "未检测到本地 iCloud Drive 目录，请确认已在系统中登录并开启 iCloud Drive".to_string()
        })?;
        let clean_profile = validate_profile_name(profile)?;
        Ok(Self {
            profile_dir: base.join(&clean_profile),
            service_dir: base,
            apply_icon: true,
        })
    }

    #[cfg(test)]
    pub fn from_base_dir(base_dir: PathBuf, profile: &str) -> Result<Self, String> {
        let clean_profile = validate_profile_name(profile)?;
        Ok(Self {
            profile_dir: base_dir.join(&clean_profile),
            service_dir: base_dir,
            apply_icon: false,
        })
    }

    pub fn profile_dir(&self) -> &Path {
        &self.profile_dir
    }

    pub fn ensure_dir(&self) -> Result<(), String> {
        fs::create_dir_all(&self.profile_dir)
            .map_err(|e| format!("创建 iCloud 服务目录失败 {}: {}", self.profile_dir.display(), e))?;
        if self.apply_icon {
            if let Err(e) = apply_folder_icon(&self.service_dir) {
                crate::logger::warn("providerdock.sync", &format!("设置 iCloud 目录图标失败: {}", e));
            }
        }
        Ok(())
    }

    pub fn read_file(&self, filename: &str) -> Result<Option<Vec<u8>>, String> {
        const MAX_ICLOUD_FILE_BYTES: u64 = 128 * 1024 * 1024;
        if filename.is_empty()
            || filename.contains('/')
            || filename.contains('\\')
            || filename.contains('\0')
            || filename == "."
            || filename == ".."
        {
            return Err(format!("非法的 iCloud 文件名: {}", filename));
        }
        let target = self.profile_dir.join(filename);
        let read_bounded = |p: &std::path::Path| -> Result<Vec<u8>, String> {
            let meta = fs::symlink_metadata(p)
                .map_err(|e| format!("读取 iCloud 文件信息失败 {}: {}", p.display(), e))?;
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err(format!("拒绝读取非常规 iCloud 文件: {}", p.display()));
            }
            if meta.len() > MAX_ICLOUD_FILE_BYTES {
                return Err("iCloud 备份文件超过 128 MiB 安全限制".into());
            }
            fs::read(p).map_err(|e| format!("读取 iCloud 备份文件失败 {}: {}", p.display(), e))
        };
        if target.symlink_metadata().is_ok_and(|m| !m.file_type().is_symlink() && m.file_type().is_file()) {
            return Ok(Some(read_bounded(&target)?));
        }

        #[cfg(target_os = "macos")]
        {
            let placeholder = self.profile_dir.join(format!(".{}.icloud", filename));
            if placeholder.exists() {
                if let Ok(mut child) = std::process::Command::new("/usr/bin/brctl")
                    .arg("download")
                    .arg(&placeholder)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    let deadline =
                        std::time::Instant::now() + std::time::Duration::from_secs(30);
                    loop {
                        if matches!(child.try_wait(), Ok(Some(_)) | Err(_)) {
                            break;
                        }
                        if std::time::Instant::now() >= deadline {
                            let _ = child.kill();
                            let _ = child.wait();
                            return Err("调用 iCloud 下载命令超时，请稍后重试".into());
                        }
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                }
                for _ in 0..25 {
                    if target.symlink_metadata().is_ok_and(|m| !m.file_type().is_symlink() && m.file_type().is_file()) {
                        return Ok(Some(read_bounded(&target)?));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                return Err("iCloud 备份文件正在从云端下载中，请稍后重试".into());
            }
        }

        Ok(None)
    }

    pub fn write_file_atomic(&self, filename: &str, data: &[u8]) -> Result<(), String> {
        if filename.is_empty()
            || filename.contains('/')
            || filename.contains('\\')
            || filename.contains('\0')
            || filename == "."
            || filename == ".."
        {
            return Err(format!("非法的 iCloud 文件名: {}", filename));
        }
        self.ensure_dir()?;
        let target = self.profile_dir.join(filename);
        crate::util::write_atomic_mode_0600(&target, data)
            .map_err(|e| format!("写入 iCloud 文件失败 {}: {}", target.display(), e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icloud_atomic_read_write_and_profile_validation() {
        assert!(validate_profile_name("../bad").is_err());
        assert!(validate_profile_name("a/b").is_err());
        assert_eq!(validate_profile_name("").unwrap(), "default");

        let base = std::env::temp_dir().join(format!("pd_icloud_test_{}", uuid::Uuid::new_v4()));
        let storage = IcloudStorage::from_base_dir(base.clone(), "work").unwrap();
        storage.ensure_dir().unwrap();
        assert!(base.join("work").is_dir());
        assert!(storage.read_file("meta.json").unwrap().is_none());

        storage.write_file_atomic("meta.json", b"hello").unwrap();
        storage.write_file_atomic("meta.json", b"world").unwrap();
        assert_eq!(storage.read_file("meta.json").unwrap().unwrap(), b"world");

        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_applies_badged_folder_icon() {
        let dir = std::env::temp_dir().join(format!("pd_folder_icon_{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        apply_folder_icon(&dir).unwrap();
        assert!(dir.join("Icon\r").exists(), "expected macOS custom folder Icon\\r");
        // Calling a second time should short-circuit cleanly
        apply_folder_icon(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }
}
