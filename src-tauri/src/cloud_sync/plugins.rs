//! Provider plugin files packed into and restored from the sync payload.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

pub(super) fn validate_plugin_filename(name: &str) -> Result<&str, String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || !trimmed.ends_with(".json")
    {
        return Err(format!("非法的 Provider 插件文件名: {}", name));
    }
    Ok(trimmed)
}

const MAX_PLUGIN_JSON_BYTES: usize = 2 * 1024 * 1024;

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

pub(super) fn restore_provider_plugins(
    dir: &Path,
    plugins: &BTreeMap<String, String>,
) -> Result<(), String> {
    for (name, content) in plugins {
        validate_plugin_filename(name)?;
        if content.len() > MAX_PLUGIN_JSON_BYTES {
            return Err(format!("Provider 插件 {} 超过 2MB 限制", name));
        }
    }
    if plugins.is_empty() && !dir.exists() {
        return Ok(());
    }
    fs::create_dir_all(dir).map_err(|e| format!("创建 Provider 插件目录失败: {}", e))?;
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
            if name.ends_with(".json") && !plugins.contains_key(&name) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    for (name, content) in plugins {
        let dst = dir.join(name);
        fs::write(&dst, content.as_bytes())
            .map_err(|e| format!("写入 Provider 插件 {} 失败: {}", name, e))?;
    }
    Ok(())
}
