use crate::model::ModelSpec;
use crate::paths::{backups_dir, expand_home};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static ATOMIC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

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
    let seq = ATOMIC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = real
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_else(|| "config".to_string());
    let tmp = real.with_file_name(format!(".{}.{}.{}.tmp", file_name, std::process::id(), seq));
    fs::write(&tmp, bytes)?;
    match fs::rename(&tmp, real) {
        Ok(()) => Ok(()),
        Err(_) => {
            // On Windows, rename fails if destination already exists; swap via backup file.
            let bak = real.with_file_name(format!(
                ".{}.{}.{}.swap",
                file_name,
                std::process::id(),
                seq
            ));
            let moved_old = real.exists() && fs::rename(real, &bak).is_ok();
            match fs::rename(&tmp, real) {
                Ok(()) => {
                    if moved_old {
                        let _ = fs::remove_file(&bak);
                    }
                    Ok(())
                }
                Err(e) => {
                    if moved_old {
                        let _ = fs::rename(&bak, real);
                    }
                    let res = fs::write(real, bytes);
                    let _ = fs::remove_file(&tmp);
                    res.map_err(|_| e)
                }
            }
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
    read_jsonc_strict(path).unwrap_or(json!({}))
}

/// Strictly parse a JSON/JSONC file for read-modify-write paths.
/// Returns `Ok(json!({}))` ONLY when the file does not exist or is whitespace-empty;
/// returns `Err` on I/O or syntax errors so callers never overwrite a user's config with `{}`.
pub fn read_jsonc_strict(path: &Path) -> Result<Value, String> {
    if !path.exists() {
        return Ok(json!({}));
    }
    let text = fs::read_to_string(path)
        .map_err(|e| format!("无法读取配置文件 {}：{}", path.display(), e))?;
    let stripped = strip_jsonc(&text);
    if stripped.trim().is_empty() {
        return Ok(json!({}));
    }
    let val = serde_json::from_str::<Value>(&stripped).map_err(|e| {
        format!(
            "配置文件 {} JSON 语法解析失败（已中止写入以防清空原配置）：{}",
            path.display(),
            e
        )
    })?;
    if !val.is_object() {
        return Err(format!(
            "配置文件 {} 根节点不是 JSON 对象（已中止写入以防清空原配置）",
            path.display()
        ));
    }
    Ok(val)
}

pub fn strip_jsonc(raw: &str) -> String {
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut no_comments = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut in_str = false;
    let mut escaped = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            no_comments.push(c);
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
            no_comments.push(c);
            i += 1;
        } else if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            if i < chars.len() {
                no_comments.push('\n');
                i += 1;
            }
        } else if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                if chars[i] == '\n' {
                    no_comments.push('\n');
                }
                i += 1;
            }
            if i + 1 < chars.len() {
                i += 2;
            } else {
                i = chars.len();
            }
        } else {
            no_comments.push(c);
            i += 1;
        }
    }

    // Second pass: strip trailing commas before `}` or `]` outside strings.
    let chars: Vec<char> = no_comments.chars().collect();
    let mut out = String::with_capacity(no_comments.len());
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
        } else if c == ',' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && (chars[j] == '}' || chars[j] == ']') {
                // Skip trailing comma.
                i += 1;
            } else {
                out.push(c);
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

pub fn extract_http_url(transport: &str) -> String {
    let lower = transport.to_ascii_lowercase();
    if let Some(idx) = lower.find("http://").or_else(|| lower.find("https://")) {
        transport[idx..].trim().to_string()
    } else {
        transport.trim().to_string()
    }
}

pub fn parse_shell_args(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut has_token = false;

    for c in input.chars() {
        if escaped {
            cur.push(c);
            escaped = false;
            has_token = true;
            continue;
        }
        if in_single {
            if c == '\'' {
                in_single = false;
            } else {
                cur.push(c);
            }
            has_token = true;
            continue;
        }
        if in_double {
            if c == '"' {
                in_double = false;
            } else if c == '\\' {
                escaped = true;
            } else {
                cur.push(c);
            }
            has_token = true;
            continue;
        }
        match c {
            '\\' => {
                escaped = true;
                has_token = true;
            }
            '\'' => {
                in_single = true;
                has_token = true;
            }
            '"' => {
                in_double = true;
                has_token = true;
            }
            c if c.is_whitespace() => {
                if has_token {
                    args.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            _ => {
                cur.push(c);
                has_token = true;
            }
        }
    }
    if has_token {
        args.push(cur);
    }
    args
}

pub fn is_remote_mcp_transport(transport: &str) -> bool {
    let lower = transport.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("sse ")
        || lower.starts_with("sse:")
}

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
            if opencode_format {
                out.insert(name, json!({"type": "remote", "url": url, "enabled": true}));
            } else {
                out.insert(name, json!({"type": "http", "url": url, "enabled": true}));
            }
        } else {
            let parts = parse_shell_args(&transport);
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
        out.push(json!({"name": name.trim(), "transport": transport, "enabled": enabled}));
    }
    out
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
    let mut root = read_jsonc_strict(&real)?;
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
