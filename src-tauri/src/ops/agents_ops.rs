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
    if mode != "proxy" && mode != "direct" {
        return Err(format!("不支持的路由模式: {}", mode));
    }
    let mut plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    if plan.route_mode == mode {
        return Ok(String::new());
    }
    plan.route_mode = mode.to_string();
    let label = if mode == "proxy" {
        "本地路由"
    } else {
        "直写配置"
    };
    if plan.enabled {
        setup_copy(app, agent_id, &plan)?;
        save_plan(app, &plan);
        Ok(format!("✓ 已切换为「{}」模式并写入配置", label))
    } else {
        save_plan(app, &plan);
        Ok(format!(
            "✓ 已切换为「{}」模式（启用 Agent 后写入配置）",
            label
        ))
    }
}

fn is_valid_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(crate) fn is_forbidden_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    upper.starts_with("DYLD_")
        || matches!(
            upper.as_str(),
            "LD_PRELOAD"
                | "LD_LIBRARY_PATH"
                | "LD_AUDIT"
                | "LD_CONFIG"
                | "GCONV_PATH"
                | "NODE_OPTIONS"
                | "BUN_OPTIONS"
                | "BASH_ENV"
                | "ENV"
                | "PATH"
                | "SHELL"
                | "IFS"
                | "PYTHONSTARTUP"
                | "PYTHONPATH"
                | "RUBYOPT"
                | "PERL5OPT"
                | "JAVA_TOOL_OPTIONS"
                | "GIT_SSH_COMMAND"
                | "GIT_EXEC_PATH"
                | "GIT_EXTERNAL_DIFF"
                | "NODE_EXTRA_CA_CERTS"
                | "NODE_TLS_REJECT_UNAUTHORIZED"
                | "SSL_CERT_FILE"
                | "COMSPEC"
                | "PATHEXT"
        )
}

pub(crate) fn validate_agent_env_map(
    env: BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut normalized = BTreeMap::new();
    for (raw_key, value) in env {
        let key = raw_key.trim();
        if key.is_empty() {
            return Err("ENV 名称不能为空".into());
        }
        if !is_valid_env_key(key) {
            return Err(format!(
                "ENV 名称非法（仅支持字母、数字、下划线且不能以数字开头）：{}",
                key
            ));
        }
        if is_forbidden_env_key(key) {
            return Err(format!("出于安全原因，禁止设置环境变量：{}", key));
        }
        if normalized.insert(key.to_string(), value).is_some() {
            return Err(format!("ENV 名称重复：{}", key));
        }
    }
    Ok(normalized)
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
    let normalized = validate_agent_env_map(env)?;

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
        }
        None => plan.bindings.push(AgentBinding {
            sub_id: sub_id.to_string(),
            model_id: model_id.to_string(),
        }),
    }
    if !is_remove {
        let valid_target = app
            .find_sub(sub_id)
            .is_some_and(|s| s.models.iter().any(|m| m.id == model_id));
        if !valid_target {
            return Err("目标订阅或模型不存在".into());
        }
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
    setup_copy(app, agent_id, &plan)?;
    Ok(if is_remove {
        format!("已移除 {} 并写入配置", shown)
    } else {
        format!("✓ 已启用 {} 并写入配置", shown)
    })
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
    let mut plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    if plan.thinking_fallback_direction == parsed {
        return Ok(String::new());
    }
    plan.thinking_fallback_direction = parsed;
    save_plan(app, &plan);
    Ok(match parsed {
        crate::model::ThinkingFallbackDirection::Up => "✓ 缺失档位将自动向高一档映射".into(),
        crate::model::ThinkingFallbackDirection::Down => "✓ 缺失档位将自动向低一档映射".into(),
    })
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
    setup_copy(app, agent_id, &plan)?;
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
    setup_copy(app, agent_id, &plan)?;
    Ok(format!("✓ 已调整 {} 顺序并写入配置", model_id))
}

pub fn set_default_model(
    app: &AppState,
    agent_id: &str,
    sub_id: &str,
    model_id: &str,
) -> Result<String, String> {
    let mut plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    let valid_target = app
        .find_sub(sub_id)
        .is_some_and(|s| s.models.iter().any(|m| m.id == model_id));
    if !valid_target {
        return Err("目标订阅或模型不存在".into());
    }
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
    setup_copy(app, agent_id, &plan)?;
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
    let mut plan = app.find_plan(agent_id).ok_or("未知 Agent")?;
    let msg = agents::reset_to_factory_default(agent_id)?;
    if plan.enabled {
        plan.enabled = false;
        save_plan_local(app, &plan);
    }
    // Reset clears the proxy config (and any MCP merged into it); MCP selections
    // are independent of the proxy switch, so reapply them.
    match crate::ops::mcp::sync_enabled_mcp_if_any(app, agent_id) {
        Ok(()) => Ok(format!("↺ {}", msg)),
        Err(e) => Ok(format!("↺ {}（MCP 同步提示: {}）", msg, e)),
    }
}