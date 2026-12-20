//! Shared MCP helpers and the ProviderDock ownership manifest.

use super::file::json_pretty;
use crate::paths::{backups_dir, expand_home};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

/// 从 DB 记录中取出自定义请求头，转为 {"KEY": "VALUE"} 对象；空或非法时返回空对象。
pub fn m_headers(m: &Value) -> Value {
    let mut out = Map::new();
    if let Some(obj) = m.get("headers").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            let k = k.trim();
            if k.is_empty() {
                continue;
            }
            out.insert(k.to_string(), v.clone());
        }
    }
    Value::Object(out)
}

/// 从 DB 记录中取出本地命令的环境变量，转为 {"KEY": "VALUE"} 对象；空或非法时返回空对象。
pub fn m_env(m: &Value) -> Value {
    let mut out = Map::new();
    if let Some(obj) = m.get("env").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            let k = k.trim();
            if k.is_empty() {
                continue;
            }
            out.insert(k.to_string(), json!(v.as_str().unwrap_or("")));
        }
    }
    Value::Object(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OwnedMcpEntry {
    pub name: String,
    pub fingerprint: Option<String>,
}

/// Normalize a config file path (canonicalizing the longest existing ancestor)
/// so symlinks/relative segments map to a single stable manifest key.
pub(crate) fn normalize_manifest_target_path(path_template: &str) -> PathBuf {
    let raw = expand_home(path_template);
    if let Ok(canon) = fs::canonicalize(&raw) {
        return canon;
    }
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut cur = raw.as_path();
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            suffix.push(name.to_os_string());
        }
        if parent.as_os_str().is_empty() {
            break;
        }
        if let Ok(mut canon_parent) = fs::canonicalize(parent) {
            for seg in suffix.into_iter().rev() {
                canon_parent.push(seg);
            }
            return canon_parent;
        }
        cur = parent;
    }
    // Lexical cleanup if no existing ancestor could be canonicalized.
    let mut out = PathBuf::new();
    for comp in raw.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn manifest_key_string(norm: &Path) -> String {
    let raw = norm.to_string_lossy().to_string();
    #[cfg(windows)]
    {
        let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
        stripped.replace('/', "\\").to_ascii_lowercase()
    }
    #[cfg(not(windows))]
    {
        raw
    }
}

fn path_hash_hex16(norm: &Path) -> String {
    let key = manifest_key_string(norm);
    let digest = Sha256::digest(key.as_bytes());
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        hex.push_str(&format!("{:02x}", byte));
    }
    hex
}

fn manifest_file_name(norm: &Path, path_template: &str) -> String {
    norm.file_name()
        .map(|f| f.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            Path::new(path_template)
                .file_name()
                .map(|f| f.to_string_lossy().to_string())
                .unwrap_or_else(|| "config".to_string())
        })
}

/// Records which MCP server entries a sync wrote, isolated by normalized full
/// target path hash so same-basename files (e.g. Claude Desktop 1p vs 3p)
/// never collide.
pub(crate) fn mcp_owned_manifest_path(agent_id: &str, path_template: &str) -> PathBuf {
    let norm = normalize_manifest_target_path(path_template);
    let file_name = manifest_file_name(&norm, path_template);
    let hash16 = path_hash_hex16(&norm);
    backups_dir()
        .join(agent_id)
        .join(format!("{file_name}.{hash16}.mcp_owned.json"))
}

fn legacy_mcp_owned_manifest_path(agent_id: &str, path_template: &str) -> PathBuf {
    let norm = normalize_manifest_target_path(path_template);
    let file_name = manifest_file_name(&norm, path_template);
    backups_dir()
        .join(agent_id)
        .join(format!("{file_name}.mcp_owned.json"))
}

pub(crate) fn json_entry_fingerprint(entry: &Value) -> String {
    let bytes = serde_json::to_vec(entry).unwrap_or_default();
    let digest = Sha256::digest(&bytes);
    let mut hex = String::with_capacity(64);
    for byte in &digest {
        hex.push_str(&format!("{:02x}", byte));
    }
    hex
}

fn parse_v2_manifest(text: &str) -> Option<Vec<OwnedMcpEntry>> {
    let val: Value = serde_json::from_str(text).ok()?;
    if let Some(entries_obj) = val.get("entries").and_then(|v| v.as_object()) {
        let mut out = Vec::with_capacity(entries_obj.len());
        for (name, fp_val) in entries_obj {
            out.push(OwnedMcpEntry {
                name: name.clone(),
                fingerprint: fp_val.as_str().map(ToString::to_string),
            });
        }
        return Some(out);
    }
    if let Some(arr) = val.as_array() {
        return Some(
            arr.iter()
                .filter_map(|x| {
                    x.as_str().map(|s| OwnedMcpEntry {
                        name: s.to_string(),
                        fingerprint: None,
                    })
                })
                .collect(),
        );
    }
    None
}

fn can_safely_migrate_legacy_manifest(
    agent_id: &str,
    target_norm: &Path,
    legacy_path: &Path,
) -> bool {
    if agent_id != "claude-desktop" {
        return true;
    }
    let p1 = crate::agents::claude_desktop::claude_desktop_config_path_for(false);
    let p3 = crate::agents::claude_desktop::claude_desktop_config_path_for(true);
    let existing: Vec<PathBuf> = [p1, p3]
        .into_iter()
        .filter(|p| p.is_file())
        .map(|p| normalize_manifest_target_path(&p.to_string_lossy()))
        .collect();
    if existing.len() == 1 && manifest_key_string(&existing[0]) == manifest_key_string(target_norm)
    {
        return true;
    }
    crate::logger::warn(
        "mcp.manifest",
        &format!(
            "无法唯一确认旧托管清单 {} 的归属目标（1p/3p 路径冲突或缺失），保留旧清单不自动删除",
            legacy_path.display()
        ),
    );
    false
}

pub(crate) fn read_mcp_owned_entries(agent_id: &str, path_template: &str) -> Vec<OwnedMcpEntry> {
    let new_path = mcp_owned_manifest_path(agent_id, path_template);
    if let Ok(text) = fs::read_to_string(&new_path) {
        return parse_v2_manifest(&text).unwrap_or_default();
    }

    let legacy_path = legacy_mcp_owned_manifest_path(agent_id, path_template);
    let Ok(legacy_text) = fs::read_to_string(&legacy_path) else {
        return vec![];
    };
    let Some(entries) = parse_v2_manifest(&legacy_text) else {
        return vec![];
    };
    let target_norm = normalize_manifest_target_path(path_template);
    if !can_safely_migrate_legacy_manifest(agent_id, &target_norm, &legacy_path) {
        return vec![];
    }

    write_mcp_owned_entries(agent_id, path_template, &entries);
    if new_path.is_file() {
        let _ = fs::remove_file(&legacy_path);
    }
    entries
}

pub(crate) fn write_mcp_owned_entries(
    agent_id: &str,
    path_template: &str,
    entries: &[OwnedMcpEntry],
) {
    let norm = normalize_manifest_target_path(path_template);
    let path = mcp_owned_manifest_path(agent_id, path_template);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut map: BTreeMap<String, Value> = BTreeMap::new();
    for entry in entries {
        let fp = match &entry.fingerprint {
            Some(s) => json!(s),
            None => Value::Null,
        };
        map.insert(entry.name.clone(), fp);
    }
    let payload = json!({
        "version": 2,
        "targetPath": norm.display().to_string(),
        "entries": map,
    });
    let _ = crate::util::write_atomic(&path, json_pretty(&payload).as_bytes());
}

pub(super) fn read_mcp_owned_names(agent_id: &str, path_template: &str) -> Vec<String> {
    read_mcp_owned_entries(agent_id, path_template)
        .into_iter()
        .map(|e| e.name)
        .collect()
}

pub(super) fn write_mcp_owned_names(agent_id: &str, path_template: &str, names: &[String]) {
    let entries: Vec<OwnedMcpEntry> = names
        .iter()
        .map(|name| OwnedMcpEntry {
            name: name.clone(),
            fingerprint: None,
        })
        .collect();
    write_mcp_owned_entries(agent_id, path_template, &entries);
}
