//! MCP entries in TOML config files.

use super::file::str_field;
use super::mcp::{
    json_entry_fingerprint, m_env, m_headers, read_mcp_owned_entries, write_mcp_owned_entries,
    OwnedMcpEntry,
};
use super::transport::{extract_http_url, is_remote_mcp_transport, join_shell_args, parse_shell_args};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use toml_edit::{DocumentMut, Item, Table, TableLike};

fn toml_value_to_json(value: &toml_edit::Value) -> Value {
    match value {
        toml_edit::Value::String(s) => json!(s.value()),
        toml_edit::Value::Integer(i) => json!(*i.value()),
        toml_edit::Value::Float(f) => json!(*f.value()),
        toml_edit::Value::Boolean(b) => json!(*b.value()),
        toml_edit::Value::Datetime(d) => json!(d.value().to_string()),
        toml_edit::Value::Array(arr) => Value::Array(arr.iter().map(toml_value_to_json).collect()),
        toml_edit::Value::InlineTable(table) => toml_table_like_to_json(table),
    }
}

fn toml_item_to_json(item: &Item) -> Option<Value> {
    match item {
        Item::None => None,
        Item::Value(value) => Some(toml_value_to_json(value)),
        Item::Table(table) => Some(toml_table_like_to_json(table)),
        Item::ArrayOfTables(arr) => Some(Value::Array(
            arr.iter().map(|t| toml_table_like_to_json(t)).collect(),
        )),
    }
}

fn toml_table_like_to_json(table: &dyn TableLike) -> Value {
    let mut map = Map::new();
    for (k, item) in table.iter() {
        if let Some(v) = toml_item_to_json(item) {
            map.insert(k.to_string(), v);
        }
    }
    Value::Object(map)
}

/// serde_json 启用了 preserve_order，指纹前先按键名递归排序，避免键顺序不同导致误判。
fn canonicalize_json(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut sorted: Vec<(String, Value)> = map.into_iter().collect();
            sorted.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(
                sorted
                    .into_iter()
                    .map(|(k, v)| (k, canonicalize_json(v)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonicalize_json).collect()),
        other => other,
    }
}

fn table_like_fingerprint(table: &dyn TableLike) -> String {
    json_entry_fingerprint(&canonicalize_json(toml_table_like_to_json(table)))
}

fn item_fingerprint(item: &Item) -> Option<String> {
    item.as_table_like().map(table_like_fingerprint)
}

fn stored_entry_matches_table(owned: &OwnedMcpEntry, current: &dyn TableLike) -> bool {
    match &owned.fingerprint {
        Some(expected) => table_like_fingerprint(current) == *expected,
        // Legacy manifests recorded names only; treat the entry as ours.
        None => true,
    }
}

fn should_remove_toml_entry(owned: &OwnedMcpEntry, current: Option<&Item>) -> bool {
    match (&owned.fingerprint, current) {
        (Some(expected), Some(item)) => {
            item_fingerprint(item).is_some_and(|fp| fp == *expected)
        }
        (Some(_), None) => false,
        (None, Some(_)) => true,
        (None, None) => false,
    }
}

/// 从 TOML 配置的 `[mcp_servers.*]` 读取 MCP server（含 env），用于扫描导入。
pub fn scan_toml_mcp(text: &str) -> Vec<Value> {
    let doc: DocumentMut = match text.parse() {
        Ok(d) => d,
        Err(_) => return vec![],
    };
    let Some(table) = doc.get("mcp_servers").and_then(|i| i.as_table_like()) else {
        return vec![];
    };
    let mut out = vec![];
    for (name, item) in table.iter() {
        let Some(t) = item.as_table_like() else {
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
            join_shell_args(&parts)
        } else {
            continue;
        };
        let enabled = t.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
        let mut env = Map::new();
        if let Some(e) = t.get("env").and_then(|v| v.as_table_like()) {
            for (k, v) in e.iter() {
                if let Some(s) = v.as_str() {
                    env.insert(k.to_string(), json!(s));
                }
            }
        }
        let mut headers = Map::new();
        if let Some(h) = t.get("http_headers").and_then(|v| v.as_table_like()) {
            for (k, v) in h.iter() {
                if let Some(s) = v.as_str() {
                    headers.insert(k.to_string(), json!(s));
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
    pub owned: Vec<OwnedMcpEntry>,
}

fn collect_explicit_tables(
    table: &Table,
    path: &mut Vec<String>,
    out: &mut Vec<(isize, Vec<String>)>,
) {
    for (key, item) in table.iter() {
        if let Some(child) = item.as_table() {
            path.push(key.to_string());
            if let Some(position) = child.position() {
                out.push((position, path.clone()));
            }
            collect_explicit_tables(child, path, out);
            path.pop();
        }
    }
}

fn table_at_path_mut<'a>(doc: &'a mut DocumentMut, path: &[String]) -> Option<&'a mut Table> {
    let mut table = doc.as_table_mut();
    for segment in path {
        table = table.get_mut(segment)?.as_table_mut()?;
    }
    Some(table)
}

/// 把 `comments` 插到文档顺序中位于 `after` 之后的第一张显式表前。
/// 返回 `false` 表示后面没有可挂载的表。
pub fn prepend_comments_to_next_table(
    doc: &mut DocumentMut,
    after: isize,
    comments: &str,
) -> bool {
    if comments.is_empty() {
        return true;
    }
    let mut tables = vec![];
    collect_explicit_tables(doc.as_table(), &mut Vec::new(), &mut tables);
    let Some((_, path)) = tables
        .into_iter()
        .filter(|(position, _)| *position > after)
        .min_by_key(|(position, _)| *position)
    else {
        return false;
    };
    let Some(table) = table_at_path_mut(doc, &path) else {
        return false;
    };
    let existing = table
        .decor()
        .prefix()
        .and_then(|prefix| prefix.as_str())
        .unwrap_or("")
        .to_string();
    table
        .decor_mut()
        .set_prefix(format!("{comments}{existing}"));
    true
}

/// 按表删除托管条目，同时保留表头前的用户注释。
#[derive(Default)]
pub struct ManagedTableRemoval {
    comments: String,
    first_position: Option<isize>,
}

impl ManagedTableRemoval {
    pub fn remove(&mut self, container: &mut Table, key: &str) {
        let Some(Item::Table(table)) = container.remove(key) else {
            return;
        };
        if let Some(prefix) = table.decor().prefix().and_then(|prefix| prefix.as_str()) {
            for line in prefix.lines() {
                if line.trim().starts_with('#') {
                    self.comments.push_str(line);
                    self.comments.push('\n');
                }
            }
        }
        if let Some(position) = table.position() {
            self.first_position = Some(match self.first_position {
                Some(current) => current.min(position),
                None => position,
            });
        }
    }

    /// 把保留下来的注释挂到下一张仍存在的表前，并序列化文档。
    pub fn finish(self, doc: &mut DocumentMut) -> String {
        let attached = match self.first_position {
            Some(position) => prepend_comments_to_next_table(doc, position, &self.comments),
            None => self.comments.is_empty(),
        };
        let mut out = doc.to_string();
        if !attached && !self.comments.is_empty() {
            out.insert_str(0, &self.comments);
        }
        out
    }
}

fn merge_mcp_extras_into_table(existing: &mut dyn TableLike, m: &Value) {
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
    let Some(table) = existing.get_mut(key).and_then(|i| i.as_table_like_mut()) else {
        return;
    };
    for (k, v) in obj {
        table.insert(k, toml_edit::value(v.as_str().unwrap_or("")));
    }
}

/// 把 MCP server 合并进 TOML 文档的 `[mcp_servers.*]`，其余内容（含注释）原样保留。
///
/// 托管条目记录在 `backups/<agent>/<file>.mcp_owned.json`。文档中已存在但不归
/// ProviderDock 所有的同名表保持原样，只把其中缺失的环境变量 / 请求头合并进去，
/// 避免覆盖 Codex 自带的启动命令，也避免重复 key。
pub fn merge_mcp_servers_into_toml(
    agent_id: &str,
    path_template: &str,
    existing: &str,
    servers: &[Value],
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
        .map(|i| !i.is_table_like())
        .unwrap_or(false)
    {
        return Err("配置中的 mcp_servers 不是表，无法写入 MCP".into());
    }
    let owned_entries = read_mcp_owned_entries(agent_id, path_template);
    let owned_by_name: HashMap<&str, &OwnedMcpEntry> = owned_entries
        .iter()
        .map(|entry| (entry.name.as_str(), entry))
        .collect();
    let rendered: Vec<(String, Table)> = servers
        .iter()
        .filter_map(mcp_server_item)
        .collect();
    let fresh_names: std::collections::HashSet<&str> =
        rendered.iter().map(|(name, _)| name.as_str()).collect();
    if let Some(container) = doc.get_mut("mcp_servers").and_then(|i| i.as_table_like_mut()) {
        let stale: Vec<String> = owned_entries
            .iter()
            .filter(|entry| !fresh_names.contains(entry.name.as_str()))
            .filter(|entry| should_remove_toml_entry(entry, container.get(&entry.name)))
            .map(|entry| entry.name.clone())
            .collect();
        for name in stale {
            container.remove(&name);
        }
    }
    let mut owned: Vec<OwnedMcpEntry> = Vec::new();
    if !servers.is_empty() {
        if doc.get("mcp_servers").is_none() {
            doc.as_table_mut()
                .insert("mcp_servers", Item::Table(Table::new()));
        }
        let Some(container) = doc.get_mut("mcp_servers").and_then(|i| i.as_table_like_mut())
        else {
            return Err("配置中的 mcp_servers 不是表，无法写入 MCP".into());
        };
        for m in servers {
            let Some((name, table)) = mcp_server_item(m) else {
                continue;
            };
            let fingerprint = table_like_fingerprint(&table);
            let replace = match container.get(&name) {
                None => true,
                Some(existing) => owned_by_name
                    .get(name.as_str())
                    .and_then(|owned_entry| existing.as_table_like().map(|t| stored_entry_matches_table(owned_entry, t)))
                    .unwrap_or(false),
            };
            if replace {
                container.insert(name.as_str(), Item::Table(table));
                owned.push(OwnedMcpEntry {
                    name,
                    fingerprint: Some(fingerprint),
                });
                continue;
            }
            // 同名表属于 Codex、用户或已被用户修改：只补 env / 请求头，保留其启动命令。
            if let Some(existing_table) =
                container.get_mut(&name).and_then(|i| i.as_table_like_mut())
            {
                merge_mcp_extras_into_table(existing_table, m);
            }
        }
    }
    Ok(TomlMcpMerge {
        text: doc.to_string(),
        owned,
    })
}

pub fn record_mcp_owned_entries_in_file(
    agent_id: &str,
    path_template: &str,
    entries: &[OwnedMcpEntry],
) {
    write_mcp_owned_entries(agent_id, path_template, entries);
}

/// 还原时移除 ProviderDock 写过且未被用户修改的 MCP 条目，并清空清单。
pub fn remove_owned_mcp_servers_from_toml(
    agent_id: &str,
    path_template: &str,
    existing: &str,
) -> String {
    let owned = read_mcp_owned_entries(agent_id, path_template);
    let mut text = existing.to_string();
    if let Ok(mut doc) = existing.parse::<DocumentMut>() {
        if let Some(container) = doc.get_mut("mcp_servers").and_then(|i| i.as_table_like_mut()) {
            let names: Vec<String> = owned
                .iter()
                .filter(|entry| should_remove_toml_entry(entry, container.get(&entry.name)))
                .map(|entry| entry.name.clone())
                .collect();
            for name in names {
                container.remove(&name);
            }
        }
        text = doc.to_string();
    }
    write_mcp_owned_entries(agent_id, path_template, &[]);
    text
}
