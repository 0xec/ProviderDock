//! Config file IO: backups, atomic writes, JSONC parsing, and small JSON helpers.

use crate::paths::{backups_dir, expand_home};
use jsonc_parser::cst::{CstInputValue, CstObject, CstRootNode};
use jsonc_parser::{parse_to_serde_value, ParseOptions};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub use crate::util::write_atomic;

pub fn backup_file_path_in(backup_root: &Path, agent_id: &str, real: &Path) -> PathBuf {
    let name = real
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_default();
    backup_root.join(agent_id).join(format!("{}.orig", name))
}

pub fn backup_file_path(agent_id: &str, real: &Path) -> PathBuf {
    backup_file_path_in(&backups_dir(), agent_id, real)
}

pub fn backup_absent_marker_path_in(backup_root: &Path, agent_id: &str, real: &Path) -> PathBuf {
    let name = real
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_default();
    backup_root.join(agent_id).join(format!("{}.absent", name))
}

pub fn backup_absent_marker_path(agent_id: &str, real: &Path) -> PathBuf {
    backup_absent_marker_path_in(&backups_dir(), agent_id, real)
}

pub fn ensure_backup_in(backup_root: &Path, agent_id: &str, real: &Path) -> Result<(), String> {
    let bak = backup_file_path_in(backup_root, agent_id, real);
    let absent = backup_absent_marker_path_in(backup_root, agent_id, real);
    if bak.exists() || absent.exists() {
        return Ok(());
    }
    if let Some(parent) = bak.parent() {
        crate::util::ensure_private_dir(parent)
            .map_err(|e| format!("创建备份目录失败 {}: {}", parent.display(), e))?;
    }
    match fs::symlink_metadata(real) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Record that the file did not exist prior to first write so later
            // refreshes never copy ProviderDock's generated config into `.orig`.
            crate::util::write_atomic_private(&absent, b"")
                .map_err(|e| format!("写入备份标记失败 {}: {}", absent.display(), e))?;
            return Ok(());
        }
        Err(e) => {
            return Err(format!(
                "无法检查配置文件以创建备份 {}: {}",
                real.display(),
                e
            ))
        }
        Ok(_) => {}
    }
    // Never silently skip the backup when the existing file cannot be read:
    // overwriting without a backup would destroy the user's configuration.
    let bytes = fs::read(real)
        .map_err(|e| format!("无法读取配置文件以创建备份 {}: {}", real.display(), e))?;
    crate::util::write_atomic_private(&bak, &bytes)
        .map_err(|e| format!("写入备份失败 {}: {}", bak.display(), e))?;
    Ok(())
}

pub fn ensure_backup(agent_id: &str, real: &Path) -> Result<(), String> {
    ensure_backup_in(&backups_dir(), agent_id, real)
}

fn managed_providers_manifest_in(backup_root: &Path, agent_id: &str) -> PathBuf {
    backup_root.join(agent_id).join("managed_providers.json")
}

pub fn read_managed_provider_keys_in(backup_root: &Path, agent_id: &str) -> Vec<String> {
    let path = managed_providers_manifest_in(backup_root, agent_id);
    let Ok(text) = fs::read_to_string(&path) else {
        return vec![];
    };
    serde_json::from_str::<Vec<String>>(&text).unwrap_or_default()
}

pub fn read_managed_provider_keys(agent_id: &str) -> Vec<String> {
    read_managed_provider_keys_in(&backups_dir(), agent_id)
}

pub fn record_managed_provider_keys_in(backup_root: &Path, agent_id: &str, keys: &[String]) {
    let mut merged: std::collections::BTreeSet<String> =
        read_managed_provider_keys_in(backup_root, agent_id)
            .into_iter()
            .filter(|k| !k.trim().is_empty())
            .collect();
    for k in keys {
        let trimmed = k.trim();
        if !trimmed.is_empty() {
            merged.insert(trimmed.to_string());
        }
    }
    let path = managed_providers_manifest_in(backup_root, agent_id);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let list: Vec<String> = merged.into_iter().collect();
    if let Ok(json_text) = serde_json::to_string_pretty(&list) {
        let _ = write_atomic(&path, format!("{json_text}\n").as_bytes());
    }
}

pub fn record_managed_provider_keys(agent_id: &str, keys: &[String]) {
    record_managed_provider_keys_in(&backups_dir(), agent_id, keys);
}

pub fn clear_managed_provider_keys_in(backup_root: &Path, agent_id: &str) {
    let path = managed_providers_manifest_in(backup_root, agent_id);
    let _ = fs::remove_file(path);
}

pub fn clear_managed_provider_keys(agent_id: &str) {
    clear_managed_provider_keys_in(&backups_dir(), agent_id);
}

pub fn atomic_write(agent_id: &str, path_template: &str, content: &str) -> Result<(), String> {
    let real = expand_home(path_template);
    ensure_backup(agent_id, &real)?;
    write_atomic(&real, content.as_bytes())
        .map_err(|e| format!("原子写入失败：{} ({})", real.display(), e))
}

/// 与 `atomic_write` 相同，在创建临时文件阶段即把权限收成仅所有者可读写（`0o600`），
/// 避免明文 API key 落地时的 TOCTOU 权限窗口。
pub fn atomic_write_private(
    agent_id: &str,
    path_template: &str,
    content: &str,
) -> Result<(), String> {
    let real = expand_home(path_template);
    ensure_backup(agent_id, &real)?;
    crate::util::write_atomic_private(&real, content.as_bytes())
        .map_err(|e| format!("原子写入失败：{} ({})", real.display(), e))
}

pub fn atomic_replace(path: &Path, content: &str) -> Result<(), String> {
    write_atomic(path, content.as_bytes())
        .map_err(|e| format!("原子写入失败：{} ({})", path.display(), e))
}

/// Replace a private config file in-place without creating or updating `.orig` backups.
pub fn atomic_replace_private(path_template: &str, content: &str) -> Result<(), String> {
    let real = expand_home(path_template);
    crate::util::write_atomic_private(&real, content.as_bytes())
        .map_err(|e| format!("原子写入失败：{} ({})", real.display(), e))
}

pub fn restore_backup(agent_id: &str, path_template: &str) -> Result<(), String> {
    let real = expand_home(path_template);
    let bak = backup_file_path(agent_id, &real);
    let absent = backup_absent_marker_path(agent_id, &real);
    if bak.exists() {
        let bytes =
            fs::read(&bak).map_err(|e| format!("无法读取备份：{} ({})", bak.display(), e))?;
        crate::util::write_atomic_private(&real, &bytes)
            .map_err(|e| format!("还原提交失败：{} ({})", real.display(), e))?;
        let _ = fs::remove_file(&absent);
        return Ok(());
    }
    if absent.exists() {
        // The file did not exist before ProviderDock generated it: delete it so
        // disabling the agent leaves no generated (or secret-bearing) config behind.
        match fs::remove_file(&real) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!(
                    "删除生成的配置文件失败：{} ({})",
                    real.display(),
                    e
                ))
            }
        }
        let _ = fs::remove_file(&absent);
    }
    Ok(())
}

pub fn restore_backup_if_exists(agent_id: &str, path_template: &str) -> Result<(), String> {
    let real = expand_home(path_template);
    if backup_file_path(agent_id, &real).exists()
        || backup_absent_marker_path(agent_id, &real).exists()
    {
        return restore_backup(agent_id, path_template);
    }
    Ok(())
}

/// 清理指定备份键目录下保存的历史 `.orig` 备份与 `.mcp_owned.json` 清单。
pub fn clear_agent_backups_in(backup_root: &Path, backup_keys: &[&str]) {
    for key in backup_keys {
        let trimmed = key.trim();
        if trimmed.is_empty()
            || trimmed.contains('/')
            || trimmed.contains('\\')
            || trimmed.contains("..")
        {
            continue;
        }
        let dir = backup_root.join(trimmed);
        if dir.is_dir() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// 若文件存在则删除；不存在时忽略 `NotFound`。
pub fn remove_file_if_exists(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("删除文件失败：{} ({})", path.display(), e)),
    }
}

pub fn read_jsonc(path: &Path) -> Value {
    read_jsonc_strict(path).unwrap_or(json!({}))
}

/// Strictly parse a JSON/JSONC file for read-modify-write paths using `jsonc-parser`.
/// Returns `Ok(json!({}))` ONLY when the file does not exist or has no root value;
/// returns `Err` on I/O or syntax errors so callers never overwrite a user's config with `{}`.
pub fn read_jsonc_strict(path: &Path) -> Result<Value, String> {
    if !path.exists() {
        return Ok(json!({}));
    }
    let text = fs::read_to_string(path)
        .map_err(|e| format!("无法读取配置文件 {}：{}", path.display(), e))?;
    let trimmed = text.strip_prefix('\u{feff}').unwrap_or(&text);
    if trimmed.trim().is_empty() {
        return Ok(json!({}));
    }
    let parsed: Option<Value> =
        parse_to_serde_value(trimmed, &ParseOptions::default()).map_err(|e| {
            format!(
                "配置文件 {} JSON/JSONC 语法解析失败（已中止写入以防清空原配置）：{}",
                path.display(),
                e
            )
        })?;
    match parsed {
        None => Ok(json!({})),
        Some(val) if val.is_object() => Ok(val),
        Some(_) => Err(format!(
            "配置文件 {} 根节点不是 JSON 对象（已中止写入以防清空原配置）",
            path.display()
        )),
    }
}

/// Parse a JSON/JSONC string into a lossless CST root node, preserving comments and formatting.
pub fn parse_jsonc_cst(text: &str) -> Result<CstRootNode, String> {
    let clean = text.strip_prefix('\u{feff}').unwrap_or(text);
    let src = if clean.trim().is_empty() {
        "{}\n"
    } else {
        clean
    };
    CstRootNode::parse(src, &ParseOptions::default())
        .map_err(|e| format!("JSON/JSONC 语法解析失败：{}", e))
}

/// Strictly read and parse a JSON/JSONC file into a lossless CST root node.
/// Returns an empty `{}` CST when the file does not exist or is whitespace-only.
pub fn read_jsonc_cst_strict(path: &Path) -> Result<CstRootNode, String> {
    if !path.exists() {
        return parse_jsonc_cst("{}\n");
    }
    let text = fs::read_to_string(path)
        .map_err(|e| format!("无法读取配置文件 {}：{}", path.display(), e))?;
    let root = parse_jsonc_cst(&text).map_err(|e| {
        format!(
            "配置文件 {} {}（已中止写入以防清空原配置）",
            path.display(),
            e
        )
    })?;
    if let Some(val) = root.value() {
        if val.as_object().is_none() {
            return Err(format!(
                "配置文件 {} 根节点不是 JSON 对象（已中止写入以防清空原配置）",
                path.display()
            ));
        }
    }
    Ok(root)
}

/// Convert a `serde_json::Value` into a `jsonc_parser::cst::CstInputValue`.
pub fn serde_to_cst_value(val: &Value) -> CstInputValue {
    match val {
        Value::Null => CstInputValue::Null,
        Value::Bool(b) => CstInputValue::Bool(*b),
        Value::Number(n) => CstInputValue::Number(n.to_string()),
        Value::String(s) => CstInputValue::String(s.clone()),
        Value::Array(arr) => CstInputValue::Array(arr.iter().map(serde_to_cst_value).collect()),
        Value::Object(map) => CstInputValue::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), serde_to_cst_value(v)))
                .collect(),
        ),
    }
}

/// Insert or update a property on a `CstObject` while preserving surrounding comments.
pub fn cst_set_prop(obj: &CstObject, key: &str, val: &Value) {
    let cst_val = serde_to_cst_value(val);
    if let Some(prop) = obj.get(key) {
        prop.set_value(cst_val);
    } else {
        obj.append(key, cst_val);
    }
}

/// Remove a property from a `CstObject` if present. Returns `true` if removed.
pub fn cst_remove_prop(obj: &CstObject, key: &str) -> bool {
    if let Some(prop) = obj.get(key) {
        prop.remove();
        true
    } else {
        false
    }
}

/// Serialize a `CstRootNode` ensuring a trailing newline.
pub fn cst_to_string_trailing_nl(root: &CstRootNode) -> String {
    let mut s = root.to_string();
    if !s.ends_with('\n') {
        s.push('\n');
    }
    s
}

pub fn str_field(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}

pub fn json_pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| "{}".to_string())
}
