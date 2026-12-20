//! Provider plugin files packed into and restored from the sync payload.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path};

pub(super) fn validate_plugin_filename(name: &str) -> Result<&str, String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains('\0')
        || trimmed.chars().any(|c| c.is_control())
        || !trimmed.ends_with(".json")
    {
        return Err(format!("非法的 Provider 插件文件名: {}", name));
    }
    let mut comps = Path::new(trimmed).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => {}
        _ => return Err(format!("非法的 Provider 插件文件名: {}", name)),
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
        return Err(format!("非法的 Provider 插件文件名: {}", name));
    }
    Ok(trimmed)
}

const MAX_PLUGIN_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_PLUGIN_COUNT: usize = 64;

pub(super) fn pack_provider_plugins(dir: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    if !dir.is_dir() {
        return Ok(out);
    }
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| format!("读取 Provider 插件目录失败: {}", e))?
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if ft.is_symlink() || !ft.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(".json") {
            continue;
        }
        validate_plugin_filename(&name)?;
        let meta = entry
            .metadata()
            .map_err(|e| format!("读取插件文件元数据失败 {}: {}", name, e))?;
        if meta.len() as usize > MAX_PLUGIN_JSON_BYTES {
            return Err(format!("Provider 插件 {} 超过 2MB 限制", name));
        }
        let content = fs::read_to_string(entry.path())
            .map_err(|e| format!("读取 Provider 插件 {} 失败: {}", name, e))?;
        out.insert(name, content);
    }
    Ok(out)
}

pub(super) struct PluginsRestoreTx {
    dir: std::path::PathBuf,
    prev_dir: Option<std::path::PathBuf>,
    written: Vec<String>,
    moved_old: Vec<String>,
}

impl PluginsRestoreTx {
    pub(super) fn rollback(&self) {
        for name in &self.written {
            let _ = fs::remove_file(self.dir.join(name));
        }
        if let Some(ref prev_dir) = self.prev_dir {
            let mut all_restored = true;
            for name in &self.moved_old {
                let src = prev_dir.join(name);
                let dst = self.dir.join(name);
                if src.exists() {
                    let _ = fs::remove_file(&dst);
                    if fs::rename(&src, &dst).is_err() {
                        all_restored = false;
                    }
                }
            }
            if all_restored {
                let _ = fs::remove_dir_all(prev_dir);
            }
        }
    }

    pub(super) fn commit(self) {
        if let Some(prev_dir) = self.prev_dir {
            let _ = fs::remove_dir_all(prev_dir);
        }
    }
}

pub(super) fn apply_provider_plugins_tx(
    dir: &Path,
    plugins: &BTreeMap<String, String>,
) -> Result<PluginsRestoreTx, String> {
    if plugins.len() > MAX_PLUGIN_COUNT {
        return Err(format!("Provider 插件数量超出限制 ({})", MAX_PLUGIN_COUNT));
    }
    let mut validated: Vec<(String, &str)> = Vec::with_capacity(plugins.len());
    for (name, content) in plugins {
        let clean = validate_plugin_filename(name)?;
        if content.len() > MAX_PLUGIN_JSON_BYTES {
            return Err(format!("Provider 插件 {} 超过 2MB 限制", clean));
        }
        serde_json::from_str::<serde_json::Value>(content)
            .map_err(|e| format!("Provider 插件 {} JSON 格式无效: {}", clean, e))?;
        validated.push((clean.to_string(), content.as_str()));
    }
    if plugins.is_empty() && !dir.exists() {
        return Ok(PluginsRestoreTx {
            dir: dir.to_path_buf(),
            prev_dir: None,
            written: Vec::new(),
            moved_old: Vec::new(),
        });
    }
    fs::create_dir_all(dir).map_err(|e| format!("创建 Provider 插件目录失败: {}", e))?;

    let nonce = format!("{}_{}", std::process::id(), uuid::Uuid::new_v4().simple());
    let prev_dir = dir.join(format!(".cloud_sync_prev_{nonce}"));
    fs::create_dir_all(&prev_dir)
        .map_err(|e| format!("创建 Provider 插件回滚目录失败: {}", e))?;

    let mut tx = PluginsRestoreTx {
        dir: dir.to_path_buf(),
        prev_dir: Some(prev_dir),
        written: Vec::new(),
        moved_old: Vec::new(),
    };

    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_symlink() || !ft.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name.ends_with(".json") {
                if let Some(ref pdir) = tx.prev_dir {
                    if let Err(e) = fs::rename(entry.path(), pdir.join(&name)) {
                        tx.rollback();
                        return Err(format!("暂存旧 Provider 插件 {} 失败: {}", name, e));
                    }
                    tx.moved_old.push(name);
                }
            }
        }
    }

    for (clean_name, content) in validated {
        let dst = dir.join(&clean_name);
        if let Err(e) = crate::util::write_atomic(&dst, content.as_bytes()) {
            tx.rollback();
            return Err(format!("写入 Provider 插件 {} 失败: {}", clean_name, e));
        }
        tx.written.push(clean_name);
    }
    Ok(tx)
}
