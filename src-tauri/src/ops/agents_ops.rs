//! Agent plan operations: enabling agents, route mode, env, model bindings.
//!
//! Every plan mutation goes through [`super::common::edit_and_save_plan`] so the
//! change is applied to the live in-memory plan under `db -> router` locking and
//! persisted in the same critical section. File side effects (config
//! regeneration, ENV writes, factory restore) run after the seam; when they
//! fail the caller rolls its own fields back through a second seam call.

use super::common::{edit_and_save_plan, gateway_port, plan_ctx, setup_copy};
use crate::agents;
use crate::model::AgentBinding;
use crate::state::AppState;
use std::collections::BTreeMap;

pub fn toggle_agent_enabled(app: &AppState, agent_id: &str) -> Result<String, String> {
    let name = agents::agent_by_id(agent_id)
        .map(|a| a.display_name)
        .unwrap_or_else(|| agent_id.to_string());
    // Enable/disable is device-local state, so it never marks the cloud sync
    // payload dirty.
    let Some((plan, previous_enabled)) =
        edit_and_save_plan(app, agent_id, false, |_subs, p| {
            let previous = p.enabled;
            p.enabled = !p.enabled;
            Ok(Some(previous))
        })?
    else {
        return Ok(String::new());
    };
    if plan.enabled {
        if let Err(e) = setup_copy(app, agent_id, &plan) {
            // Never leave memory/DB claiming an enabled agent whose config
            // file was not written.
            let _ = edit_and_save_plan(app, agent_id, false, |_subs, p| {
                p.enabled = previous_enabled;
                Ok(Some(()))
            });
            return Err(e);
        }
        match crate::ops::mcp::sync_enabled_mcp_if_any(app, agent_id) {
            Ok(()) => Ok(format!("✓ 已启用 {}（已备份原配置）", name)),
            Err(e) => Ok(format!(
                "✓ 已启用 {}（已备份原配置；MCP 同步提示: {}）",
                name, e
            )),
        }
    } else {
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
    match edit_and_save_plan(app, agent_id, true, |_subs, p| {
        if p.lock_auxiliary_model == enabled {
            return Ok(None);
        }
        p.lock_auxiliary_model = enabled;
        Ok(Some(()))
    })? {
        None => Ok(String::new()),
        Some(_) if enabled => {
            Ok("✓ 已开启锁定辅助模型。单轮小请求里的后台任务会改到当前活跃模型".into())
        }
        Some(_) => Ok("✓ 已关闭锁定辅助模型，后台请求不再拦截".into()),
    }
}

pub fn set_agent_route_mode(app: &AppState, agent_id: &str, mode: &str) -> Result<String, String> {
    if mode != "proxy" && mode != "direct" {
        return Err(format!("不支持的路由模式: {}", mode));
    }
    let label = if mode == "proxy" {
        "本地路由"
    } else {
        "直写配置"
    };
    let Some((plan, previous_mode)) = edit_and_save_plan(app, agent_id, true, |_subs, p| {
        if p.route_mode == mode {
            return Ok(None);
        }
        let previous = p.route_mode.clone();
        p.route_mode = mode.to_string();
        Ok(Some(previous))
    })?
    else {
        return Ok(String::new());
    };
    if plan.enabled {
        if let Err(e) = setup_copy(app, agent_id, &plan) {
            let _ = edit_and_save_plan(app, agent_id, true, |_subs, p| {
                p.route_mode = previous_mode;
                Ok(Some(()))
            });
            return Err(e);
        }
        Ok(format!("✓ 已切换为「{}」模式并写入配置", label))
    } else {
        Ok(format!(
            "✓ 已切换为「{}」模式（启用 Agent 后写入配置）",
            label
        ))
    }
}

pub(crate) fn validate_agent_env_map(
    env: BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    crate::agents::env_policy::validate_env_map(env)
}

pub fn save_agent_env(
    app: &AppState,
    agent_id: &str,
    env: BTreeMap<String, String>,
) -> Result<String, String> {
    if agent_id != "claude" {
        return Err("仅 Claude Code 支持自定义 ENV".into());
    }
    let Some((plan, (previous_env, normalized))) =
        edit_and_save_plan(app, agent_id, true, |_subs, p| {
            let previous = p.env.clone();
            let mut resolved = BTreeMap::new();
            for (key, value) in env {
                if value == crate::util::MASKED_SECRET_VALUE {
                    let original = previous
                        .get(&key)
                        .cloned()
                        .ok_or_else(|| format!("环境变量 {} 缺少值", key.trim()))?;
                    resolved.insert(key, original);
                } else {
                    resolved.insert(key, value);
                }
            }
            let normalized = validate_agent_env_map(resolved)?;
            p.env = normalized.clone();
            Ok(Some((previous, normalized)))
        })?
    else {
        return Ok(String::new());
    };
    if plan.enabled {
        if let Err(e) = crate::agents::claude_code::write_custom_env(&previous_env, &normalized) {
            rollback_agent_env(app, &previous_env);
            return Err(e);
        }
        if let Err(e) = setup_copy(app, agent_id, &plan) {
            rollback_agent_env(app, &previous_env);
            return Err(e);
        }
        Ok("✓ 已保存 ENV 并写入配置".into())
    } else {
        Ok("✓ 已保存 ENV（启用 Agent 后写入配置）".into())
    }
}

/// Best-effort restore of the previous ENV map after a config write failure.
fn rollback_agent_env(app: &AppState, previous: &BTreeMap<String, String>) {
    let _ = edit_and_save_plan(app, "claude", true, |_subs, p| {
        p.env = previous.clone();
        Ok(Some(()))
    });
}

pub fn toggle_model_binding(
    app: &AppState,
    agent_id: &str,
    sub_id: &str,
    model_id: &str,
) -> Result<String, String> {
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
    let Some((plan, (undo, is_remove))) =
        edit_and_save_plan(app, agent_id, true, |subs, p| {
            let valid_target = subs
                .iter()
                .find(|s| s.id == sub_id)
                .is_some_and(|s| s.models.iter().any(|m| m.id == model_id));
            let undo = (p.bindings.clone(), p.default_binding.clone());
            let pos = p
                .bindings
                .iter()
                .position(|b| b.sub_id == sub_id && b.model_id == model_id);
            let is_remove = pos.is_some();
            match pos {
                Some(i) => {
                    p.bindings.remove(i);
                    if p.default_binding.sub_id == sub_id
                        && p.default_binding.model_id == model_id
                    {
                        p.default_binding = p.bindings.first().cloned().unwrap_or_default();
                    }
                }
                None => {
                    if !valid_target {
                        return Err("目标订阅或模型不存在".into());
                    }
                    p.bindings.push(AgentBinding {
                        sub_id: sub_id.to_string(),
                        model_id: model_id.to_string(),
                    });
                }
            }
            if p.default_binding.model_id.is_empty() && !p.bindings.is_empty() {
                p.default_binding = p.bindings[0].clone();
            }
            Ok(Some((undo, is_remove)))
        })?
    else {
        return Ok(String::new());
    };
    if !plan.enabled {
        return Ok(if is_remove {
            format!("已移除 {}（启用 Agent 后生效）", shown)
        } else {
            format!("✓ 已预选 {}（启用 Agent 后写入配置）", shown)
        });
    }
    if let Err(e) = setup_copy(app, agent_id, &plan) {
        rollback_bindings(app, agent_id, undo);
        return Err(e);
    }
    Ok(if is_remove {
        format!("已移除 {} 并写入配置", shown)
    } else {
        format!("✓ 已启用 {} 并写入配置", shown)
    })
}

/// Best-effort restore of the previous binding list after a config write failure.
fn rollback_bindings(
    app: &AppState,
    agent_id: &str,
    undo: (Vec<AgentBinding>, AgentBinding),
) {
    let _ = edit_and_save_plan(app, agent_id, true, |_subs, p| {
        p.bindings = undo.0.clone();
        p.default_binding = undo.1.clone();
        Ok(Some(()))
    });
}

/// 设置某 Agent 的思考档位缺失自动映射方向（`up` 或 `down`）。
pub fn set_thinking_fallback_direction(
    app: &AppState,
    agent_id: &str,
    direction: &str,
) -> Result<String, String> {
    let agent = agents::registry().get(agent_id).ok_or("未知 Agent")?;
    if agent.thinking_tiers().is_empty() {
        return Err("该 Agent 不支持思考档位映射".into());
    }
    let parsed = crate::model::ThinkingFallbackDirection::try_parse(direction)?;
    match edit_and_save_plan(app, agent_id, true, |_subs, p| {
        if p.thinking_fallback_direction == parsed {
            return Ok(None);
        }
        p.thinking_fallback_direction = parsed;
        Ok(Some(()))
    })? {
        None => Ok(String::new()),
        Some(_) => Ok(match parsed {
            crate::model::ThinkingFallbackDirection::Up => "✓ 缺失档位将自动向高一档映射".into(),
            crate::model::ThinkingFallbackDirection::Down => {
                "✓ 缺失档位将自动向低一档映射".into()
            }
        }),
    }
}

pub fn toggle_all_models_for_sub(
    app: &AppState,
    agent_id: &str,
    sub_id: &str,
) -> Result<String, String> {
    let Some((plan, (undo, sub_name, model_count, is_select_all))) =
        edit_and_save_plan(app, agent_id, true, |subs, p| {
            let Some(sub) = subs.iter().find(|s| s.id == sub_id) else {
                return Err("未知订阅".into());
            };
            let undo = (p.bindings.clone(), p.default_binding.clone());
            let selected = sub
                .models
                .iter()
                .filter(|m| {
                    p.bindings
                        .iter()
                        .any(|b| b.sub_id == sub_id && b.model_id == m.id)
                })
                .count();

            let is_select_all = selected < sub.models.len();
            if is_select_all {
                for m in &sub.models {
                    if !p
                        .bindings
                        .iter()
                        .any(|b| b.sub_id == sub_id && b.model_id == m.id)
                    {
                        p.bindings.push(AgentBinding {
                            sub_id: sub_id.to_string(),
                            model_id: m.id.clone(),
                        });
                    }
                }
                if p.default_binding.model_id.is_empty() && !p.bindings.is_empty() {
                    p.default_binding = p.bindings[0].clone();
                }
            } else {
                p.bindings.retain(|b| b.sub_id != sub_id);
                if p.default_binding.sub_id == sub_id {
                    p.default_binding = p.bindings.first().cloned().unwrap_or_default();
                }
            }
            Ok(Some((undo, sub.name.clone(), sub.models.len(), is_select_all)))
        })?
    else {
        return Ok(String::new());
    };
    if !plan.enabled {
        return Ok(if is_select_all {
            format!(
                "✓ 已预选「{}」全部 {} 个模型（启用 Agent 后写入配置）",
                sub_name, model_count
            )
        } else {
            format!("已取消「{}」全部模型（启用 Agent 后生效）", sub_name)
        });
    }
    if let Err(e) = setup_copy(app, agent_id, &plan) {
        rollback_bindings(app, agent_id, undo);
        return Err(e);
    }
    Ok(if is_select_all {
        format!(
            "✓ 已开启「{}」全部 {} 个模型并写入配置",
            sub_name, model_count
        )
    } else {
        format!("已取消「{}」全部模型并写入配置", sub_name)
    })
}

pub fn move_model_binding(
    app: &AppState,
    agent_id: &str,
    from: usize,
    to: usize,
) -> Result<String, String> {
    let Some((plan, (undo, model_id))) = edit_and_save_plan(app, agent_id, true, |_subs, p| {
        if from >= p.bindings.len() || to >= p.bindings.len() || from == to {
            return Ok(None);
        }
        let undo = (p.bindings.clone(), p.default_binding.clone());
        let moved = p.bindings.remove(from);
        let model_id = moved.model_id.clone();
        p.bindings.insert(to, moved);
        Ok(Some((undo, model_id)))
    })?
    else {
        return Ok(String::new());
    };
    if !plan.enabled {
        return Ok(format!(
            "✓ 已调整 {} 顺序（启用 Agent 后写入配置）",
            model_id
        ));
    }
    if let Err(e) = setup_copy(app, agent_id, &plan) {
        rollback_bindings(app, agent_id, undo);
        return Err(e);
    }
    Ok(format!("✓ 已调整 {} 顺序并写入配置", model_id))
}

pub fn set_default_model(
    app: &AppState,
    agent_id: &str,
    sub_id: &str,
    model_id: &str,
) -> Result<String, String> {
    let Some((plan, (undo, shown))) = edit_and_save_plan(app, agent_id, true, |subs, p| {
        let Some(sub) = subs.iter().find(|s| s.id == sub_id) else {
            return Err("目标订阅或模型不存在".into());
        };
        let Some(model) = sub.models.iter().find(|m| m.id == model_id) else {
            return Err("目标订阅或模型不存在".into());
        };
        let shown = model.display_name_for_user().to_string();
        let undo = p.default_binding.clone();
        p.default_binding = AgentBinding {
            sub_id: sub_id.to_string(),
            model_id: model_id.to_string(),
        };
        Ok(Some((undo, shown)))
    })?
    else {
        return Ok(String::new());
    };
    if !plan.enabled {
        return Ok(format!(
            "★ 默认主模型已设为 {}（启用 Agent 后写入配置）",
            shown
        ));
    }
    if let Err(e) = setup_copy(app, agent_id, &plan) {
        let _ = edit_and_save_plan(app, agent_id, true, |_subs, p| {
            p.default_binding = undo;
            Ok(Some(()))
        });
        return Err(e);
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
    let m = setup_copy(app, agent_id, &plan)?;
    Ok(format!("✓ {}", m))
}

pub fn read_agent_config_file(agent_id: &str) -> Result<crate::agents::CurrentConfigView, String> {
    agents::read_current_config(agent_id)
}

pub fn reset_agent_to_default(app: &AppState, agent_id: &str) -> Result<String, String> {
    if app.find_plan(agent_id).is_none() {
        return Err("未知 Agent".into());
    }
    let msg = agents::reset_to_factory_default(agent_id)?;
    // The enable/disable switch is device-local state, so no cloud sync notify.
    edit_and_save_plan(app, agent_id, false, |_subs, p| {
        if p.enabled {
            p.enabled = false;
            Ok(Some(()))
        } else {
            Ok(None)
        }
    })?;
    // Reset clears the proxy config (and any MCP merged into it); MCP selections
    // are independent of the proxy switch, so reapply them.
    match crate::ops::mcp::sync_enabled_mcp_if_any(app, agent_id) {
        Ok(()) => Ok(format!("↺ {}", msg)),
        Err(e) => Ok(format!("↺ {}（MCP 同步提示: {}）", msg, e)),
    }
}
