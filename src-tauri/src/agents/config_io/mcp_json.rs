//! MCP entries in JSON/JSONC config files.

use super::file::{
    backup_file_path, cst_remove_prop, cst_set_prop, cst_to_string_trailing_nl,
    read_jsonc_cst_strict, read_jsonc_strict, str_field,
};
use super::mcp::{
    json_entry_fingerprint, m_env, m_headers, read_mcp_owned_entries, write_mcp_owned_entries,
    OwnedMcpEntry,
};
use super::transport::{extract_http_url, is_remote_mcp_transport, parse_shell_args};
use crate::agents::mcp_bridge_config::{
    inspect_bridge_json_entry, render_bridge_entry, BridgeScanResult,
};
use crate::paths::expand_home;
use jsonc_parser::cst::{CstObject, CstRootNode};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonMcpFormat {
    Standard,
    OpenCode,
    ClaudeDesktopStdio,
    /// Qwen：HTTP 用 `httpUrl`，SSE 用 `url`，stdio 用 `command` / `args`。
    Qwen,
    /// ZCode CLI：`type` 为 `stdio` / `http` / `sse`，远程传输带 `url`。
    Zcode,
}

fn should_remove_owned_entry(owned: &OwnedMcpEntry, current: Option<&Value>) -> bool {
    match (&owned.fingerprint, current) {
        (Some(expected), Some(cur)) => json_entry_fingerprint(cur) == *expected,
        (Some(_), None) => false,
        (None, Some(_)) => true,
        (None, None) => false,
    }
}

pub fn render_json_mcp_map(
    servers: &[Value],
    format: JsonMcpFormat,
    bridge_exe: Option<&Path>,
) -> Result<Value, String> {
    let mut out = Map::new();
    for m in servers {
        let name = str_field(m, "name");
        let transport = str_field(m, "transport").trim().to_string();
        if name.is_empty() {
            continue;
        }
        if is_remote_mcp_transport(&transport) {
            match format {
                JsonMcpFormat::ClaudeDesktopStdio => {
                    let exe = bridge_exe.ok_or_else(|| {
                        "同步 Claude Desktop 远程 MCP 时缺少 mcp-bridge 可执行文件路径".to_string()
                    })?;
                    let rendered = render_bridge_entry(
                        exe,
                        &transport,
                        m.get("headers").unwrap_or(&Value::Null),
                    )?;
                    let mut entry = json!({
                        "command": rendered.command,
                        "args": rendered.args,
                    });
                    if !rendered.env.is_empty() {
                        entry["env"] = json!(rendered.env);
                    }
                    out.insert(name, entry);
                }
                JsonMcpFormat::OpenCode => {
                    let url = extract_http_url(&transport);
                    let headers = m_headers(m);
                    let mut entry = json!({"type": "remote", "url": url, "enabled": true});
                    if let Value::Object(h) = &headers {
                        if !h.is_empty() {
                            entry["headers"] = headers;
                        }
                    }
                    out.insert(name, entry);
                }
                JsonMcpFormat::Standard => {
                    let url = extract_http_url(&transport);
                    let headers = m_headers(m);
                    let kind = if is_sse_transport(&transport) {
                        "sse"
                    } else {
                        "http"
                    };
                    let mut entry = json!({"type": kind, "url": url, "enabled": true});
                    if let Value::Object(h) = &headers {
                        if !h.is_empty() {
                            entry["headers"] = headers;
                        }
                    }
                    out.insert(name, entry);
                }
                JsonMcpFormat::Qwen => {
                    let url = extract_http_url(&transport);
                    let headers = m_headers(m);
                    let sse = is_sse_transport(&transport);
                    let mut entry = if sse {
                        json!({ "url": url })
                    } else {
                        json!({ "httpUrl": url })
                    };
                    if let Value::Object(h) = &headers {
                        if !h.is_empty() {
                            entry["headers"] = headers;
                        }
                    }
                    out.insert(name, entry);
                }
                JsonMcpFormat::Zcode => {
                    let url = extract_http_url(&transport);
                    let headers = m_headers(m);
                    let kind = if is_sse_transport(&transport) {
                        "sse"
                    } else {
                        "http"
                    };
                    let mut entry = json!({"type": kind, "url": url, "enabled": true});
                    if let Value::Object(h) = &headers {
                        if !h.is_empty() {
                            entry["headers"] = headers;
                        }
                    }
                    out.insert(name, entry);
                }
            }
        } else {
            let parts = parse_shell_args(&transport);
            if parts.is_empty() {
                continue;
            }
            let env = m_env(m);
            match format {
                JsonMcpFormat::ClaudeDesktopStdio => {
                    let mut entry = json!({
                        "command": parts[0],
                        "args": &parts[1..],
                    });
                    if let Value::Object(e) = &env {
                        if !e.is_empty() {
                            entry["env"] = env;
                        }
                    }
                    out.insert(name, entry);
                }
                JsonMcpFormat::OpenCode => {
                    let mut entry = json!({"type": "local", "command": parts, "enabled": true});
                    if let Value::Object(e) = &env {
                        if !e.is_empty() {
                            entry["environment"] = env;
                        }
                    }
                    out.insert(name, entry);
                }
                JsonMcpFormat::Standard | JsonMcpFormat::Zcode => {
                    let mut entry = json!({
                        "type": "stdio",
                        "command": parts[0],
                        "args": &parts[1..],
                        "enabled": true,
                    });
                    if let Value::Object(e) = &env {
                        if !e.is_empty() {
                            entry["env"] = env;
                        }
                    }
                    out.insert(name, entry);
                }
                JsonMcpFormat::Qwen => {
                    let mut entry = json!({
                        "command": parts[0],
                        "args": &parts[1..],
                    });
                    if let Value::Object(e) = &env {
                        if !e.is_empty() {
                            entry["env"] = env;
                        }
                    }
                    out.insert(name, entry);
                }
            }
        }
    }
    Ok(Value::Object(out))
}

fn is_sse_transport(transport: &str) -> bool {
    let lower = transport.trim().to_ascii_lowercase();
    lower.starts_with("sse ") || lower.starts_with("sse:")
}

pub fn read_json_mcp(path_template: &str, key: &str) -> Vec<Value> {
    let real = expand_home(path_template);
    if !real.exists() {
        return vec![];
    }
    let root = match read_jsonc_strict(&real) {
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
        let enabled = entry
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        match inspect_bridge_json_entry(entry) {
            BridgeScanResult::Supported {
                transport, headers, ..
            } => {
                out.push(json!({
                    "name": name.trim(),
                    "transport": transport,
                    "enabled": enabled,
                    "env": json!({}),
                    "headers": Value::Object(headers),
                }));
                continue;
            }
            BridgeScanResult::UnsupportedOrInvalid(reason) => {
                crate::logger::warn(
                    "mcp.scan",
                    &format!(
                        "跳过无效的 ProviderDock 桥接 MCP「{}」: {}",
                        name.trim(),
                        reason
                    ),
                );
                continue;
            }
            BridgeScanResult::NotBridge => {}
        }

        let mut url = str_field(entry, "url");
        if url.trim().is_empty() {
            url = str_field(entry, "serverUrl");
        }
        if url.trim().is_empty() {
            url = str_field(entry, "httpUrl");
        }
        let is_remote = !url.trim().is_empty();
        let transport = if is_remote {
            let trimmed_url = url.trim();
            let is_sse = entry
                .get("type")
                .and_then(|v| v.as_str())
                .is_some_and(|t| t.eq_ignore_ascii_case("sse"));
            if is_sse
                && !trimmed_url.to_ascii_lowercase().starts_with("sse ")
                && !trimmed_url.to_ascii_lowercase().starts_with("sse:")
            {
                format!("sse {trimmed_url}")
            } else {
                trimmed_url.to_string()
            }
        } else if let Some(arr) = entry.get("command").and_then(|v| v.as_array()) {
            let parts: Vec<String> = arr
                .iter()
                .filter_map(|c| c.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect();
            super::transport::join_shell_args(&parts)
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
            super::transport::join_shell_args(&parts)
        };

        let mut env = Map::new();
        if !is_remote {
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
        }

        let mut headers = Map::new();
        if is_remote {
            if let Some(obj) = entry.get("headers").and_then(|v| v.as_object()) {
                for (k, v) in obj {
                    if let Some(s) = v.as_str() {
                        headers.insert(k.to_string(), json!(s));
                    }
                }
            }
        }

        out.push(json!({
            "name": name.trim(),
            "transport": transport,
            "enabled": enabled,
            "env": Value::Object(env),
            "headers": Value::Object(headers),
        }));
    }
    out
}

/// Navigate to an existing nested `CstObject` along a dotted key path.
fn find_cst_object(root: &CstRootNode, key: &str) -> Option<CstObject> {
    let mut obj = root.object_value()?;
    for seg in key.split('.') {
        obj = obj.object_value(seg)?;
    }
    Some(obj)
}

/// Navigate to (creating intermediate objects if needed) a nested `CstObject` along a dotted key path.
/// Fails instead of overwriting an existing non-object value at the root or any segment.
fn ensure_cst_object(root: &CstRootNode, key: &str) -> Result<CstObject, String> {
    let mut obj = root
        .object_value_or_create()
        .ok_or_else(|| "配置根节点不是对象，已中止写入 MCP".to_string())?;
    let mut path = String::new();
    for seg in key.split('.') {
        if !path.is_empty() {
            path.push('.');
        }
        path.push_str(seg);
        obj = obj.object_value_or_create(seg).ok_or_else(|| {
            format!("配置中的 {} 不是对象，已中止写入 MCP", path)
        })?;
    }
    Ok(obj)
}

/// 在内存中将 MCP 服务器列表合并进指定 JSONC CST 根节点（保留用户注释与格式），不写盘。
/// 返回本次由 ProviderDock 接管的服务器条目与指纹列表。
pub(crate) fn merge_json_mcp_into_cst_preserving(
    agent_id: &str,
    path_template: &str,
    root: &CstRootNode,
    key: &str,
    servers: &[Value],
    format: JsonMcpFormat,
    bridge_exe: Option<&Path>,
) -> Result<Vec<OwnedMcpEntry>, String> {
    let fresh = render_json_mcp_map(servers, format, bridge_exe)?;
    let fresh_map = fresh.as_object().cloned().unwrap_or_default();

    let target_obj = ensure_cst_object(root, key)?;
    for owned in read_mcp_owned_entries(agent_id, path_template) {
        if !fresh_map.contains_key(&owned.name) {
            let current = target_obj
                .get(&owned.name)
                .and_then(|p| p.value())
                .and_then(|v| v.to_serde_value());
            if should_remove_owned_entry(&owned, current.as_ref()) {
                cst_remove_prop(&target_obj, &owned.name);
            }
        }
    }
    let mut owned_entries = Vec::with_capacity(fresh_map.len());
    for (name, entry) in &fresh_map {
        owned_entries.push(OwnedMcpEntry {
            name: name.clone(),
            fingerprint: Some(json_entry_fingerprint(entry)),
        });
        cst_set_prop(&target_obj, name, entry);
    }
    Ok(owned_entries)
}

/// Merge MCP servers into a shared JSON/JSONC config file while preserving all
/// foreign entries, comments, and formatting not owned by ProviderDock.
/// `key` may be a dotted path (`"mcp.servers"`); intermediate objects are
/// created as needed.
pub fn merge_json_mcp_and_write_preserving(
    agent_id: &str,
    path_template: &str,
    key: &str,
    servers: &[Value],
    format: JsonMcpFormat,
    bridge_exe: Option<&Path>,
) -> Result<(), String> {
    let real = expand_home(path_template);
    let root = read_jsonc_cst_strict(&real)?;
    let owned = merge_json_mcp_into_cst_preserving(
        agent_id,
        path_template,
        &root,
        key,
        servers,
        format,
        bridge_exe,
    )?;
    let real = expand_home(path_template);
    let res = crate::util::write_atomic_mode_0600(&real, cst_to_string_trailing_nl(&root).as_bytes())
        .map_err(|e| format!("原子写入失败：{} ({})", real.display(), e));
    let _ = agent_id;
    if res.is_ok() {
        write_mcp_owned_entries(agent_id, path_template, &owned);
    }
    res
}

/// Remove only the MCP entries previously written by ProviderDock whose
/// fingerprints still match, leaving user-modified entries, foreign entries, and comments intact.
pub fn remove_owned_mcp_entries(
    agent_id: &str,
    path_template: &str,
    key: &str,
) -> Result<(), String> {
    let owned = read_mcp_owned_entries(agent_id, path_template);
    if owned.is_empty() {
        return Ok(());
    }
    let real = expand_home(path_template);
    if !real.exists() {
        write_mcp_owned_entries(agent_id, path_template, &[]);
        return Ok(());
    }
    let root = read_jsonc_cst_strict(&real)?;
    if let Some(target_obj) = find_cst_object(&root, key) {
        let mut changed = false;
        for entry in &owned {
            let current = target_obj
                .get(&entry.name)
                .and_then(|p| p.value())
                .and_then(|v| v.to_serde_value());
            if should_remove_owned_entry(entry, current.as_ref())
                && cst_remove_prop(&target_obj, &entry.name)
            {
                changed = true;
            }
        }
        if changed {
            crate::util::write_atomic_mode_0600(&real, cst_to_string_trailing_nl(&root).as_bytes())
                .map_err(|e| format!("还原 MCP 配置失败：{} ({})", real.display(), e))?;
        }
    }
    write_mcp_owned_entries(agent_id, path_template, &[]);
    Ok(())
}

/// Create an agent-config backup (when none exists yet) with this app's MCP
/// entries stripped (only where fingerprints still match), preserving comments.
pub fn ensure_mcp_free_backup(
    backup_key: &str,
    path: &std::path::Path,
    mcp_agent_id: &str,
    key: &str,
) {
    let bak = backup_file_path(backup_key, path);
    let absent = bak.with_extension("absent");
    if bak.exists() || absent.exists() {
        return;
    }
    if !path.exists() {
        if let Some(parent) = absent.parent() {
            let _ = crate::util::ensure_private_dir(parent);
        }
        let _ = crate::util::write_atomic_private(&absent, b"");
        return;
    }
    if let Some(parent) = bak.parent() {
        let _ = crate::util::ensure_private_dir(parent);
    }
    let owned = read_mcp_owned_entries(mcp_agent_id, &path.to_string_lossy());
    let root = match read_jsonc_cst_strict(path) {
        Ok(root) if !owned.is_empty() => root,
        // Nothing to strip (or unparsable config): preserve the file verbatim.
        _ => {
            if let Ok(bytes) = fs::read(path) {
                let _ = crate::util::write_atomic_private(&bak, &bytes);
            }
            return;
        }
    };
    let Some(target_obj) = find_cst_object(&root, key) else {
        if let Ok(bytes) = fs::read(path) {
            let _ = crate::util::write_atomic_private(&bak, &bytes);
        }
        return;
    };
    for entry in &owned {
        let current = target_obj
            .get(&entry.name)
            .and_then(|p| p.value())
            .and_then(|v| v.to_serde_value());
        if should_remove_owned_entry(entry, current.as_ref()) {
            cst_remove_prop(&target_obj, &entry.name);
        }
    }
    let _ = crate::util::write_atomic_private(&bak, cst_to_string_trailing_nl(&root).as_bytes());
}
