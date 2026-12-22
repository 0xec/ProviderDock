//! MCP server management: registry CRUD in the DB plus syncing selected
//! servers into each Agent's config, independent of traffic proxying.

use crate::agents;
use crate::state::AppState;
use serde_json::{json, Value};
use std::collections::HashMap;

pub(crate) fn mcp_list(app: &AppState) -> Vec<Value> {
    app.db
        .lock()
        .ok()
        .and_then(|db| db.load_mcp_servers().ok())
        .unwrap_or_default()
}

fn redact_mcp_server(server: &Value) -> Value {
    let mut redacted = server.clone();
    if let Some(obj) = redacted.as_object_mut() {
        if let Some(headers) = obj.get("headers") {
            obj.insert(
                "headers".into(),
                crate::util::mask_secret_map(headers),
            );
        }
        if let Some(env) = obj.get("env") {
            obj.insert("env".into(), crate::util::mask_secret_map(env));
        }
    }
    redacted
}

/// UI-facing list: header and env values are masked so secrets never leave the backend.
pub fn mcp_servers(app: &AppState) -> Vec<Value> {
    mcp_list(app).iter().map(redact_mcp_server).collect()
}

fn previous_header_value(previous: Option<&Value>, key: &str) -> Option<String> {
    let obj = previous?.as_object()?;
    if let Some(value) = obj.get(key).and_then(|v| v.as_str()) {
        return Some(value.to_string());
    }
    obj.iter()
        .find(|(existing_key, _)| existing_key.eq_ignore_ascii_case(key))
        .and_then(|(_, v)| v.as_str())
        .map(str::to_string)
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
        return crate::i18n::app_t(app, "mcp.requiredFields");
    }
    let remote = crate::agents::config_io::is_remote_mcp_transport(transport);
    if remote {
        let raw_url = crate::agents::config_io::extract_http_url(transport);
        if let Err(e) =
            crate::agents::mcp_bridge_config::validate_remote_bridge_url(&raw_url)
        {
            return format!("⚠ {}", e);
        }
    }
    let mut list = mcp_list(app);
    let existing = if mcp_id.trim().is_empty() {
        None
    } else {
        list.iter()
            .find(|m| m.get("id").and_then(|v| v.as_str()) == Some(mcp_id))
            .cloned()
    };
    // 仅远程服务允许携带请求头；过滤空 KEY，写入 DB 的 headers 字段。
    // 掩码占位符表示保持原值，避免把脱敏后的快照值写回数据库。
    let headers_json = if remote {
        let previous_headers = existing.as_ref().and_then(|m| m.get("headers"));
        let mut map = serde_json::Map::new();
        if let Some(h) = headers {
            for (k, v) in h {
                let k = k.trim();
                if k.is_empty() {
                    continue;
                }
                let value = v.trim();
                let resolved = if value == crate::util::MASKED_SECRET_VALUE {
                    match previous_header_value(previous_headers, k) {
                        Some(original) => original,
                        None => continue,
                    }
                } else {
                    value.to_string()
                };
                map.insert(k.to_string(), json!(resolved));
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
        let previous_env = existing.as_ref().and_then(|m| m.get("env"));
        let mut map = serde_json::Map::new();
        if let Some(e) = env {
            for (k, v) in e {
                let k = k.trim();
                if k.is_empty() {
                    continue;
                }
                if !crate::agents::env_policy::is_allowed_mcp_env_key(k) {
                    return crate::i18n::app_tf(app, "mcp.forbiddenEnv", &[("key", k)]);
                }
                let resolved = if v == crate::util::MASKED_SECRET_VALUE {
                    match previous_env
                        .and_then(|p| p.get(k))
                        .and_then(|x| x.as_str())
                    {
                        Some(original) => original.to_string(),
                        None => continue,
                    }
                } else {
                    v.clone()
                };
                map.insert(k.to_string(), json!(resolved));
            }
        }
        Value::Object(map)
    };
    if mcp_id.trim().is_empty() {
        let id = format!("mcp-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let map = json!({
            "id": id, "name": name, "transport": transport, "desc": desc,
            "headers": headers_json, "env": env_json, "targets": {}
        });
        list.push(map.clone());
        if let Err(e) = persist_mcp_server(app, &map) {
            crate::logger::warn("providerdock.mcp", &format!("保存 MCP「{}」失败: {}", name, e));
            return crate::i18n::app_tf(app, "mcp.saveFailed", &[("error", &e)]);
        }
        app.notify_sync_dirty();
        return crate::i18n::app_tf(app, "mcp.addedOk", &[("name", name)]);
    }
    for map in list.iter_mut() {
        if map.get("id").and_then(|v| v.as_str()) == Some(mcp_id) {
            map["name"] = json!(name);
            map["transport"] = json!(transport);
            map["desc"] = json!(desc);
            map["headers"] = headers_json;
            map["env"] = env_json;
            if let Err(e) = persist_mcp_server(app, map) {
                crate::logger::warn("providerdock.mcp", &format!("保存 MCP「{}」失败: {}", name, e));
                return crate::i18n::app_tf(app, "mcp.saveFailed", &[("error", &e)]);
            }
            app.notify_sync_dirty();
            let targets = map.get("targets").cloned().unwrap_or(json!({}));
            let mut sync_errs = vec![];
            for plan in app.plans() {
                if !targets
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
                Some(first) => crate::i18n::app_tf(
                    app,
                    "mcp.updatedPartial",
                    &[("name", name), ("error", first)],
                ),
                None => crate::i18n::app_tf(app, "mcp.updatedOk", &[("name", name)]),
            };
        }
    }
    String::new()
}

fn persist_mcp_server(app: &AppState, server: &Value) -> Result<(), String> {
    let db = app.db.lock().map_err(|_| "数据库锁异常".to_string())?;
    db.save_mcp_server(server).map_err(|e| e.to_string())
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
    let deleted = match app.db.lock() {
        Ok(db) => db.delete_mcp_server(mcp_id).map_err(|e| e.to_string()),
        Err(_) => Err("数据库锁异常".to_string()),
    };
    if let Err(e) = deleted {
        crate::logger::warn("providerdock.mcp", &format!("删除 MCP「{}」失败: {}", name, e));
        return crate::i18n::app_tf(app, "mcp.deleteFailed", &[("error", &e)]);
    }
    app.notify_sync_dirty();
    let targets = target.get("targets").cloned().unwrap_or(json!({}));
    let mut sync_errs = vec![];
    for plan in app.plans() {
        if !targets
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
        Some(first) => crate::i18n::app_tf(
            app,
            "mcp.deletedPartial",
            &[("name", &name), ("error", first)],
        ),
        None => crate::i18n::app_tf(app, "mcp.deletedOk", &[("name", &name)]),
    }
}

pub fn toggle_mcp_target(app: &AppState, mcp_id: &str, agent_id: &str) -> String {
    if agents::agent_by_id(agent_id).is_none() {
        return crate::i18n::app_tf(app, "mcp.unknownAgent", &[("id", agent_id)]);
    }
    let mut list = mcp_list(app);
    for map in list.iter_mut() {
        if map.get("id").and_then(|v| v.as_str()) != Some(mcp_id) {
            continue;
        }
        let prev_map = map.clone();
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
        if let Err(e) = persist_mcp_server(app, map) {
            return crate::i18n::app_tf(app, "mcp.saveFailed", &[("error", &e)]);
        }
        let name = map
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        match sync_mcp_to_agent(app, agent_id) {
            Ok(_) => {
                app.notify_sync_dirty();
                return if next {
                    crate::i18n::app_tf(app, "mcp.enabledOk", &[("name", &name)])
                } else {
                    crate::i18n::app_tf(app, "mcp.disabledOk", &[("name", &name)])
                };
            }
            Err(e) => {
                // Roll back DB state so DB/UI never diverges from the agent config file.
                if let Err(rollback_err) = persist_mcp_server(app, &prev_map) {
                    crate::logger::warn(
                        "providerdock.mcp",
                        &format!("回滚 MCP「{}」状态失败: {}", mcp_id, rollback_err),
                    );
                }
                return crate::i18n::app_tf(app, "mcp.syncFailed", &[("error", &e)]);
            }
        }
    }
    String::new()
}

pub fn scan_mcp(app: &AppState) -> String {
    let mut list = mcp_list(app);
    let mut discovered = 0;
    let mut added = 0;
    let mut mcp_dirty = false;
    let mut save_errs = 0usize;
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
            let (env, dropped_env) = crate::agents::env_policy::sanitize_mcp_env_json(&env);
            if !dropped_env.is_empty() {
                crate::logger::warn(
                    "providerdock.mcp",
                    &format!(
                        "扫描 {} 时忽略 MCP「{}」中不安全的环境变量: {}",
                        ag.id,
                        name,
                        dropped_env.join(", ")
                    ),
                );
            }
            let headers = item.get("headers").cloned().unwrap_or_else(|| json!({}));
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
                if targets.get(&ag.id).is_none() {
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
                let headers_empty = map
                    .get("headers")
                    .and_then(|v| v.as_object())
                    .map(|o| o.is_empty())
                    .unwrap_or(true);
                let has_headers = headers.as_object().map(|o| !o.is_empty()).unwrap_or(false);
                if headers_empty && has_headers {
                    map["headers"] = headers.clone();
                    changed = true;
                }
                if changed {
                    if let Err(e) = persist_mcp_server(app, map) {
                        crate::logger::warn(
                            "providerdock.mcp",
                            &format!("保存扫描到的 MCP「{}」失败: {}", name, e),
                        );
                        save_errs += 1;
                    } else {
                        mcp_dirty = true;
                    }
                }
            } else {
                let id = format!("mcp-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
                let map = json!({
                    "id": id,
                    "name": name,
                    "transport": transport,
                    "desc": format!("扫描自 {}", ag.display_name),
                    "headers": headers,
                    "env": env,
                    "targets": { ag.id.clone(): enabled }
                });
                list.push(map.clone());
                if let Err(e) = persist_mcp_server(app, &map) {
                    crate::logger::warn(
                        "providerdock.mcp",
                        &format!("保存扫描到的 MCP「{}」失败: {}", name, e),
                    );
                    save_errs += 1;
                } else {
                    added += 1;
                    mcp_dirty = true;
                }
            }
        }
    }
    if mcp_dirty {
        app.notify_sync_dirty();
    }
    if discovered == 0 {
        crate::i18n::app_t(app, "mcp.scanEmpty")
    } else if save_errs > 0 {
        crate::i18n::app_tf(
            app,
            "mcp.scanPartial",
            &[
                ("discovered", &discovered.to_string()),
                ("added", &added.to_string()),
                ("errors", &save_errs.to_string()),
            ],
        )
    } else {
        crate::i18n::app_tf(
            app,
            "mcp.scanOk",
            &[
                ("discovered", &discovered.to_string()),
                ("added", &added.to_string()),
            ],
        )
    }
}

pub fn sync_all_mcp(app: &AppState) -> String {
    let mut synced = 0;
    let mut errs = vec![];
    for plan in app.plans() {
        if enabled_mcp_for(app, &plan.agent_id).is_empty() {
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
        crate::i18n::app_tf(app, "mcp.syncAllPartial", &[("error", first)])
    } else {
        crate::i18n::app_tf(app, "mcp.syncAllOk", &[("count", &synced.to_string())])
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
            message: crate::i18n::app_t(app, "mcp.notFound"),
            server_name: None,
            server_version: None,
            latency_ms: 0,
        },
    }
}

fn exe_paths_equivalent(a: &std::path::Path, b: &std::path::Path) -> bool {
    let norm = |p: &std::path::Path| -> std::path::PathBuf {
        std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
    };
    let ca = norm(a);
    let cb = norm(b);
    #[cfg(windows)]
    {
        let sa = ca.to_string_lossy();
        let sb = cb.to_string_lossy();
        let sa = sa.strip_prefix(r"\\?\").unwrap_or(&sa).replace('/', "\\");
        let sb = sb.strip_prefix(r"\\?\").unwrap_or(&sb).replace('/', "\\");
        sa.eq_ignore_ascii_case(&sb)
    }
    #[cfg(not(windows))]
    {
        ca == cb
    }
}

pub(crate) fn refresh_claude_desktop_bridge_at(
    app: &AppState,
    target: &std::path::Path,
    current_exe: &std::path::Path,
) -> Result<bool, String> {
    use crate::agents::config_io::{
        is_remote_mcp_transport, merge_json_mcp_and_write_preserving, read_jsonc_strict,
        read_mcp_owned_entries, str_field, JsonMcpFormat,
    };
    use crate::agents::mcp_bridge_config::{
        extract_bridge_marker_version, CURRENT_BRIDGE_VERSION,
    };

    // Strict DB-only pre-gate: zero file IO when Claude Desktop has no remote MCP enabled.
    let servers = enabled_mcp_for(app, "claude-desktop");
    let has_remote = servers
        .iter()
        .any(|m| is_remote_mcp_transport(&str_field(m, "transport")));
    if !has_remote {
        return Ok(false);
    }

    if !current_exe.is_absolute() {
        return Err("ProviderDock 可执行文件路径不是绝对路径".into());
    }
    if !target.is_file() {
        return Ok(false);
    }

    let root = match read_jsonc_strict(target) {
        Ok(v) => v,
        Err(e) => {
            crate::logger::warn("mcp.bridge", &e);
            return Ok(false);
        }
    };
    let Some(mcp_servers) = root.get("mcpServers").and_then(|v| v.as_object()) else {
        return Ok(false);
    };

    let target_str = target.to_string_lossy();
    let owned = read_mcp_owned_entries("claude-desktop", &target_str);
    if owned.is_empty() {
        return Ok(false);
    }

    let mut needs_refresh = false;
    for owned_entry in owned {
        let Some(entry) = mcp_servers.get(&owned_entry.name) else {
            continue;
        };
        let Some(ver) = extract_bridge_marker_version(entry) else {
            continue;
        };
        let cmd = entry.get("command").and_then(|v| v.as_str()).unwrap_or("");
        if ver != CURRENT_BRIDGE_VERSION
            || !exe_paths_equivalent(std::path::Path::new(cmd), current_exe)
        {
            needs_refresh = true;
            break;
        }
    }

    if !needs_refresh {
        return Ok(false);
    }

    merge_json_mcp_and_write_preserving(
        "claude-desktop",
        &target_str,
        "mcpServers",
        &servers,
        JsonMcpFormat::ClaudeDesktopStdio,
        Some(current_exe),
    )?;
    Ok(true)
}

pub fn refresh_claude_desktop_bridge_if_needed(app: &AppState) {
    use crate::agents::config_io::{is_remote_mcp_transport, str_field};

    // Strict DB-only pre-gate before any filesystem check or config IO.
    let has_remote = enabled_mcp_for(app, "claude-desktop")
        .iter()
        .any(|m| is_remote_mcp_transport(&str_field(m, "transport")));
    if !has_remote {
        return;
    }

    let current_exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            crate::logger::warn(
                "mcp.bridge",
                &format!("启动自愈获取可执行文件路径失败: {}", e),
            );
            return;
        }
    };
    let target = crate::agents::claude_desktop::claude_desktop_mcp_config_path();
    if let Err(e) = refresh_claude_desktop_bridge_at(app, &target, &current_exe) {
        crate::logger::warn("mcp.bridge", &format!("启动自愈刷新失败: {}", e));
    }
}