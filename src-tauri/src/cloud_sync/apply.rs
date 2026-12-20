//! Applying a remote payload: rollback backup, database swap, and skills /
//! provider-plugin restore.

use super::config::{ensure_device_id, SYNCED_SETTING_KEYS};
use super::payload::{export_local_payload_with_dirs, CloudSyncPayload};
use super::plugins::apply_provider_plugins_tx;
use super::skills_archive;
use crate::model::AgentConfigPlan;
use crate::state::AppState;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

struct ApplyingRemoteGuard<'a>(&'a AtomicBool);
impl Drop for ApplyingRemoteGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

fn write_rollback_backup(rollback_path: &Path, payload: &CloudSyncPayload) -> Result<(), String> {
    let json_text = serde_json::to_string_pretty(payload)
        .map_err(|e| format!("序列化本地回滚备份失败: {}", e))?;
    let encrypted = crate::crypto::encrypt_checked(&json_text)
        .map_err(|e| format!("加密本地回滚备份失败: {}", e))?;
    crate::util::write_atomic_private(rollback_path, encrypted.as_bytes())
        .map_err(|e| format!("保存本地回滚备份失败: {}", e))?;
    Ok(())
}

pub fn apply_remote_payload(
    app: &AppState,
    payload: &CloudSyncPayload,
) -> Result<Vec<String>, String> {
    apply_remote_payload_with_dirs(
        app,
        payload,
        &crate::paths::central_skills_dir(),
        &crate::paths::providers_plugin_dir(),
        &crate::paths::cloud_sync_rollback_path(),
        true,
    )
}

/// Strip forbidden or malformed ENV keys from synced agent plans before they
/// are persisted or rendered into agent configs. Cloud payloads are untrusted
/// input: an ENV blocklist bypass would load arbitrary code into the agent process.
fn sanitize_payload_agent_plans(plans: &[AgentConfigPlan]) -> (Vec<AgentConfigPlan>, Vec<String>) {
    let mut out = Vec::with_capacity(plans.len());
    let mut warnings = Vec::new();
    for plan in plans {
        let mut sanitized = plan.clone();
        let (safe_env, dropped) = crate::agents::env_policy::sanitize_env_map(&plan.env);
        if !dropped.is_empty() {
            warnings.push(format!(
                "已忽略 {} 中不安全的 ENV: {}",
                plan.agent_id,
                dropped.join(", ")
            ));
        }
        sanitized.env = safe_env;
        out.push(sanitized);
    }
    (out, warnings)
}

/// Strip forbidden or malformed ENV keys from synced MCP server entries.
fn sanitize_payload_mcp_servers(servers: &[serde_json::Value]) -> (Vec<serde_json::Value>, Vec<String>) {
    let mut out = Vec::with_capacity(servers.len());
    let mut warnings = Vec::new();
    for server in servers {
        let mut sanitized = server.clone();
        if let Some(obj) = sanitized.as_object_mut() {
            if let Some(env) = obj.get("env") {
                let (safe_env, dropped) =
                    crate::agents::env_policy::sanitize_mcp_env_json(env);
                if !dropped.is_empty() {
                    let name = obj
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");

                    warnings.push(format!(
                        "已忽略 MCP「{}」中不安全的环境变量: {}",
                        name,
                        dropped.join(", ")
                    ));
                }
                obj.insert("env".to_string(), safe_env);
            }
        }
        out.push(sanitized);
    }
    (out, warnings)
}

pub(crate) fn apply_remote_payload_with_dirs(
    app: &AppState,
    payload: &CloudSyncPayload,
    central_skills_dir: &Path,
    provider_plugins_dir: &Path,
    rollback_path: &Path,
    sync_external_configs: bool,
) -> Result<Vec<String>, String> {
    if payload.format_version != 1 {
        return Err(format!("不支持的同步包版本: {}", payload.format_version));
    }
    for sub in &payload.subscriptions {
        crate::net_guard::validate_http_endpoint_url(&sub.endpoint, "Endpoint")
            .map_err(|e| format!("云端订阅「{}」校验失败: {}", sub.name, e))?;
        crate::net_guard::validate_http_endpoint_url(&sub.quota_endpoint, "额度接口")
            .map_err(|e| format!("云端订阅「{}」校验失败: {}", sub.name, e))?;
    }

    app.cloud_sync.applying_remote.store(true, Ordering::SeqCst);
    let _guard = ApplyingRemoteGuard(&app.cloud_sync.applying_remote);

    let device_id = ensure_device_id(app);
    let (local_snapshot, _) =
        export_local_payload_with_dirs(app, &device_id, central_skills_dir, provider_plugins_dir)?;
    write_rollback_backup(rollback_path, &local_snapshot)?;

    let old_port = crate::settings::gateway_port(app);
    let previous_claude_env = local_snapshot
        .agent_plans
        .iter()
        .find(|p| p.agent_id == "claude")
        .map(|p| p.env.clone())
        .unwrap_or_default();
    let mut prev_agents_with_mcp: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    for m in &local_snapshot.mcp_servers {
        if let Some(targets) = m.get("targets").and_then(|t| t.as_object()) {
            for (ag_id, val) in targets {
                if val.as_bool().unwrap_or(false) {
                    prev_agents_with_mcp.insert(ag_id.clone());
                }
            }
        }
    }

    let (safe_agent_plans, env_warnings) = sanitize_payload_agent_plans(&payload.agent_plans);
    let (safe_mcp_servers, mcp_env_warnings) =
        sanitize_payload_mcp_servers(&payload.mcp_servers);

    let (skills_tx, expected_skill_ids) = skills_archive::apply_central_skills_tx(
        central_skills_dir,
        &payload.skills_archive_gzip_base64,
        &payload.skills,
    )?;
    let plugins_tx = match apply_provider_plugins_tx(provider_plugins_dir, &payload.provider_plugins) {
        Ok(tx) => tx,
        Err(e) => {
            skills_tx.rollback();
            return Err(e);
        }
    };

    let db_res: Result<(), String> = (|| {
        let db = app.db.lock().map_err(|_| "内部数据库锁异常".to_string())?;
        db.apply_cloud_sync_snapshot(
            &payload.subscriptions,
            &safe_agent_plans,
            &safe_mcp_servers,
            &payload.skills,
            &payload.settings,
            SYNCED_SETTING_KEYS,
        )
        .map_err(|e| format!("写入本地数据库失败: {}", e))
    })();

    if let Err(e) = db_res {
        plugins_tx.rollback();
        skills_tx.rollback();
        return Err(e);
    }

    let mut warnings = env_warnings;
    warnings.extend(mcp_env_warnings);
    warnings.extend(skills_tx.commit(&payload.skills, &expected_skill_ids, sync_external_configs));
    plugins_tx.commit();

    app.reload_from_db();

    if sync_external_configs {
        let new_port = crate::settings::gateway_port(app);
        app.gateway.port.store(new_port, Ordering::SeqCst);
        if app.gateway.is_running() && new_port != old_port {
            app.gateway.stop();
            app.gateway
                .start(new_port, app.clone(), app.models_dev.clone());
        }

        let subs = app.subs();
        let all_mcp = app
            .db
            .lock()
            .ok()
            .and_then(|db| db.load_mcp_servers().ok())
            .unwrap_or_default();
        let registry = crate::agents::registry();
        for plan in app.plans() {
            let installed = registry
                .get(&plan.agent_id)
                .map(|a| a.is_installed())
                .unwrap_or(false);
            if !installed {
                continue;
            }
            if plan.enabled {
                if plan.agent_id == "claude" {
                    match crate::agents::env_policy::validate_env_map(plan.env.clone()) {
                        Ok(safe_env) => {
                            if let Err(e) = crate::agents::claude_code::write_custom_env(
                                &previous_claude_env,
                                &safe_env,
                            ) {
                                warnings.push(format!("刷新 claude ENV 失败: {}", e));
                            }
                        }
                        Err(e) => {
                            warnings.push(format!("已跳过不安全的 claude ENV: {}", e));
                        }
                    }
                }
                let mut copy = plan.clone();
                copy.gateway_port = new_port;
                let ctx = crate::agents::PlanCtx {
                    plan: &copy,
                    subscriptions: &subs,
                };
                if let Err(e) = crate::agents::setup(&plan.agent_id, &ctx) {
                    warnings.push(format!("刷新 {} 配置失败: {}", plan.agent_id, e));
                }
            }
            let enabled_mcp: Vec<serde_json::Value> = all_mcp
                .iter()
                .filter(|m| {
                    m.get("targets")
                        .and_then(|t| t.get(&plan.agent_id))
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                })
                .cloned()
                .collect();
            let mcp_res = if prev_agents_with_mcp.contains(&plan.agent_id)
                || !enabled_mcp.is_empty()
            {
                crate::agents::sync_mcp(&plan.agent_id, &enabled_mcp)
            } else {
                Ok(())
            };
            if let Err(e) = mcp_res {
                warnings.push(format!("刷新 {} MCP 失败: {}", plan.agent_id, e));
            }
        }
    }

    app.emit_subscriptions_updated();
    app.emit_theme_changed();
    app.emit_cloud_sync_updated();

    Ok(warnings)
}
