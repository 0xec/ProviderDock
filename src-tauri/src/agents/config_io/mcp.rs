//! Shared MCP helpers and the ProviderDock ownership manifest.

use super::file::json_pretty;
use crate::paths::{backups_dir, expand_home};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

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

/// Records which MCP server names a sync wrote, so a later sync can remove the
/// entries it owns without touching entries written by another tool. Keyed by
/// agent id AND config file name: writers sharing one agent id may target
/// different files (claude-desktop main config vs the Claude-3p config), and a
/// single manifest per agent would make each writer evict the other's entries.
fn mcp_owned_manifest_path(agent_id: &str, path_template: &str) -> PathBuf {
    let file_name = Path::new(&expand_home(path_template))
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_else(|| path_template.to_string());
    backups_dir()
        .join(agent_id)
        .join(format!("{file_name}.mcp_owned.json"))
}

pub(super) fn read_mcp_owned_names(agent_id: &str, path_template: &str) -> Vec<String> {
    let text = match fs::read_to_string(mcp_owned_manifest_path(agent_id, path_template)) {
        Ok(t) => t,
        Err(_) => return vec![],
    };
    serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| {
            v.as_array().map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(|s| s.to_string()))
                    .collect()
            })
        })
        .unwrap_or_default()
}

pub(super) fn write_mcp_owned_names(agent_id: &str, path_template: &str, names: &[String]) {
    let path = mcp_owned_manifest_path(agent_id, path_template);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, json_pretty(&json!(names)));
}
