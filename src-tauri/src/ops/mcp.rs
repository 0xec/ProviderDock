//! MCP server management: registry CRUD in the DB plus syncing selected
//! servers into each Agent's config, independent of traffic proxying.

use crate::agents;
use crate::state::AppState;
use serde_json::{json, Value};
use std::collections::HashMap;

fn mcp_list(app: &AppState) -> Vec<Value> {
    app.db
        .lock()
        .ok()
        .and_then(|db| db.load_mcp_servers().ok())
        .unwrap_or_default()
}

pub(crate) fn agent_installed(agent_id: &str) -> bool {
    agents::registry()
        .get(agent_id)
        .map(|a| a.is_installed())
        .unwrap_or(false)
}

pub fn mcp_servers(app: &AppState) -> Vec<Value> {
    mcp_list(app)
}

pub(crate) fn enabled_mcp_for(app: &AppState, agent_id: &str) -> Vec<Value> {
    mcp_list(app)
        .into_iter()
        .filter(|m| {
            m.get("targets")
                .and_then(|t| t.get(agent_id))
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        })
        .collect()
}

pub(crate) fn sync_mcp_to_agent(app: &AppState, agent_id: &str) -> Result<(), String> {
    agents::sync_mcp(agent_id, &enabled_mcp_for(app, agent_id))
}

/// 仅当该 Agent 已有勾选中的 MCP 服务器时才同步写入配置，避免启用时无故创建空 MCP 文件。
pub(crate) fn sync_enabled_mcp_if_any(app: &AppState, agent_id: &str) -> Result<(), String> {
    if enabled_mcp_for(app, agent_id).is_empty() {
        return Ok(());
    }
    sync_mcp_to_agent(app, agent_id)
}

pub fn save_mcp_server(
    app: &AppState,
    mcp_id: &str,
    name: &str,
    transport: &str,
    desc: &str,
    headers: Option<&HashMap<String, String>>,
    env: Option<&HashMap<String, String>>,
) -> String {
    let name = name.trim();
    let transport = transport.trim();
    let desc = desc.trim();
    if name.is_empty() || transport.is_empty() {
        return "⚠ 请填写 MCP 名称和命令/地址".into();
    }
    let remote = crate::agents::config_io::is_remote_mcp_transport(transport);
    // 仅远程服务允许携带请求头；过滤空 KEY，写入 DB 的 headers 字段
    let headers_json = if remote {
        let mut map = serde_json::Map::new();
        if let Some(h) = headers {
            for (k, v) in h {
                let k = k.trim();
                if k.is_empty() {
                    continue;
                }
                map.insert(k.to_string(), json!(v.trim()));
            }
        }
        Value::Object(map)
    } else {
        json!({})
    };
    // 仅本地命令支持环境变量；过滤空 KEY，写入 DB 的 env 字段
    let env_json = if remote {
        json!({})
    } else {
        let mut map = serde_json::Map::new();
        if let Some(e) = env {
            for (k, v) in e {
                let k = k.trim();
                if k.is_empty() {
                    continue;
                }
                map.insert(k.to_string(), json!(v));
            }
        }
        Value::Object(map)
    };
    let mut list = mcp_list(app);
    if mcp_id.trim().is_empty() {
        let id = format!("mcp-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let map = json!({
            "id": id, "name": name, "transport": transport, "desc": desc,
            "headers": headers_json, "env": env_json, "targets": {}
        });
        list.push(map.clone());
        if let Ok(db) = app.db.lock() {
            let _ = db.save_mcp_server(&map);
        }
        app.notify_sync_dirty();
        return format!("✓ 已添加 MCP「{}」", name);
    }
    for map in list.iter_mut() {
        if map.get("id").and_then(|v| v.as_str()) == Some(mcp_id) {
            map["name"] = json!(name);
            map["transport"] = json!(transport);
            map["desc"] = json!(desc);
            map["headers"] = headers_json;
            map["env"] = env_json;
            if let Ok(db) = app.db.lock() {
                let _ = db.save_mcp_server(map);
            }
            app.notify_sync_dirty();
            let targets = map.get("targets").cloned().unwrap_or(json!({}));
            let mut sync_errs = vec![];
            for plan in app.plans() {
                if !agent_installed(&plan.agent_id)
                    || !targets
                        .get(&plan.agent_id)
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                {
                    continue;
                }
                if let Err(e) = sync_mcp_to_agent(app, &plan.agent_id) {
                    sync_errs.push(format!("{}: {}", plan.agent_id, e));
                }
            }
            return match sync_errs.first() {
                Some(first) => format!("✓ 已更新 MCP「{}」（部分 Agent 同步失败: {}）", name, first),
                None => format!("✓ 已更新 MCP「{}」", name),
            };
        }
    }
    String::new()
}

pub fn delete_mcp_server(app: &AppState, mcp_id: &str) -> String {
    let list = mcp_list(app);
    let target = match list
        .iter()
        .find(|m| m.get("id").and_then(|v| v.as_str()) == Some(mcp_id))
    {
        Some(t) => t.clone(),
        None => return String::new(),
    };
    let name = target
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if let Ok(db) = app.db.lock() {
        let _ = db.delete_mcp_server(mcp_id);
    }
    app.notify_sync_dirty();
    let targets = target.get("targets").cloned().unwrap_or(json!({}));
    let mut sync_errs = vec![];
    for plan in app.plans() {
        if !agent_installed(&plan.agent_id)
            || !targets
                .get(&plan.agent_id)
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        {
            continue;
        }
        if let Err(e) = sync_mcp_to_agent(app, &plan.agent_id) {
            sync_errs.push(format!("{}: {}", plan.agent_id, e));
        }
    }
    match sync_errs.first() {
        Some(first) => format!("已删除 MCP「{}」（部分 Agent 同步失败: {}）", name, first),
        None => format!("已删除 MCP「{}」", name),
    }
}

pub fn toggle_mcp_target(app: &AppState, mcp_id: &str, agent_id: &str) -> String {
    let mut list = mcp_list(app);
    for map in list.iter_mut() {
        if map.get("id").and_then(|v| v.as_str()) != Some(mcp_id) {
            continue;
        }
        let mut targets = map.get("targets").cloned().unwrap_or(json!({}));
        if !targets.is_object() {
            targets = json!({});
        }
        let next = !targets
            .get(agent_id)
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        targets[agent_id] = json!(next);
        map["targets"] = targets;
        if let Ok(db) = app.db.lock() {
            let _ = db.save_mcp_server(map);
        }
        app.notify_sync_dirty();
        let name = map
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        match sync_mcp_to_agent(app, agent_id) {
            Ok(_) => {
                return if next {
                    format!("✓ 已启用 MCP「{}」并写入配置", name)
                } else {
                    format!("已禁用 MCP「{}」并更新配置", name)
                };
            }
            Err(e) => return format!("⚠ MCP 同步失败: {}", e),
        }
    }
    String::new()
}

pub fn scan_mcp(app: &AppState) -> String {
    let mut list = mcp_list(app);
    let mut discovered = 0;
    let mut added = 0;
    let mut mcp_dirty = false;
    for ag in agents::builtin_agents() {
        let found = agents::scan_mcp(&ag.id);
        for item in found {
            let name = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let transport = item
                .get("transport")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let enabled = item
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            if name.is_empty() || transport.is_empty() {
                continue;
            }
            discovered += 1;
            let env = item.get("env").cloned().unwrap_or_else(|| json!({}));
            if let Some(map) = list.iter_mut().find(|m| {
                m.get("name")
                    .and_then(|v| v.as_str())
                    .map(|n| n.eq_ignore_ascii_case(&name))
                    .unwrap_or(false)
            }) {
                let mut changed = false;
                let mut targets = map.get("targets").cloned().unwrap_or(json!({}));
                if !targets.is_object() {
                    targets = json!({});
                }
                if targets.get(&ag.id).is_none() || enabled {
                    targets[&ag.id] = json!(enabled);
                    map["targets"] = targets;
                    changed = true;
                }
                let env_empty = map
                    .get("env")
                    .and_then(|v| v.as_object())
                    .map(|o| o.is_empty())
                    .unwrap_or(true);
                let has_env = env.as_object().map(|o| !o.is_empty()).unwrap_or(false);
                if env_empty && has_env {
                    map["env"] = env.clone();
                    changed = true;
                }
                if changed {
                    if let Ok(db) = app.db.lock() {
                        let _ = db.save_mcp_server(map);
                    }
                    mcp_dirty = true;
                }
            } else {
                let id = format!("mcp-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
                let map = json!({
                    "id": id,
                    "name": name,
                    "transport": transport,
                    "desc": format!("扫描自 {}", ag.display_name),
                    "env": env,
                    "targets": { ag.id.clone(): enabled }
                });
                list.push(map.clone());
                if let Ok(db) = app.db.lock() {
                    let _ = db.save_mcp_server(&map);
                }
                added += 1;
                mcp_dirty = true;
            }
        }
    }
    if mcp_dirty {
        app.notify_sync_dirty();
    }
    if discovered == 0 {
        "未在各 Agent 配置中发现 MCP 服务器".into()
    } else {
        format!(
            "✓ 扫描完成：共发现 {} 项（新增 {} 个 MCP）",
            discovered, added
        )
    }
}

pub fn sync_all_mcp(app: &AppState) -> String {
    let mut synced = 0;
    let mut errs = vec![];
    for plan in app.plans() {
        if !agent_installed(&plan.agent_id) || enabled_mcp_for(app, &plan.agent_id).is_empty() {
            continue;
        }
        match sync_mcp_to_agent(app, &plan.agent_id) {
            Ok(_) => synced += 1,
            Err(e) => {
                let name = agents::agent_by_id(&plan.agent_id)
                    .map(|a| a.display_name)
                    .unwrap_or_else(|| plan.agent_id.clone());
                errs.push(format!("{}: {}", name, e));
            }
        }
    }
    if let Some(first) = errs.first() {
        format!("⚠ MCP 部分同步失败: {}", first)
    } else {
        format!("✓ 已将 MCP 服务器同步写入 {} 个 Agent", synced)
    }
}

pub async fn test_mcp_server(app: &AppState, mcp_id: &str) -> super::mcp_probe::McpTestResult {
    // Copy entry synchronously before `.await` so DB lock is never held across async probes.
    let entry = mcp_list(app)
        .into_iter()
        .find(|m| m.get("id").and_then(|v| v.as_str()) == Some(mcp_id));
    match entry {
        Some(item) => super::mcp_probe::probe_mcp_server(&item).await,
        None => super::mcp_probe::McpTestResult {
            ok: false,
            message: "未找到该 MCP 服务器".into(),
            server_name: None,
            server_version: None,
            latency_ms: 0,
        },
    }
}