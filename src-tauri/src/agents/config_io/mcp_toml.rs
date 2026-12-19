//! MCP entries in TOML config files.

use super::file::str_field;
use super::mcp::{m_env, m_headers, read_mcp_owned_names, write_mcp_owned_names};
use super::transport::{extract_http_url, is_remote_mcp_transport, join_shell_args, parse_shell_args};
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
            join_shell_args(&parts)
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
        let mut headers = Map::new();
        if let Some(h) = t.get("http_headers").and_then(|v| v.as_table()) {
            for (k, v) in h {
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
    pub owned: Vec<String>,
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
        .map(|i| !i.is_table())
        .unwrap_or(false)
    {
        return Err("配置中的 mcp_servers 不是表，无法写入 MCP".into());
    }
    let managed: HashSet<String> = read_mcp_owned_names(agent_id, path_template)
        .into_iter()
        .collect();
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
        text: doc.to_string(),
        owned,
    })
}

pub fn record_mcp_owned_names(agent_id: &str, path_template: &str, names: &[String]) {
    write_mcp_owned_names(agent_id, path_template, names);
}

/// 还原时移除 ProviderDock 写过的 MCP 条目，并清空清单。
pub fn remove_owned_mcp_servers_from_toml(
    agent_id: &str,
    path_template: &str,
    existing: &str,
) -> String {
    let owned: HashSet<String> = read_mcp_owned_names(agent_id, path_template)
        .into_iter()
        .collect();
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
    text
}
