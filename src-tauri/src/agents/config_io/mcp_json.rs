//! MCP entries in JSON/JSONC config files.

use super::file::{
    atomic_write, backup_file_path, json_pretty, read_jsonc_strict, str_field, strip_jsonc,
};
use super::mcp::{m_env, m_headers, read_mcp_owned_names, write_mcp_owned_names};
use super::transport::{extract_http_url, is_remote_mcp_transport, parse_shell_args};
use crate::paths::expand_home;
use crate::util::write_atomic;
use serde_json::{json, Map, Value};
use std::fs;

pub fn mcp_json_map(servers: &[Value], opencode_format: bool) -> Value {
    let mut out = Map::new();
    for m in servers {
        let name = str_field(m, "name");
        let transport = str_field(m, "transport").trim().to_string();
        if name.is_empty() {
            continue;
        }
        if is_remote_mcp_transport(&transport) {
            let url = extract_http_url(&transport);
            // 远程服务的自定义请求头（DB headers 字段），非空时写入各 Agent 配置
            let headers = m_headers(m);
            if opencode_format {
                let mut entry = json!({"type": "remote", "url": url, "enabled": true});
                if let Value::Object(h) = &headers {
                    if !h.is_empty() {
                        entry["headers"] = headers;
                    }
                }
                out.insert(name, entry);
            } else {
                let mut entry = json!({"type": "http", "url": url, "enabled": true});
                if let Value::Object(h) = &headers {
                    if !h.is_empty() {
                        entry["headers"] = headers;
                    }
                }
                out.insert(name, entry);
            }
        } else {
            let parts = parse_shell_args(&transport);
            if parts.is_empty() {
                continue;
            }
            let env = m_env(m);
            if opencode_format {
                let mut entry = json!({"type": "local", "command": parts, "enabled": true});
                if let Value::Object(e) = &env {
                    if !e.is_empty() {
                        entry["environment"] = env;
                    }
                }
                out.insert(name, entry);
            } else {
                let mut entry = json!({"type": "stdio", "command": parts[0], "args": &parts[1..], "enabled": true});
                if let Value::Object(e) = &env {
                    if !e.is_empty() {
                        entry["env"] = env;
                    }
                }
                out.insert(name, entry);
            }
        }
    }
    Value::Object(out)
}

pub fn read_json_mcp(path_template: &str, key: &str) -> Vec<Value> {
    let real = expand_home(path_template);
    let text = match fs::read_to_string(&real) {
        Ok(t) => t,
        Err(_) => return vec![],
    };
    let root: Value = match serde_json::from_str(&strip_jsonc(&text)) {
        Ok(v) => v,
        Err(_) => return vec![],
    };
    let mut node = &root;
    for seg in key.split('.') {
        match node.get(seg) {
            Some(v) => node = v,
            None => return vec![],
        }
    }
    let mcp = match node.as_object() {
        Some(m) => m,
        None => return vec![],
    };
    let mut out = vec![];
    for (name, entry) in mcp {
        if !entry.is_object() {
            continue;
        }
        let mut url = str_field(entry, "url");
        if url.trim().is_empty() {
            url = str_field(entry, "serverUrl");
        }
        let transport = if !url.trim().is_empty() {
            url.trim().to_string()
        } else if let Some(arr) = entry.get("command").and_then(|v| v.as_array()) {
            arr.iter()
                .filter_map(|c| c.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            let cmd = str_field(entry, "command").trim().to_string();
            if cmd.is_empty() {
                continue;
            }
            let mut parts = vec![cmd];
            if let Some(args) = entry.get("args").and_then(|v| v.as_array()) {
                for a in args {
                    if let Some(t) = a.as_str() {
                        if !t.trim().is_empty() {
                            parts.push(t.trim().to_string());
                        }
                    }
                }
            }
            parts.join(" ")
        };
        let enabled = entry
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let mut env = Map::new();
        let env_obj = entry
            .get("env")
            .or_else(|| entry.get("environment"))
            .and_then(|v| v.as_object());
        if let Some(obj) = env_obj {
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    env.insert(k.to_string(), json!(s));
                }
            }
        }
        out.push(json!({
            "name": name.trim(),
            "transport": transport,
            "enabled": enabled,
            "env": Value::Object(env),
        }));
    }
    out
}

/// 在内存中将 MCP 服务器列表合并进指定 JSON 对象，不写盘（供写盘与预览共用，确保完全一致）。
/// 返回合并后的 JSON 值及本次由 ProviderDock 接管的服务器名称列表。
pub fn merge_json_mcp_into_value_preserving(
    agent_id: &str,
    path_template: &str,
    mut root: Value,
    key: &str,
    servers: &[Value],
    opencode_format: bool,
) -> (Value, Vec<String>) {
    // Walk (creating as needed) to the container object named by `key`.
    let mut segments = key.split('.');
    let last = segments.next_back().unwrap_or(key);
    let mut node = &mut root;
    for seg in segments {
        if !node[seg].is_object() {
            node[seg] = json!({});
        }
        node = &mut node[seg];
    }
    let mut merged: Map<String, Value> = node[last].as_object().cloned().unwrap_or_default();
    let fresh = mcp_json_map(servers, opencode_format);
    let fresh_map = fresh.as_object().cloned().unwrap_or_default();
    for name in read_mcp_owned_names(agent_id, path_template) {
        if !fresh_map.contains_key(&name) {
            merged.remove(&name);
        }
    }
    for (name, entry) in &fresh_map {
        merged.insert(name.clone(), entry.clone());
    }
    let owned: Vec<String> = fresh_map.keys().cloned().collect();
    node[last] = Value::Object(merged);
    (root, owned)
}

/// Merge MCP servers into a shared JSON config file while preserving all
/// foreign entries not owned by ProviderDock.
/// `key` may be a dotted path (`"mcp.servers"`); intermediate objects are
/// created as needed.
pub fn merge_json_mcp_and_write_preserving(
    agent_id: &str,
    path_template: &str,
    key: &str,
    servers: &[Value],
    opencode_format: bool,
) -> Result<(), String> {
    let real = expand_home(path_template);
    let root = read_jsonc_strict(&real)?;
    let (merged_root, owned) = merge_json_mcp_into_value_preserving(
        agent_id,
        path_template,
        root,
        key,
        servers,
        opencode_format,
    );
    let res = atomic_write(agent_id, path_template, &json_pretty(&merged_root));
    if res.is_ok() {
        write_mcp_owned_names(agent_id, path_template, &owned);
    }
    res
}

/// Remove only the MCP entries previously written by ProviderDock from a shared
/// JSON config file, leaving all newer user settings and foreign MCP entries intact.
pub fn remove_owned_mcp_entries(
    agent_id: &str,
    path_template: &str,
    key: &str,
) -> Result<(), String> {
    let owned = read_mcp_owned_names(agent_id, path_template);
    if owned.is_empty() {
        return Ok(());
    }
    let real = expand_home(path_template);
    if !real.exists() {
        write_mcp_owned_names(agent_id, path_template, &[]);
        return Ok(());
    }
    let mut root = read_jsonc_strict(&real)?;
    let mut segments = key.split('.');
    let last = segments.next_back().unwrap_or(key);
    let mut node = &mut root;
    for seg in segments {
        match node.get_mut(seg) {
            Some(next) if next.is_object() => node = next,
            _ => {
                write_mcp_owned_names(agent_id, path_template, &[]);
                return Ok(());
            }
        }
    }
    if let Some(map) = node.get_mut(last).and_then(|v| v.as_object_mut()) {
        let mut changed = false;
        for name in &owned {
            if map.remove(name).is_some() {
                changed = true;
            }
        }
        if changed {
            write_atomic(&real, json_pretty(&root).as_bytes())
                .map_err(|e| format!("还原 MCP 配置失败：{} ({})", real.display(), e))?;
        }
    }
    write_mcp_owned_names(agent_id, path_template, &[]);
    Ok(())
}

/// Create an agent-config backup (when none exists yet) with this app's MCP
/// entries stripped. MCP is synced independently of the proxy switch, so a
/// full-file snapshot taken on enable may contain servers the user removes
/// later; restoring that snapshot must not resurrect them.
pub fn ensure_mcp_free_backup(
    backup_key: &str,
    path: &std::path::Path,
    mcp_agent_id: &str,
    key: &str,
) {
    let bak = backup_file_path(backup_key, path);
    if bak.exists() || !path.exists() {
        return;
    }
    if let Some(parent) = bak.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let owned = read_mcp_owned_names(mcp_agent_id, &path.to_string_lossy());
    let mut root = match read_jsonc_strict(path) {
        Ok(root) if !owned.is_empty() => root,
        // Nothing to strip (or unparsable config): preserve the file verbatim.
        _ => {
            let _ = fs::copy(path, &bak);
            return;
        }
    };
    let mut segments: Vec<&str> = key.split('.').collect();
    let last = segments.pop().unwrap_or(key);
    let mut node = &mut root;
    for seg in segments {
        match node.get_mut(seg) {
            Some(next) if next.is_object() => node = next,
            _ => {
                let _ = fs::copy(path, &bak);
                return;
            }
        }
    }
    if let Some(map) = node.get_mut(last).and_then(|v| v.as_object_mut()) {
        for name in &owned {
            map.remove(name);
        }
    }
    let _ = fs::write(&bak, json_pretty(&root));
}
