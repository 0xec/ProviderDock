use crate::model::ModelSpec;
use crate::paths::{backups_dir, expand_home};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, Item, Table};

pub use crate::util::write_atomic;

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

const OPENCODE_INPUT_MODALITIES: &[&str] = &["text", "image", "audio", "video", "pdf"];
const OPENCODE_REASONING_EFFORTS: &[&str] =
    &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// 将单条原始输入模态或 MIME 类型映射为标准模态名称。
pub(crate) fn canonical_input_modality(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower == "text" || lower.starts_with("text/") {
        Some("text")
    } else if lower == "image" || lower.starts_with("image/") {
        Some("image")
    } else if lower == "audio" || lower.starts_with("audio/") {
        Some("audio")
    } else if lower == "video" || lower.starts_with("video/") {
        Some("video")
    } else if lower == "pdf" || lower == "application/pdf" {
        Some("pdf")
    } else {
        None
    }
}

/// 将输入模态规范化为 OpenCode V2 支持的值（含 MIME 类型到标准模态的转换），
/// 并按官方顺序去重保序（默认至少包含 `"text"`）。
pub(crate) fn normalize_input_modalities(raw: &[String]) -> Vec<String> {
    let canonical: Vec<&'static str> = raw
        .iter()
        .filter_map(|s| canonical_input_modality(s))
        .collect();
    let mut out = Vec::new();
    for &known in OPENCODE_INPUT_MODALITIES {
        if canonical.contains(&known) {
            out.push(known.to_string());
        }
    }
    if out.is_empty() {
        out.push("text".to_string());
    }
    out
}

/// 将思考强度档位规范化为标准顺序并去重，过滤非法值。
pub(crate) fn normalize_reasoning_levels(raw: &[String]) -> Vec<String> {
    let lower: Vec<String> = raw
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let mut out = Vec::new();
    for &known in OPENCODE_REASONING_EFFORTS {
        if lower.iter().any(|s| s == known) {
            out.push(known.to_string());
        }
    }
    out
}

/// Convert a ModelSpec into OpenCode's model config entry (`Config.Model`).
/// OpenCode V2 defaults omitted `capabilities.input` to `["text", "image"]`,
/// so `capabilities` is always emitted explicitly (defaulting to `["text"]`
/// and `reasoning.supported = false` when no spec is available).
pub fn model_spec_to_opencode(spec: Option<&ModelSpec>, fallback_name: &str) -> Value {
    let mut obj = Map::new();
    obj.insert("name".into(), json!(fallback_name));
    let (inputs, levels) = match spec {
        Some(spec) => {
            obj.insert(
                "limit".into(),
                json!({
                    "context": spec.context_limit_k * 1000,
                    "output": spec.max_output_tokens_k * 1000,
                }),
            );
            (
                normalize_input_modalities(&spec.input_modalities),
                normalize_reasoning_levels(&spec.reasoning_levels),
            )
        }
        None => (vec!["text".to_string()], Vec::new()),
    };

    let mut caps = Map::new();
    caps.insert("tools".into(), json!(true));
    caps.insert("input".into(), json!(inputs));
    caps.insert("output".into(), json!(["text"]));
    if levels.is_empty() {
        caps.insert("reasoning".into(), json!({ "supported": false }));
    } else {
        let has_toggle = levels.iter().any(|r| r == "none");
        let efforts: Vec<String> = levels.into_iter().filter(|r| r != "none").collect();
        let mut reasoning = Map::new();
        reasoning.insert("supported".into(), json!(true));
        if has_toggle {
            reasoning.insert("toggle".into(), json!(true));
        }
        if !efforts.is_empty() {
            reasoning.insert("effort".into(), json!(efforts));
        }
        caps.insert("reasoning".into(), Value::Object(reasoning));
    }
    obj.insert("capabilities".into(), Value::Object(caps));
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
    let mut has_token = false;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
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
                // 只把 \" 和 \\ 视为转义，其余反斜杠按原样保留（Windows 路径）。
                match chars.peek().copied() {
                    Some('"') | Some('\\') => cur.push(chars.next().unwrap()),
                    _ => cur.push('\\'),
                }
            } else {
                cur.push(c);
            }
            has_token = true;
            continue;
        }
        match c {
            '\\' => {
                match chars.peek().copied() {
                    Some('\\') | Some('"') | Some('\'') => cur.push(chars.next().unwrap()),
                    Some(c) if c.is_whitespace() => cur.push(chars.next().unwrap()),
                    _ => cur.push('\\'),
                }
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

/// 从 TOML 配置的 `[mcp_servers.*]` 读取 MCP server（含 env），用于扫描导入。
pub fn scan_toml_mcp(text: &str) -> Vec<Value> {
    let doc: DocumentMut = match text.parse() {
        Ok(d) => d,
        Err(_) => return vec![],
    };
    let Some(table) = doc.get("mcp_servers").and_then(|i| i.as_table()) else {
        return vec![];
    };
    let mut out = vec![];
    for (name, item) in table {
        let Some(t) = item.as_table() else {
            continue;
        };
        let url = t
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let cmd = t
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let transport = if !url.is_empty() {
            url
        } else if !cmd.is_empty() {
            let mut parts = vec![cmd];
            if let Some(arr) = t.get("args").and_then(|v| v.as_array()) {
                for a in arr {
                    if let Some(s) = a.as_str() {
                        parts.push(s.to_string());
                    }
                }
            }
            parts.join(" ")
        } else {
            continue;
        };
        let enabled = t.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
        let mut env = Map::new();
        if let Some(e) = t.get("env").and_then(|v| v.as_table()) {
            for (k, v) in e {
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

fn mcp_section_name(header: &str) -> Option<String> {
    let inner = header.strip_prefix("[mcp_servers.")?.strip_suffix(']')?;
    let first = inner.split('.').next()?.trim();
    if first.is_empty() {
        return None;
    }
    Some(first.trim_matches('"').trim_matches('\'').to_string())
}

/// 标记块内定义的 MCP server 名（含旧版本标记）。没有结束标记时，
/// 遇到非 mcp_servers 表头即视为块结束。
fn marked_mcp_names(text: &str, pairs: &[(&str, &str)]) -> HashSet<String> {
    let mut names = HashSet::new();
    for (start, end) in pairs {
        let mut in_block = false;
        for raw in text.split('\n') {
            let line = raw.trim();
            if in_block && line == *end {
                in_block = false;
                continue;
            }
            if line == *start {
                in_block = true;
                continue;
            }
            if !in_block {
                continue;
            }
            if line.starts_with('[') && !line.starts_with("[mcp_servers.") {
                in_block = false;
                continue;
            }
            if let Some(name) = mcp_section_name(line) {
                names.insert(name);
            }
        }
    }
    names
}

fn mcp_server_item(m: &Value) -> Option<(String, Table)> {
    let name = str_field(m, "name");
    let transport = str_field(m, "transport").trim().to_string();
    if name.is_empty() || transport.is_empty() {
        return None;
    }
    let mut table = Table::new();
    if is_remote_mcp_transport(&transport) {
        let url = extract_http_url(&transport);
        table.insert("url", toml_edit::value(url));
        let headers = m_headers(m);
        if let Some(obj) = headers.as_object() {
            if !obj.is_empty() {
                let mut headers_table = Table::new();
                for (k, v) in obj {
                    headers_table.insert(k, toml_edit::value(v.as_str().unwrap_or("")));
                }
                table.insert("http_headers", Item::Table(headers_table));
            }
        }
    } else {
        let parts = parse_shell_args(&transport);
        if parts.is_empty() {
            return None;
        }
        table.insert("command", toml_edit::value(parts[0].as_str()));
        let mut args = toml_edit::Array::new();
        for p in &parts[1..] {
            args.push(p.as_str());
        }
        table.insert("args", Item::Value(toml_edit::Value::Array(args)));
        let env = m_env(m);
        if let Some(obj) = env.as_object() {
            if !obj.is_empty() {
                let mut env_table = Table::new();
                for (k, v) in obj {
                    env_table.insert(k, toml_edit::value(v.as_str().unwrap_or("")));
                }
                table.insert("env", Item::Table(env_table));
            }
        }
    }
    Some((name, table))
}

pub struct TomlMcpMerge {
    pub text: String,
    pub owned: Vec<String>,
}

fn strip_marker_lines(text: &str, pairs: &[(&str, &str)]) -> String {
    let markers: HashSet<&str> = pairs.iter().flat_map(|(s, e)| [*s, *e]).collect();
    text.split('\n')
        .filter(|line| !markers.contains(line.trim()))
        .collect::<Vec<_>>()
        .join("\n")
}

fn merge_mcp_extras_into_table(existing: &mut Table, m: &Value) {
    let transport = str_field(m, "transport");
    let (key, extras) = if is_remote_mcp_transport(&transport) {
        ("http_headers", m_headers(m))
    } else {
        ("env", m_env(m))
    };
    let Some(obj) = extras.as_object() else {
        return;
    };
    if obj.is_empty() {
        return;
    }
    if existing.get(key).is_none() {
        existing.insert(key, Item::Table(Table::new()));
    }
    let Some(table) = existing.get_mut(key).and_then(|i| i.as_table_mut()) else {
        return;
    };
    for (k, v) in obj {
        table.insert(k, toml_edit::value(v.as_str().unwrap_or("")));
    }
}

/// 把 MCP server 合并进 TOML 文档的 `[mcp_servers.*]`，其余内容（含注释）原样保留。
///
/// 托管条目记录在 `backups/<agent>/<file>.mcp_owned.json`，不再向配置文件写围栏注释。
/// `legacy_markers` 仅用于识别旧版本写下的标记块。文档中已存在但不归 ProviderDock
/// 所有的同名表保持原样，只把其中缺失的环境变量 / 请求头合并进去，避免覆盖 Codex
/// 自带的启动命令，也避免重复 key。
pub fn merge_mcp_servers_into_toml(
    agent_id: &str,
    path_template: &str,
    existing: &str,
    servers: &[Value],
    legacy_markers: &[(&str, &str)],
) -> Result<TomlMcpMerge, String> {
    let mut doc: DocumentMut = if existing.trim().is_empty() {
        DocumentMut::new()
    } else {
        existing
            .parse()
            .map_err(|e| format!("TOML 解析失败：{}", e))?
    };
    if doc
        .get("mcp_servers")
        .map(|i| !i.is_table())
        .unwrap_or(false)
    {
        return Err("配置中的 mcp_servers 不是表，无法写入 MCP".into());
    }
    let mut managed: HashSet<String> = read_mcp_owned_names(agent_id, path_template)
        .into_iter()
        .collect();
    managed.extend(marked_mcp_names(existing, legacy_markers));
    if let Some(table) = doc.get_mut("mcp_servers").and_then(|i| i.as_table_mut()) {
        for name in &managed {
            table.remove(name);
        }
    }
    let mut owned: Vec<String> = Vec::new();
    if !servers.is_empty() {
        if doc.get("mcp_servers").is_none() {
            doc.as_table_mut()
                .insert("mcp_servers", Item::Table(Table::new()));
        }
        let Some(container) = doc.get_mut("mcp_servers").and_then(|i| i.as_table_mut()) else {
            return Err("配置中的 mcp_servers 不是表，无法写入 MCP".into());
        };
        for m in servers {
            let Some((name, table)) = mcp_server_item(m) else {
                continue;
            };
            if container.contains_key(&name) {
                // 同名表属于 Codex 或用户：只补 env / 请求头，保留其启动命令。
                if let Some(existing_table) =
                    container.get_mut(&name).and_then(|i| i.as_table_mut())
                {
                    merge_mcp_extras_into_table(existing_table, m);
                }
                continue;
            }
            container.insert(name.as_str(), Item::Table(table));
            owned.push(name);
        }
    }
    Ok(TomlMcpMerge {
        text: strip_marker_lines(&doc.to_string(), legacy_markers),
        owned,
    })
}

pub fn record_mcp_owned_names(agent_id: &str, path_template: &str, names: &[String]) {
    write_mcp_owned_names(agent_id, path_template, names);
}

/// 还原时移除 ProviderDock 写过的 MCP 条目（清单 + 旧标记块），并清空清单。
pub fn remove_owned_mcp_servers_from_toml(
    agent_id: &str,
    path_template: &str,
    existing: &str,
    legacy_markers: &[(&str, &str)],
) -> String {
    let mut owned: HashSet<String> = read_mcp_owned_names(agent_id, path_template)
        .into_iter()
        .collect();
    owned.extend(marked_mcp_names(existing, legacy_markers));
    let mut text = existing.to_string();
    if let Ok(mut doc) = existing.parse::<DocumentMut>() {
        if let Some(table) = doc.get_mut("mcp_servers").and_then(|i| i.as_table_mut()) {
            for name in &owned {
                table.remove(name);
            }
        }
        text = doc.to_string();
    }
    write_mcp_owned_names(agent_id, path_template, &[]);
    strip_marker_lines(&text, legacy_markers)
}
