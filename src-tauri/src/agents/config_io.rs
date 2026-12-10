use crate::model::ModelSpec;
use crate::paths::{backups_dir, expand_home};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub fn backup_file_path(agent_id: &str, real: &Path) -> PathBuf {
    let name = real
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_default();
    backups_dir().join(agent_id).join(format!("{}.orig", name))
}

pub fn ensure_backup(agent_id: &str, real: &Path) {
    if !real.exists() {
        return;
    }
    let bak = backup_file_path(agent_id, real);
    if bak.exists() {
        return;
    }
    if let Some(parent) = bak.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::copy(real, &bak);
}

pub fn write_atomic(real: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = real.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = real.with_extension(format!(
        "{}.tmp",
        real.extension()
            .map(|e| e.to_string_lossy().to_string())
            .unwrap_or_default()
    ));
    fs::write(&tmp, bytes)?;
    match fs::rename(&tmp, real) {
        Ok(()) => Ok(()),
        Err(_) => {
            fs::write(real, bytes)?;
            let _ = fs::remove_file(&tmp);
            Ok(())
        }
    }
}

pub fn atomic_write(agent_id: &str, path_template: &str, content: &str) -> Result<(), String> {
    let real = expand_home(path_template);
    ensure_backup(agent_id, &real);
    write_atomic(&real, content.as_bytes())
        .map_err(|e| format!("原子写入失败：{} ({})", real.display(), e))
}

pub fn atomic_replace(path: &Path, content: &str) -> Result<(), String> {
    write_atomic(path, content.as_bytes())
        .map_err(|e| format!("原子写入失败：{} ({})", path.display(), e))
}

pub fn restore_backup(agent_id: &str, path_template: &str) -> Result<(), String> {
    let real = expand_home(path_template);
    let bak = backup_file_path(agent_id, &real);
    if !bak.exists() {
        return Ok(());
    }
    let bytes = fs::read(&bak).map_err(|e| format!("无法读取备份：{} ({})", bak.display(), e))?;
    write_atomic(&real, &bytes).map_err(|e| format!("还原提交失败：{} ({})", real.display(), e))
}

pub fn restore_backup_if_exists(agent_id: &str, path_template: &str) -> Result<(), String> {
    let real = expand_home(path_template);
    if !backup_file_path(agent_id, &real).exists() {
        return Ok(());
    }
    restore_backup(agent_id, path_template)
}

pub fn read_jsonc(path: &Path) -> Value {
    match fs::read_to_string(path) {
        Ok(text) => {
            let stripped = strip_jsonc(&text);
            serde_json::from_str(&stripped).unwrap_or(json!({}))
        }
        Err(_) => json!({}),
    }
}

pub fn strip_jsonc(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut in_str = false;
    let mut escaped = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
        } else if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
        } else if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            if i < chars.len() {
                out.push('\n');
                i += 1;
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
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

pub fn model_spec_to_opencode(spec: Option<&ModelSpec>, fallback_name: &str) -> Value {
    let mut obj = Map::new();
    obj.insert("name".into(), json!(fallback_name));
    if let Some(spec) = spec {
        obj.insert(
            "limit".into(),
            json!({
                "context": spec.context_limit_k * 1000,
                "output": spec.max_output_tokens_k * 1000,
            }),
        );
        let mut inputs: Vec<String> = spec.input_modalities.clone();
        if inputs.is_empty() {
            inputs.push("text".into());
        }
        let mut caps = Map::new();
        caps.insert("tools".into(), json!(true));
        caps.insert("input".into(), json!(inputs));
        caps.insert("output".into(), json!(["text"]));
        if !spec.reasoning_levels.is_empty() {
            caps.insert(
                "reasoning".into(),
                json!({
                    "supported": true,
                    "toggle": true,
                    "effort": spec.reasoning_levels,
                }),
            );
        }
        obj.insert("capabilities".into(), Value::Object(caps));
    }
    Value::Object(obj)
}

pub fn mcp_json_map(servers: &[Value], opencode_format: bool) -> Value {
    let mut out = Map::new();
    for m in servers {
        let name = str_field(m, "name");
        let transport = str_field(m, "transport").trim().to_string();
        if name.is_empty() {
            continue;
        }
        let lower = transport.to_lowercase();
        if lower.starts_with("sse") || lower.starts_with("http") {
            let url = match transport.find("http") {
                Some(idx) => transport[idx..].trim().to_string(),
                None => transport.trim().to_string(),
            };
            if opencode_format {
                out.insert(name, json!({"type": "remote", "url": url, "enabled": true}));
            } else {
                out.insert(name, json!({"type": "http", "url": url, "enabled": true}));
            }
        } else {
            let parts: Vec<&str> = transport.split_whitespace().collect();
            if parts.is_empty() {
                continue;
            }
            if opencode_format {
                out.insert(
                    name,
                    json!({"type": "local", "command": parts, "enabled": true}),
                );
            } else {
                out.insert(
                    name,
                    json!({"type": "stdio", "command": parts[0], "args": &parts[1..], "enabled": true}),
                );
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
    let mcp = match root.get(key).and_then(|v| v.as_object()) {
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
        out.push(json!({"name": name.trim(), "transport": transport, "enabled": enabled}));
    }
    out
}

pub fn merge_json_mcp_and_write(
    agent_id: &str,
    path_template: &str,
    key: &str,
    servers: &[Value],
    opencode_format: bool,
) -> Result<(), String> {
    let real = expand_home(path_template);
    let mut root = if real.exists() {
        let text = fs::read_to_string(&real).unwrap_or_default();
        serde_json::from_str::<Value>(&strip_jsonc(&text)).unwrap_or(json!({}))
    } else {
        json!({})
    };
    if !root.is_object() {
        root = json!({});
    }
    root[key] = mcp_json_map(servers, opencode_format);
    atomic_write(agent_id, path_template, &json_pretty(&root))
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

fn read_mcp_owned_names(agent_id: &str, path_template: &str) -> Vec<String> {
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

fn write_mcp_owned_names(agent_id: &str, path_template: &str, names: &[String]) {
    let path = mcp_owned_manifest_path(agent_id, path_template);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::write(path, json_pretty(&json!(names)));
}

/// Like [`merge_json_mcp_and_write`], but for a config file that other writers
/// (e.g. the Antigravity app's own MCP settings UI) also edit: only servers this
/// agent previously owned are added/removed, all foreign entries are kept.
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
    let mut root = if real.exists() {
        let text = fs::read_to_string(&real).unwrap_or_default();
        serde_json::from_str::<Value>(&strip_jsonc(&text)).unwrap_or(json!({}))
    } else {
        json!({})
    };
    if !root.is_object() {
        root = json!({});
    }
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
    let mut merged: Map<String, Value> = node[last]
        .as_object()
        .cloned()
        .unwrap_or_default();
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
    let res = atomic_write(agent_id, path_template, &json_pretty(&root));
    if res.is_ok() {
        write_mcp_owned_names(agent_id, path_template, &owned);
    }
    res
}
