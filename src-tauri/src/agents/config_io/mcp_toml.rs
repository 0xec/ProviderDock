//! MCP entries in TOML config files.

use super::file::str_field;
use super::mcp::{m_env, m_headers, read_mcp_owned_names, write_mcp_owned_names};
use super::transport::{extract_http_url, is_remote_mcp_transport, parse_shell_args};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use toml_edit::{DocumentMut, Item, Table};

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
