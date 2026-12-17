//! Agent plan operations: enabling agents, route mode, env, model bindings.

use super::common::{gateway_port, plan_ctx, save_plan, save_plan_local, setup_copy};
use crate::agents;
use crate::model::AgentBinding;
use crate::state::AppState;
use std::collections::BTreeMap;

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
                save_plan_local(app, &plan);
                match crate::ops::mcp::sync_enabled_mcp_if_any(app, agent_id) {
                    Ok(()) => Ok(format!("✓ 已启用 {}（已备份原配置）", name)),
                    Err(e) => Ok(format!(
                        "✓ 已启用 {}（已备份原配置；MCP 同步提示: {}）",
                        name, e
                    )),
                }
            }
            Err(e) => Err(e),
        }
    } else {
        plan.enabled = false;
        save_plan_local(app, &plan);
        match agents::restore(agent_id) {
            Ok(_) => {
                // Restoring the proxy config may rewrite the file that also holds
                // MCP entries, so reapply the independently managed selections.
                match crate::ops::mcp::sync_enabled_mcp_if_any(app, agent_id) {
                    Ok(()) => Ok(format!("↺ 已停用 {} 并还原原配置", name)),
                    Err(e) => Ok(format!("↺ 已停用 {}（还原提示: {}）", name, e)),
                }
            }
            Err(e) => Ok(format!("↺ 已停用 {}（还原提示: {}）", name, e)),
        }
    }
}

pub fn set_lock_auxiliary_model(
    app: &AppState,
    agent_id: &str,
    enabled: bool,
) -> Result<String, String> {
    let agent = agents::registry().get(agent_id).ok_or("未知 Agent")?;
    if !agent.supports_auxiliary_model_lock() {
        return Err("该 Agent 不支持锁定辅助模型".into());
    }
    let mut plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    if plan.lock_auxiliary_model == enabled {
        return Ok(String::new());
    }
    plan.lock_auxiliary_model = enabled;
    save_plan(app, &plan);
    if enabled {
        Ok("✓ 已开启锁定辅助模型。单轮小请求里的后台任务会改到当前活跃模型".into())
    } else {
        Ok("✓ 已关闭锁定辅助模型，后台请求不再拦截".into())
    }
}

pub fn set_agent_route_mode(app: &AppState, agent_id: &str, mode: &str) -> Result<String, String> {
    let mut plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    if plan.route_mode == mode {
        return Ok(String::new());
    }
    plan.route_mode = mode.to_string();
    save_plan(app, &plan);
    let label = if mode == "proxy" {
        "本地路由"
    } else {
        "直写配置"
    };
    if plan.enabled {
        let _ = setup_copy(app, agent_id, &plan);
        Ok(format!("✓ 已切换为「{}」模式并写入配置", label))
    } else {
        Ok(format!(
            "✓ 已切换为「{}」模式（启用 Agent 后写入配置）",
            label
        ))
    }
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
    // toast 统一展示显示名称，内部仍按模型 ID 匹配。
    let shown = app
        .find_sub(sub_id)
        .and_then(|s| {
            s.models
                .iter()
                .find(|m| m.id == model_id)
                .map(|m| m.display_name_for_user().to_string())
        })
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
            // 级联清理该绑定的思考档位映射，避免残留孤儿条目。
            plan.thinking_level_mappings
                .remove(&format!("{}::{}", sub_id, model_id));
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
    if !plan.enabled {
        return Ok(if is_remove {
            format!("已移除 {}（启用 Agent 后生效）", shown)
        } else {
            format!("✓ 已预选 {}（启用 Agent 后写入配置）", shown)
        });
    }
    if let Err(e) = setup_copy(app, agent_id, &plan) {
        return Ok(e);
    }
    Ok(if is_remove {
        format!("已移除 {} 并写入配置", shown)
    } else {
        format!("✓ 已启用 {} 并写入配置", shown)
    })
}

/// 保存某 Agent 的思考档位映射（桑基图编辑结果）。
///
/// 校验：Agent 存在且声明了思考档位；每个 `bindingKey` 必须对应当前绑定；每个 `tierId` 必须
/// 在该 Agent 的档位清单内；每个 `optionId` 必须属于目标模型当前的 `reasoningLevels`。
/// 保存后级联清理失效条目、持久化，并经 `with_refreshed_agents` 触发启用中 Agent 的配置重写，
/// 使配置投影（如 Antigravity 的能力声明）立即生效。
pub fn set_thinking_level_mappings(
    app: &AppState,
    agent_id: &str,
    mappings: BTreeMap<String, BTreeMap<String, String>>,
) -> Result<String, String> {
    let agent = agents::registry().get(agent_id).ok_or("未知 Agent")?;
    let tiers = agent.thinking_tiers();
    if tiers.is_empty() {
        return Err("该 Agent 不支持思考档位映射".into());
    }
    let plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    let valid_tiers: std::collections::HashSet<&str> =
        tiers.iter().map(|t| t.id.as_str()).collect();
    let valid_bindings: std::collections::HashSet<String> = plan
        .bindings
        .iter()
        .map(|b| format!("{}::{}", b.sub_id, b.model_id))
        .collect();

    let mut cleaned: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for (binding_key, tier_map) in &mappings {
        if !valid_bindings.contains(binding_key) {
            continue; // 已解绑的模型：静默丢弃
        }
        let Some((sub_id, model_id)) = binding_key.split_once("::") else {
            continue;
        };
        let Some(sub) = app.find_sub(sub_id) else {
            continue;
        };
        let Some(levels) = sub
            .models
            .iter()
            .find(|m| m.id == model_id)
            .map(|m| m.reasoning_levels.clone())
        else {
            continue;
        };
        let mut entry: BTreeMap<String, String> = BTreeMap::new();
        for (tier_id, option_id) in tier_map {
            if valid_tiers.contains(tier_id.as_str()) && levels.iter().any(|l| l == option_id) {
                entry.insert(tier_id.clone(), option_id.clone());
            }
        }
        if !entry.is_empty() {
            cleaned.insert(binding_key.clone(), entry);
        }
    }

    let mut plan = plan;
    plan.thinking_level_mappings = cleaned;
    save_plan(app, &plan);
    Ok(super::common::with_refreshed_agents(
        app,
        "✓ 已保存思考档位映射".to_string(),
    ))
}

/// 级联清理指向已失效 `optionId` 的映射条目（订阅池移除某档位时调用）。
/// 返回是否有改动。
pub fn prune_thinking_mappings_for_level(
    app: &AppState,
    sub_id: &str,
    model_id: &str,
    removed_level: &str,
) -> bool {
    let binding_key = format!("{}::{}", sub_id, model_id);
    let mut changed = false;
    for plan in app.plans() {
        let mut p = plan.clone();
        if let Some(entry) = p.thinking_level_mappings.get_mut(&binding_key) {
            let before = entry.len();
            entry.retain(|_, v| v != removed_level);
            if entry.len() != before {
                changed = true;
                if entry.is_empty() {
                    p.thinking_level_mappings.remove(&binding_key);
                }
                save_plan(app, &p);
            }
        }
    }
    changed
}

pub fn toggle_all_models_for_sub(
    app: &AppState,
    agent_id: &str,
    sub_id: &str,
) -> Result<String, String> {
    let mut plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    let sub = app.find_sub(sub_id).ok_or("未知订阅")?;
    let selected = sub
        .models
        .iter()
        .filter(|m| {
            plan.bindings
                .iter()
                .any(|b| b.sub_id == sub_id && b.model_id == m.id)
        })
        .count();

    let is_select_all = selected < sub.models.len();
    if is_select_all {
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
    } else {
        plan.bindings.retain(|b| b.sub_id != sub_id);
        plan.thinking_level_mappings
            .retain(|key, _| key.split_once("::").is_some_and(|(sid, _)| sid != sub_id));
        if plan.default_binding.sub_id == sub_id {
            plan.default_binding = plan.bindings.first().cloned().unwrap_or_default();
        }
    }
    save_plan(app, &plan);
    if !plan.enabled {
        return Ok(if is_select_all {
            format!(
                "✓ 已预选「{}」全部 {} 个模型（启用 Agent 后写入配置）",
                sub.name,
                sub.models.len()
            )
        } else {
            format!("已取消「{}」全部模型（启用 Agent 后生效）", sub.name)
        });
    }
    if let Err(e) = setup_copy(app, agent_id, &plan) {
        return Ok(e);
    }
    Ok(if is_select_all {
        format!(
            "✓ 已开启「{}」全部 {} 个模型并写入配置",
            sub.name,
            sub.models.len()
        )
    } else {
        format!("已取消「{}」全部模型并写入配置", sub.name)
    })
}

pub fn move_model_binding(
    app: &AppState,
    agent_id: &str,
    from: usize,
    to: usize,
) -> Result<String, String> {
    let mut plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    if from >= plan.bindings.len() || to >= plan.bindings.len() || from == to {
        return Ok(String::new());
    }
    let moved = plan.bindings.remove(from);
    let model_id = moved.model_id.clone();
    plan.bindings.insert(to, moved);
    save_plan(app, &plan);
    if !plan.enabled {
        return Ok(format!(
            "✓ 已调整 {} 顺序（启用 Agent 后写入配置）",
            model_id
        ));
    }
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
    plan.default_binding = AgentBinding {
        sub_id: sub_id.to_string(),
        model_id: model_id.to_string(),
    };
    save_plan(app, &plan);
    let shown = app
        .find_sub(sub_id)
        .and_then(|s| {
            s.models
                .iter()
                .find(|m| m.id == model_id)
                .map(|m| m.display_name_for_user().to_string())
        })
        .unwrap_or_else(|| model_id.to_string());
    if !plan.enabled {
        return Ok(format!(
            "★ 默认主模型已设为 {}（启用 Agent 后写入配置）",
            shown
        ));
    }
    if let Err(e) = setup_copy(app, agent_id, &plan) {
        return Ok(e);
    }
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
    let mcp_servers = super::mcp::enabled_mcp_for(app, agent_id);
    agents::preview_config_with_mcp(agent_id, &ctx, &mcp_servers)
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

pub fn read_agent_config_file(agent_id: &str) -> Result<crate::agents::CurrentConfigView, String> {
    agents::read_current_config(agent_id)
}

pub fn reset_agent_to_default(app: &AppState, agent_id: &str) -> Result<String, String> {
    let mut plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    let msg = agents::reset_to_factory_default(agent_id)?;
    if plan.enabled {
        plan.enabled = false;
        save_plan_local(app, &plan);
    }
    if !crate::ops::mcp::agent_installed(agent_id) {
        return Ok(format!("↺ {}", msg));
    }
    // Reset clears the proxy config (and any MCP merged into it); MCP selections
    // are independent of the proxy switch, so reapply them.
    match crate::ops::mcp::sync_enabled_mcp_if_any(app, agent_id) {
        Ok(()) => Ok(format!("↺ {}", msg)),
        Err(e) => Ok(format!("↺ {}（MCP 同步提示: {}）", msg, e)),
    }
}