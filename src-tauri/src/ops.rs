use crate::agents::{self, PlanCtx};
use crate::analytics::compute_analytics;
use crate::model::*;
use crate::skills;
use crate::state::{self, AppState};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;

pub fn gateway_port(app: &AppState) -> u16 {
    let p = app.gateway.port.load(Ordering::SeqCst);
    if p > 0 {
        p
    } else {
        18080
    }
}

fn save_plan(app: &AppState, plan: &AgentConfigPlan) {
    if let Ok(db) = app.db.lock() {
        let _ = db.save_agent_plan(plan);
    }
    app.replace_plan(plan.clone());
}

fn update_sub(app: &AppState, sub: &SubscriptionAccount) {
    if let Ok(db) = app.db.lock() {
        let _ = db.save_subscription(sub);
    }
    if let Ok(mut r) = app.router.write() {
        if let Some(s) = r.subs.iter_mut().find(|s| s.id == sub.id) {
            *s = sub.clone();
        }
    }
}

fn plan_ctx<'a>(
    app: &'a AppState,
    plan: &'a AgentConfigPlan,
    subs: &'a [SubscriptionAccount],
) -> PlanCtx<'a> {
    let _ = app;
    PlanCtx {
        plan,
        subscriptions: subs,
    }
}

fn setup_copy(app: &AppState, agent_id: &str, plan: &AgentConfigPlan) -> Result<String, String> {
    let mut copy = plan.clone();
    copy.gateway_port = gateway_port(app);
    let subs = app.subs();
    let ctx = plan_ctx(app, &copy, &subs);
    agents::setup(agent_id, &ctx)
}

/// Rewrite every enabled agent's config after a subscription model changed, so
/// generated files carry the new limits/modalities/reasoning levels immediately.
/// Returns per-agent failures; empty means all configs are up to date.
pub(crate) fn refresh_enabled_agent_configs(app: &AppState) -> Vec<String> {
    let mut errors = Vec::new();
    for plan in app.plans().iter().filter(|p| p.enabled) {
        if let Err(e) = setup_copy(app, &plan.agent_id, plan) {
            errors.push(format!("{}: {}", plan.agent_id, e));
        }
    }
    errors
}

fn with_refreshed_agents(app: &AppState, msg: String) -> String {
    let errors = refresh_enabled_agent_configs(app);
    if errors.is_empty() {
        msg
    } else {
        format!("{}（以下 Agent 配置刷新失败: {}）", msg, errors.join("；"))
    }
}

// ---------- agent plan operations ----------

pub fn toggle_agent_enabled(app: &AppState, agent_id: &str) -> Result<String, String> {
    let mut plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    let next_enabled = !plan.enabled;
    let name = agents::agent_by_id(agent_id)
        .map(|a| a.display_name)
        .unwrap_or_else(|| agent_id.to_string());
    if next_enabled {
        plan.enabled = true;
        match setup_copy(app, agent_id, &plan) {
            Ok(_) => {
                save_plan(app, &plan);
                Ok(format!("✓ 已启用 {}（已备份原配置）", name))
            }
            Err(e) => Err(e),
        }
    } else {
        plan.enabled = false;
        save_plan(app, &plan);
        match agents::restore(agent_id) {
            Ok(_) => Ok(format!("↺ 已停用 {} 并还原原配置", name)),
            Err(e) => Ok(format!("↺ 已停用 {}（还原提示: {}）", name, e)),
        }
    }
}

pub fn set_agent_route_mode(app: &AppState, agent_id: &str, mode: &str) -> Result<String, String> {
    let mut plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    if plan.route_mode == mode {
        return Ok(String::new());
    }
    plan.route_mode = mode.to_string();
    save_plan(app, &plan);
    if plan.enabled {
        let _ = setup_copy(app, agent_id, &plan);
    }
    Ok(format!(
        "✓ 已切换为「{}」模式并写入配置",
        if mode == "proxy" {
            "本地路由"
        } else {
            "直写配置"
        }
    ))
}

pub fn save_agent_env(
    app: &AppState,
    agent_id: &str,
    env: BTreeMap<String, String>,
) -> Result<String, String> {
    if agent_id != "claude" {
        return Err("仅 Claude Code 支持自定义 ENV".into());
    }
    let mut plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    let mut normalized = BTreeMap::new();
    for (raw_key, value) in env {
        let key = raw_key.trim();
        if key.is_empty() {
            return Err("ENV 名称不能为空".into());
        }
        if normalized.insert(key.to_string(), value).is_some() {
            return Err(format!("ENV 名称重复：{}", key));
        }
    }

    let previous = plan.env.clone();
    if plan.enabled {
        crate::agents::claude_code::write_custom_env(&previous, &normalized)?;
    }
    plan.env = normalized;
    save_plan(app, &plan);
    if plan.enabled {
        setup_copy(app, agent_id, &plan)?;
        Ok("✓ 已保存 ENV 并写入配置".into())
    } else {
        Ok("✓ 已保存 ENV（启用 Agent 后写入配置）".into())
    }
}

pub fn toggle_model_binding(
    app: &AppState,
    agent_id: &str,
    sub_id: &str,
    model_id: &str,
) -> Result<String, String> {
    let mut plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    if !plan.enabled {
        return Ok(String::new());
    }
    // toast 统一展示显示名称，内部仍按模型 ID 匹配。
    let shown = app
        .find_sub(sub_id)
        .and_then(|s| s.models.iter().find(|m| m.id == model_id).map(|m| m.display_name_for_user().to_string()))
        .unwrap_or_else(|| model_id.to_string());
    let pos = plan
        .bindings
        .iter()
        .position(|b| b.sub_id == sub_id && b.model_id == model_id);
    let is_remove = pos.is_some();
    match pos {
        Some(i) => {
            plan.bindings.remove(i);
            if plan.default_binding.sub_id == sub_id && plan.default_binding.model_id == model_id {
                plan.default_binding = plan.bindings.first().cloned().unwrap_or_default();
            }
        }
        None => plan.bindings.push(AgentBinding {
            sub_id: sub_id.to_string(),
            model_id: model_id.to_string(),
        }),
    }
    if plan.default_binding.model_id.is_empty() && !plan.bindings.is_empty() {
        plan.default_binding = plan.bindings[0].clone();
    }
    save_plan(app, &plan);
    let res = setup_copy(app, agent_id, &plan);
    if let Err(e) = res {
        return Ok(e);
    }
    Ok(if is_remove {
        format!("已移除 {} 并写入配置", shown)
    } else {
        format!("✓ 已启用 {} 并写入配置", shown)
    })
}

pub fn toggle_all_models_for_sub(
    app: &AppState,
    agent_id: &str,
    sub_id: &str,
) -> Result<String, String> {
    let mut plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    let sub = app.find_sub(sub_id).ok_or("未知订阅")?;
    if !plan.enabled {
        return Ok(String::new());
    }
    let selected = sub
        .models
        .iter()
        .filter(|m| {
            plan.bindings
                .iter()
                .any(|b| b.sub_id == sub_id && b.model_id == m.id)
        })
        .count();
    let msg;
    if selected < sub.models.len() {
        for m in &sub.models {
            if !plan
                .bindings
                .iter()
                .any(|b| b.sub_id == sub_id && b.model_id == m.id)
            {
                plan.bindings.push(AgentBinding {
                    sub_id: sub_id.to_string(),
                    model_id: m.id.clone(),
                });
            }
        }
        if plan.default_binding.model_id.is_empty() && !plan.bindings.is_empty() {
            plan.default_binding = plan.bindings[0].clone();
        }
        msg = format!(
            "✓ 已开启「{}」全部 {} 个模型并写入配置",
            sub.name,
            sub.models.len()
        );
    } else {
        plan.bindings.retain(|b| b.sub_id != sub_id);
        if plan.default_binding.sub_id == sub_id {
            plan.default_binding = plan.bindings.first().cloned().unwrap_or_default();
        }
        msg = format!("已取消「{}」全部模型并写入配置", sub.name);
    }
    save_plan(app, &plan);
    if let Err(e) = setup_copy(app, agent_id, &plan) {
        return Ok(e);
    }
    Ok(msg)
}

pub fn move_model_binding(
    app: &AppState,
    agent_id: &str,
    from: usize,
    to: usize,
) -> Result<String, String> {
    let mut plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    if !plan.enabled || from >= plan.bindings.len() || to >= plan.bindings.len() || from == to {
        return Ok(String::new());
    }
    let moved = plan.bindings.remove(from);
    let model_id = moved.model_id.clone();
    plan.bindings.insert(to, moved);
    save_plan(app, &plan);
    if let Err(e) = setup_copy(app, agent_id, &plan) {
        return Ok(e);
    }
    Ok(format!("✓ 已调整 {} 顺序并写入配置", model_id))
}

pub fn set_default_model(
    app: &AppState,
    agent_id: &str,
    sub_id: &str,
    model_id: &str,
) -> Result<String, String> {
    let mut plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    if !plan.enabled {
        return Ok(String::new());
    }
    plan.default_binding = AgentBinding {
        sub_id: sub_id.to_string(),
        model_id: model_id.to_string(),
    };
    save_plan(app, &plan);
    if let Err(e) = setup_copy(app, agent_id, &plan) {
        return Ok(e);
    }
    let shown = app
        .find_sub(sub_id)
        .and_then(|s| s.models.iter().find(|m| m.id == model_id).map(|m| m.display_name_for_user().to_string()))
        .unwrap_or_else(|| model_id.to_string());
    Ok(format!("★ 默认主模型已设为 {} 并写入配置", shown))
}

pub fn preview_agent_config(app: &AppState, agent_id: &str) -> String {
    let plan = match app.find_plan(agent_id) {
        Some(p) => p,
        None => return String::new(),
    };
    let mut copy = plan;
    copy.gateway_port = gateway_port(app);
    let subs = app.subs();
    let ctx = plan_ctx(app, &copy, &subs);
    agents::preview_config(agent_id, &ctx)
}

pub fn sync_agent_config(app: &AppState, agent_id: &str) -> Result<String, String> {
    let plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    if !plan.enabled {
        return Ok(String::new());
    }
    match setup_copy(app, agent_id, &plan) {
        Ok(m) => Ok(format!("✓ {}", m)),
        Err(e) => Ok(e),
    }
}

// ---------- subscription operations ----------

#[allow(clippy::too_many_arguments)]
pub fn save_subscription(
    app: &AppState,
    sub_id: &str,
    provider_id: &str,
    name: &str,
    endpoint: &str,
    quota_endpoint: &str,
    api_key: &str,
    team_id: &str,
    project_id: &str,
    refresh_minutes: i32,
    quota_mode_str: &str,
    protocol_str: &str,
    show_in_floating: bool,
) -> (Option<String>, String) {
    state::save_subscription(
        app,
        sub_id,
        provider_id,
        name,
        endpoint,
        quota_endpoint,
        api_key,
        team_id,
        project_id,
        refresh_minutes,
        quota_mode_str,
        protocol_str,
        show_in_floating,
    )
}

pub fn delete_subscription(app: &AppState, sub_id: &str) -> String {
    state::delete_subscription(app, sub_id)
}

pub fn toggle_subscription_floating(app: &AppState, sub_id: &str) -> String {
    state::toggle_subscription_floating(app, sub_id)
}

pub fn update_model_limits(
    app: &AppState,
    sub_id: &str,
    model_id: &str,
    ctx_k: i32,
    out_k: i32,
) -> String {
    let mut sub = match app.find_sub(sub_id) {
        Some(s) => s,
        None => return String::new(),
    };
    if let Some(m) = sub.models.iter_mut().find(|m| m.id == model_id) {
        m.context_limit_k = ctx_k;
        m.max_output_tokens_k = out_k;
        update_sub(app, &sub);
        return with_refreshed_agents(app, format!("✓ 已更新 {} 上下文/输出上限", model_id));
    }
    String::new()
}

/// 更新模型的显示名称（空字符串表示恢复为默认，即回退展示模型 ID）。
pub fn update_model_display_name(app: &AppState, sub_id: &str, model_id: &str, display_name: &str) -> String {
    let mut sub = match app.find_sub(sub_id) {
        Some(s) => s,
        None => return String::new(),
    };
    if let Some(m) = sub.models.iter_mut().find(|m| m.id == model_id) {
        m.display_name = display_name.trim().to_string();
        let shown = if m.display_name.is_empty() { model_id.to_string() } else { m.display_name.clone() };
        update_sub(app, &sub);
        return with_refreshed_agents(app, format!("✓ 已更新 {} 显示名称", shown));
    }
    String::new()
}

pub fn toggle_model_modality(
    app: &AppState,
    sub_id: &str,
    model_id: &str,
    modality: &str,
) -> String {
    let mut sub = match app.find_sub(sub_id) {
        Some(s) => s,
        None => return String::new(),
    };
    if let Some(m) = sub.models.iter_mut().find(|m| m.id == model_id) {
        if let Some(pos) = m.input_modalities.iter().position(|x| x == modality) {
            if m.input_modalities.len() > 1 {
                m.input_modalities.remove(pos);
            }
        } else {
            m.input_modalities.push(modality.to_string());
        }
        update_sub(app, &sub);
        return with_refreshed_agents(app, format!("✓ 已更新 {} 输入模态", model_id));
    }
    String::new()
}

pub fn toggle_model_reasoning(app: &AppState, sub_id: &str, model_id: &str, level: &str) -> String {
    let mut sub = match app.find_sub(sub_id) {
        Some(s) => s,
        None => return String::new(),
    };
    if let Some(m) = sub.models.iter_mut().find(|m| m.id == model_id) {
        if let Some(pos) = m.reasoning_levels.iter().position(|x| x == level) {
            m.reasoning_levels.remove(pos);
        } else {
            m.reasoning_levels.push(level.to_string());
        }
        update_sub(app, &sub);
        return with_refreshed_agents(app, format!("✓ 已更新 {} 思考强度", model_id));
    }
    String::new()
}

pub fn remote_catalog_for_sub(app: &AppState, sub_id: &str) -> Vec<String> {
    app.fetched_models
        .lock()
        .ok()
        .and_then(|cache| {
            cache
                .get(sub_id)
                .map(|list| list.iter().map(|m| m.id.clone()).collect())
        })
        .unwrap_or_default()
}

pub fn add_models_to_sub(app: &AppState, sub_id: &str, model_ids: &[String]) -> String {
    let mut sub = match app.find_sub(sub_id) {
        Some(s) => s,
        None => return String::new(),
    };
    let cached_specs: Vec<ModelSpec> = app
        .fetched_models
        .lock()
        .ok()
        .and_then(|cache| cache.get(sub_id).cloned())
        .unwrap_or_default();
    let mut added = 0;
    for mid in model_ids {
        if sub.models.iter().any(|m| m.id == *mid) {
            continue;
        }
        let spec = cached_specs
            .iter()
            .find(|m| m.id == *mid)
            .cloned()
            .unwrap_or_else(|| ModelSpec::new(mid, 200, 16, &["text", "image"], &[]));
        sub.models.push(spec);
        added += 1;
    }
    if added > 0 {
        update_sub(app, &sub);
        return format!("✓ 已向 {} 添加 {} 个模型", sub.name, added);
    }
    String::new()
}

pub fn remove_models_from_sub(app: &AppState, sub_id: &str, model_ids: &[String]) -> String {
    let mut sub = match app.find_sub(sub_id) {
        Some(s) => s,
        None => return String::new(),
    };
    if model_ids.is_empty() {
        return String::new();
    }
    let before = sub.models.len();
    let mut last_removed = String::new();
    sub.models.retain(|m| {
        if model_ids.contains(&m.id) {
            last_removed = m.id.clone();
            false
        } else {
            true
        }
    });
    let removed = before - sub.models.len();
    if removed == 0 {
        return String::new();
    }
    update_sub(app, &sub);
    let changed_plans = {
        let mut changed_out = vec![];
        if let Ok(mut r) = app.router.write() {
            for plan in r.plans.iter_mut() {
                let mut changed = false;
                plan.bindings.retain(|b| {
                    let hit = b.sub_id == sub_id && model_ids.contains(&b.model_id);
                    if hit {
                        changed = true;
                    }
                    !hit
                });
                if plan.default_binding.sub_id == sub_id
                    && model_ids.contains(&plan.default_binding.model_id)
                {
                    plan.default_binding = plan.bindings.first().cloned().unwrap_or_default();
                    changed = true;
                }
                if changed {
                    changed_out.push(plan.clone());
                }
            }
        }
        changed_out
    };
    if let Ok(db) = app.db.lock() {
        for plan in &changed_plans {
            if let Err(e) = db.save_agent_plan(plan) {
                crate::logger::warn("aisub.db", &format!("保存 Agent 绑定失败: {}", e));
            }
        }
    }
    let msg = if removed == 1 {
        format!("✓ 已从 {} 移除模型 {}", sub.name, last_removed)
    } else {
        format!("✓ 已从 {} 移除 {} 个模型", sub.name, removed)
    };
    with_refreshed_agents(app, msg)
}

pub async fn fetch_remote_models(app: &AppState, sub_id: &str) -> Result<String, String> {
    let sub = app.find_sub(sub_id).ok_or("未知订阅")?;
    let models = state::fetch_remote_models(&sub).await?;
    let count = models.len();
    if let Ok(mut cache) = app.fetched_models.lock() {
        cache.insert(sub_id.to_string(), models);
    }
    Ok(format!("✓ 已从 /models 获取 {} 个模型", count))
}

pub async fn enrich_model_from_models_dev(app: &AppState, sub_id: &str, model_id: &str) -> String {
    if let Err(err) = app.models_dev.ensure_fresh().await {
        if app.models_dev.cached_count() == 0 {
            return format!("models.dev 拉取失败: {}", err);
        }
    }
    let mut sub = match app.find_sub(sub_id) {
        Some(s) => s,
        None => return String::new(),
    };
    if let Some(m) = sub.models.iter_mut().find(|m| m.id == model_id) {
        if let Some((matched_prov, matched_id)) = app.models_dev.enrich_for_provider(&sub.provider_id, m) {
            update_sub(app, &sub);
            let matched_label = if matched_prov.is_empty() {
                matched_id
            } else {
                format!("{} / {}", matched_prov, matched_id)
            };
            return with_refreshed_agents(
                app,
                format!(
                    "✓ 已从 models.dev 同步 {} 参数（匹配：{}）",
                    model_id, matched_label
                ),
            );
        }
        return format!("未在 models.dev 中找到 {} 的匹配项", model_id);
    }
    String::new()
}

// ---------- MCP ----------

fn mcp_list(app: &AppState) -> Vec<Value> {
    app.db
        .lock()
        .ok()
        .and_then(|db| db.load_mcp_servers().ok())
        .unwrap_or_default()
}

pub fn mcp_servers(app: &AppState) -> Vec<Value> {
    mcp_list(app)
}

fn enabled_mcp_for(app: &AppState, agent_id: &str) -> Vec<Value> {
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

fn sync_mcp_to_agent(app: &AppState, agent_id: &str) -> Result<(), String> {
    let plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    if !plan.enabled {
        return Ok(());
    }
    agents::sync_mcp(agent_id, &enabled_mcp_for(app, agent_id))
}

pub fn save_mcp_server(
    app: &AppState,
    mcp_id: &str,
    name: &str,
    transport: &str,
    desc: &str,
) -> String {
    let name = name.trim();
    let transport = transport.trim();
    let desc = desc.trim();
    if name.is_empty() || transport.is_empty() {
        return "⚠ 请填写 MCP 名称和命令/地址".into();
    }
    let mut list = mcp_list(app);
    if mcp_id.trim().is_empty() {
        let id = format!("mcp-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let map = json!({
            "id": id, "name": name, "transport": transport, "desc": desc, "targets": {}
        });
        list.push(map.clone());
        if let Ok(db) = app.db.lock() {
            let _ = db.save_mcp_server(&map);
        }
        return format!("✓ 已添加 MCP「{}」", name);
    }
    for map in list.iter_mut() {
        if map.get("id").and_then(|v| v.as_str()) == Some(mcp_id) {
            map["name"] = json!(name);
            map["transport"] = json!(transport);
            map["desc"] = json!(desc);
            if let Ok(db) = app.db.lock() {
                let _ = db.save_mcp_server(map);
            }
            let targets = map.get("targets").cloned().unwrap_or(json!({}));
            for plan in app.plans() {
                if plan.enabled
                    && targets
                        .get(&plan.agent_id)
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                {
                    let _ = sync_mcp_to_agent(app, &plan.agent_id);
                }
            }
            return format!("✓ 已更新 MCP「{}」", name);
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
    let targets = target.get("targets").cloned().unwrap_or(json!({}));
    for plan in app.plans() {
        if plan.enabled
            && targets
                .get(&plan.agent_id)
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
        {
            let _ = sync_mcp_to_agent(app, &plan.agent_id);
        }
    }
    format!("已删除 MCP「{}」", name)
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
        let name = map
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let plan_enabled = app.find_plan(agent_id).map(|p| p.enabled).unwrap_or(false);
        if plan_enabled {
            match sync_mcp_to_agent(app, agent_id) {
                Ok(_) => {
                    return if next {
                        format!("✓ 已启用 MCP「{}」并写入配置", name)
                    } else {
                        format!("已禁用 MCP「{}」并更新配置", name)
                    }
                }
                Err(e) => return format!("⚠ MCP 同步失败: {}", e),
            }
        }
        return format!("✓ 已更新 MCP「{}」同步目标", name);
    }
    String::new()
}

pub fn scan_mcp(app: &AppState) -> String {
    let mut list = mcp_list(app);
    let mut discovered = 0;
    let mut added = 0;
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
            if let Some(map) = list.iter_mut().find(|m| {
                m.get("name")
                    .and_then(|v| v.as_str())
                    .map(|n| n.eq_ignore_ascii_case(&name))
                    .unwrap_or(false)
            }) {
                let mut targets = map.get("targets").cloned().unwrap_or(json!({}));
                if !targets.is_object() {
                    targets = json!({});
                }
                if targets.get(&ag.id).is_none() || enabled {
                    targets[&ag.id] = json!(enabled);
                    map["targets"] = targets;
                    if let Ok(db) = app.db.lock() {
                        let _ = db.save_mcp_server(map);
                    }
                }
            } else {
                let id = format!("mcp-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
                let map = json!({
                    "id": id,
                    "name": name,
                    "transport": transport,
                    "desc": format!("扫描自 {}", ag.display_name),
                    "targets": { ag.id.clone(): enabled }
                });
                list.push(map.clone());
                if let Ok(db) = app.db.lock() {
                    let _ = db.save_mcp_server(&map);
                }
                added += 1;
            }
        }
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
        if !plan.enabled {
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
        format!("✓ 已将 MCP 服务器同步写入 {} 个已启用 Agent", synced)
    }
}

// ---------- Skills ----------

fn skills_list(app: &AppState) -> Vec<Value> {
    let mut list = app
        .db
        .lock()
        .ok()
        .and_then(|db| db.load_skills().ok())
        .unwrap_or_default();
    for item in &mut list {
        if let Some(id) = item
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
        {
            let ver = skills::skill_version(&id);
            if !ver.is_empty() {
                item["version"] = json!(ver);
            }
        }
    }
    list
}

pub fn skills_model(app: &AppState) -> Vec<Value> {
    skills_list(app)
}

pub fn skill_agents_model() -> Vec<Value> {
    skills::skill_agents()
}

pub fn scan_skills(app: &AppState) -> String {
    let existing = skills_list(app);
    let scan = skills::scan_and_migrate(&existing);
    let mut seen = std::collections::HashSet::new();
    for v in &scan.skills {
        if let Ok(db) = app.db.lock() {
            let _ = db.save_skill(v);
        }
        if let Some(id) = v.get("id").and_then(|x| x.as_str()) {
            seen.insert(id.to_string());
        }
    }
    for old in &existing {
        let id = old.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if !seen.contains(id) {
            if let Ok(db) = app.db.lock() {
                let _ = db.delete_skill(id);
            }
        }
    }
    format!(
        "✓ 扫描完成：共 {} 个 Skill（本次迁移并链接 {} 个）",
        scan.discovered, scan.migrated
    )
}

pub fn toggle_skill_target(app: &AppState, skill_id: &str, agent_id: &str) -> String {
    let mut list = skills_list(app);
    for map in list.iter_mut() {
        if map.get("id").and_then(|v| v.as_str()) != Some(skill_id) {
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
        if let Err(e) = skills::set_enabled_for_agent(skill_id, agent_id, next) {
            return format!("⚠ {}", e);
        }
        targets[agent_id] = json!(next);
        map["targets"] = targets;
        if let Ok(db) = app.db.lock() {
            let _ = db.save_skill(map);
        }
        let name = map
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        return if next {
            format!("✓ 已为该 Agent 链接 Skill「{}」", name)
        } else {
            format!("已取消该 Agent 的 Skill「{}」链接", name)
        };
    }
    String::new()
}

pub fn delete_skill(app: &AppState, skill_id: &str) -> String {
    let valid_id = match skills::validate_skill_id(skill_id) {
        Ok(id) => id,
        Err(e) => return format!("⚠ {}", e),
    };
    let list = skills_list(app);
    let Some(found) = list
        .iter()
        .find(|m| m.get("id").and_then(|v| v.as_str()) == Some(valid_id))
    else {
        return format!("⚠ 未找到 Skill「{}」", valid_id);
    };
    let name = found
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(valid_id)
        .to_string();
    if let Err(e) = skills::delete_skill_files(valid_id) {
        return format!("⚠ {}", e);
    }
    if let Ok(db) = app.db.lock() {
        if let Err(e) = db.delete_skill(valid_id) {
            crate::logger::warn("aisub.db", &format!("删除 Skill 记录失败: {}", e));
        }
    }
    format!("已删除 Skill「{}」", name)
}

pub async fn search_skills(query: &str) -> Result<Vec<Value>, String> {
    skills::search_skills_sh(query).await
}

pub fn install_skills(app: &AppState, items: &[Value]) -> String {
    let (installed, errors) = skills::install_skills(items);
    let _ = scan_skills(app);
    if let Some(first) = errors.first() {
        format!("⚠ 已安装 {} 个，失败: {}", installed, first)
    } else {
        format!("✓ 已安装 {} 个 Skill 至 ~/.ai-sub-switch/skills", installed)
    }
}

pub fn check_skill_updates(app: &AppState) -> String {
    let list = skills_list(app);
    if list.is_empty() {
        return "暂无本地 Skill，请先扫描或从 skills.sh 安装".into();
    }
    let (updatable, err) = skills::check_updates(&list);
    let set: std::collections::HashSet<String> = updatable.iter().cloned().collect();
    for map in &list {
        let id = map.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let mut next = map.clone();
        next["updateAvailable"] = json!(set.contains(id));
        if let Ok(db) = app.db.lock() {
            let _ = db.save_skill(&next);
        }
    }
    if !err.is_empty() && updatable.is_empty() {
        format!("⚠ 检查更新失败: {}", err)
    } else if updatable.is_empty() {
        "✓ 所有 Git Skill 均为最新版本".into()
    } else {
        format!("发现 {} 个 Skill 有可用更新", updatable.len())
    }
}

pub fn update_skills(app: &AppState, ids: &[String]) -> String {
    if ids.is_empty() {
        return "当前没有待更新的 Skill".into();
    }
    let (updated, errors) = skills::update_skills(ids);
    let _ = scan_skills(app);
    let failed_ids: std::collections::HashSet<&str> =
        errors.iter().filter_map(|e| e.split(':').next()).collect();
    let updated_set: std::collections::HashSet<&str> = ids
        .iter()
        .map(String::as_str)
        .filter(|id| !failed_ids.contains(*id))
        .collect();
    if !updated_set.is_empty() {
        let list = skills_list(app);
        for mut map in list {
            let id = map.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if updated_set.contains(id) {
                map["updateAvailable"] = json!(false);
                if let Ok(db) = app.db.lock() {
                    let _ = db.save_skill(&map);
                }
            }
        }
    }
    if let Some(first) = errors.first() {
        format!("⚠ 已更新 {} 个，失败: {}", updated, first)
    } else {
        format!("✓ 已更新 {} 个 Skill", updated)
    }
}

// ---------- analytics / logs ----------

pub fn logs(app: &AppState, limit: i64) -> Vec<Value> {
    app.db
        .lock()
        .ok()
        .and_then(|db| db.load_usage_logs(limit).ok())
        .unwrap_or_default()
}

pub fn logs_page(
    app: &AppState,
    agent_filter: &str,
    range: &str,
    page: i64,
    page_size: i64,
) -> Value {
    let today = chrono::Local::now();
    let today_str = today.format("%Y-%m-%d").to_string();
    let cutoff_str: Option<String> = match range {
        "today" => Some(today_str.clone()),
        "all" => None,
        other => {
            let d = other.parse::<i64>().unwrap_or(30).max(1);
            Some(
                (today - chrono::Duration::days(d - 1))
                    .format("%Y-%m-%d")
                    .to_string(),
            )
        }
    };

    let mut agent_names: Vec<String> = vec![];
    if !agent_filter.is_empty() && agent_filter != "all" && agent_filter != "全部" {
        let low = agent_filter.to_lowercase();
        agent_names.push(agent_filter.to_string());
        if let Some(desc) = crate::agents::agent_by_id(&low) {
            agent_names.push(desc.id.to_string());
            agent_names.push(desc.display_name.to_string());
        } else if let Some(desc) = crate::agents::builtin_agents()
            .into_iter()
            .find(|a| a.display_name.eq_ignore_ascii_case(agent_filter))
        {
            agent_names.push(desc.id.to_string());
            agent_names.push(desc.display_name.to_string());
        }
    }

    let safe_size = page_size.clamp(1, 200);
    let safe_page = page.max(1);
    let offset = (safe_page - 1).saturating_mul(safe_size);

    let (items, total) = app
        .db
        .lock()
        .ok()
        .and_then(|db| {
            db.load_usage_logs_page(
                &agent_names,
                cutoff_str.as_deref(),
                &today_str,
                safe_size,
                offset,
            )
            .ok()
        })
        .unwrap_or_default();

    json!({
        "items": items,
        "total": total,
    })
}

pub fn analytics(app: &AppState, agent_filter: &str, metric_idx: i32, range: &str) -> Value {
    let all = logs(app, 100000);
    compute_analytics(&all, agent_filter, metric_idx, range)
}

pub fn clear_logs(app: &AppState) -> String {
    match app.db.lock().map(|db| db.clear_usage_logs()) {
        Ok(Ok(_)) => {
            app.emit_usage_updated(Value::Null);
            "✓ 已清空统计与请求日志".into()
        }
        _ => "清空统计失败，请检查日志".into(),
    }
}

// ---------- settings ----------

pub fn get_setting(app: &crate::state::AppInner, key: &str) -> Option<String> {
    app.db
        .lock()
        .ok()
        .map(|db| db.get_setting(key, ""))
        .filter(|v| !v.is_empty())
}

fn setting(app: &AppState, key: &str, default_val: &str) -> String {
    app.db
        .lock()
        .ok()
        .map(|db| db.get_setting(key, default_val))
        .unwrap_or_else(|| default_val.to_string())
}

pub fn set_setting(app: &AppState, key: &str, value: &str) {
    if let Ok(db) = app.db.lock() {
        let _ = db.set_setting(key, value);
    }
    if key == "quotaDisplayMode"
        || key == "widgetBarWidthStyle"
        || key == "widgetSubOrder"
        || key == "widgetSubSelected"
    {
        app.emit_subscriptions_updated();
    }
}

pub fn get_settings(app: &AppState) -> Value {
    json!({
        "quotaDisplayMode": setting(app, "quotaDisplayMode", "used"),
        "widgetBarWidthStyle": setting(app, "widgetBarWidthStyle", "fullWidth"),
        "widgetSubOrder": serde_json::from_str::<Value>(&setting(app, "widgetSubOrder", "[]")).unwrap_or_else(|_| json!([])),
        "widgetSubSelected": serde_json::from_str::<Value>(&setting(app, "widgetSubSelected", "[]")).unwrap_or_else(|_| json!([])),
        "launchAtLogin": setting(app, "launchAtLogin", "false") == "true",
        "silentStart": setting(app, "silentStart", "false") == "true",
        "gatewayAutoStart": setting(app, "gatewayAutoStart", "false") == "true",
        "gatewayPort": setting(app, "gatewayPort", "18080").parse::<u16>().unwrap_or(18080),
        "settingsCategory": setting(app, "settingsCategory", "1").parse::<i32>().unwrap_or(1),
        "winWidgetMode": setting(app, "winWidgetMode", "0").parse::<i32>().unwrap_or(0),
        "floatAlwaysOnTop": setting(app, "floatAlwaysOnTop", "1"),
        "floatOpacity": setting(app, "floatOpacity", "1").parse::<f64>().unwrap_or(1.0),
        "floatVisible": setting(app, "floatVisible", "true") == "true",
        "themeMode": setting(app, "themeMode", "dark"),
        "lightPreset": setting(app, "lightPreset", "default"),
        "darkPreset": setting(app, "darkPreset", "default"),
        "highContrast": setting(app, "highContrast", "false") == "true",
        "customAccent": setting(app, "customAccent", ""),
        "logDir": crate::paths::logs_dir().to_string_lossy().to_string(),
        "logFile": crate::paths::log_file_path().to_string_lossy().to_string(),
        "backupDir": crate::paths::backups_dir().to_string_lossy().to_string(),
        "centralSkillsDir": crate::paths::central_skills_dir().to_string_lossy().to_string(),
        "gatewayRunning": app.gateway.is_running(),
        "gatewayActivePort": gateway_port(app),
    })
}

pub fn set_setting_value(app: &AppState, key: &str, value: &str) -> String {
    if key == "launchAtLogin" {
        if let Err(e) = crate::autostart::set_launch_at_login(value == "true") {
            return format!("⚠ 无法设置开机启动: {}", e);
        }
    }
    set_setting(app, key, value);
    if key == "gatewayAutoStart" {
        if value == "true" {
            if !app.gateway.is_running() {
                let port = gateway_port(app);
                app.gateway.start(port, app.clone(), app.models_dev.clone());
            }
        } else {
            app.gateway.stop();
        }
    }
    // The desktop-companion "show float widget" switch controls the float
    // window immediately (same as the header toggle), not just at next launch.
    if key == "floatVisible" {
        if let Some(handle) = app.app_handle.get() {
            use tauri::Manager;
            if value == "true" {
                if handle.get_webview_window("float").is_none() {
                    let _ = crate::create_float_window(handle, app);
                } else if let Some(w) = handle.get_webview_window("float") {
                    let _ = w.show();
                }
            } else if let Some(w) = handle.get_webview_window("float") {
                let _ = w.hide();
            }
        }
    }
    // Theme-affecting settings must refresh every window (float widget lives
    // in a separate webview that never sees the main window's local events).
    if key.starts_with("theme") || key.contains("Preset") || key == "highContrast" || key == "customAccent" {
        app.emit_theme_changed();
    }
    String::new()
}

pub fn set_gateway_port(app: &AppState, port: u16) -> String {
    let port = if port < 1024 { 18080 } else { port };
    let was_running = app.gateway.is_running();
    app.gateway.port.store(port, Ordering::SeqCst);
    set_setting(app, "gatewayPort", &port.to_string());
    if was_running {
        app.gateway.stop();
        let _ = app.gateway.start(port, app.clone(), app.models_dev.clone());
    }
    with_refreshed_agents(app, format!("✓ 路由端口已设为 {}", port))
}

pub fn gateway_toggle(app: &AppState) -> String {
    if app.gateway.is_running() {
        app.gateway.stop();
        "路由已停止".into()
    } else {
        let port = gateway_port(app);
        app.gateway.start(port, app.clone(), app.models_dev.clone());
        format!("✓ 路由已开启（127.0.0.1:{}）", port)
    }
}

pub fn gateway_start(app: &AppState) -> String {
    if app.gateway.is_running() {
        return String::new();
    }
    let port = gateway_port(app);
    app.gateway.start(port, app.clone(), app.models_dev.clone());
    format!("✓ 路由已开启（127.0.0.1:{}）", port)
}

pub fn gateway_stop(app: &AppState) -> String {
    if !app.gateway.is_running() {
        return String::new();
    }
    app.gateway.stop();
    "路由已停止".into()
}

pub fn icon_data_uri(app: &AppState, name: &str, color_hex: &str) -> String {
    let svg = match app.icon_svg(name) {
        Some(s) => s,
        None => return String::new(),
    };
    let svg = svg.replace("currentColor", color_hex);
    format!("data:image/svg+xml;utf8,{}", percent_encode(&svg))
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}
