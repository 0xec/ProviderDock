use crate::agents::config_io::*;
use crate::agents::{
    anthropic_endpoint_for_sub, command_exists, config_dir_exists, Agent, AgentDescriptor, PlanCtx,
    ThinkingForwardMode,
};
use crate::model::WireProtocol;
use crate::paths::{backups_dir, expand_home};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

pub struct ClaudeCodeAgent;

/// 更新 settings.json 中由 ProviderDock 管理的自定义 ENV。
/// 先移除上一批自定义键，再写入新值，避免删除配置项后旧键残留。
pub fn write_custom_env(
    previous: &BTreeMap<String, String>,
    next: &BTreeMap<String, String>,
) -> Result<(), String> {
    let path = "~/.claude/settings.json";
    let real = expand_home(path);
    let mut root = read_jsonc_strict(&real)?;
    let mut env = root
        .get("env")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    for key in previous.keys() {
        env.remove(key);
    }
    let next = crate::agents::env_policy::validate_env_map(next.clone())?;
    for (key, value) in &next {
        env.insert(key.clone(), json!(value));
    }
    if env.is_empty() {
        root.as_object_mut().map(|obj| obj.remove("env"));
    } else {
        root["env"] = Value::Object(env);
    }
    atomic_write_private("claude", path, &json_pretty(&root))
}

pub(crate) fn render_claude_code_settings(ctx: &PlanCtx<'_>, mut root: Value) -> String {
    let plan = ctx.plan;
    if !root.is_object() {
        root = json!({});
    }
    let def_sub = ctx.find_sub(&plan.default_binding.sub_id);
    let mut env = root
        .get("env")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    if plan.route_mode == "proxy" {
        env.insert(
            "ANTHROPIC_BASE_URL".into(),
            json!(format!(
                "http://127.0.0.1:{}/route/claude",
                plan.gateway_port
            )),
        );
        env.insert(
            "ANTHROPIC_AUTH_TOKEN".into(),
            json!(crate::gateway_auth::agent_gateway_token()),
        );
    } else {
        env.insert(
            "ANTHROPIC_BASE_URL".into(),
            json!(anthropic_endpoint_for_sub(def_sub)),
        );
        let token = match def_sub {
            Some(s) if !s.api_key.is_empty() => s.api_key.clone(),
            _ => "sk-••••".to_string(),
        };
        env.insert("ANTHROPIC_AUTH_TOKEN".into(), json!(token));
    }
    // 不再写入 ANTHROPIC_MODEL，避免覆盖 settings.json 的 `model` 字段导致 /model 切换在下次启动失效。
    env.remove("ANTHROPIC_MODEL");
    let alias_keys = [
        "ANTHROPIC_DEFAULT_SONNET_MODEL",
        "ANTHROPIC_DEFAULT_OPUS_MODEL",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
    ];
    let exposed_map = ctx.exposed_model_map();
    let default_exposed_model = if plan.default_binding.model_id.is_empty() {
        String::new()
    } else if plan.route_mode == "proxy" {
        exposed_map
            .get(&(
                plan.default_binding.sub_id.clone(),
                plan.default_binding.model_id.clone(),
            ))
            .map(|v| v.exposed_id.clone())
            .unwrap_or_else(|| plan.default_binding.model_id.clone())
    } else {
        plan.default_binding.model_id.clone()
    };
    if !default_exposed_model.is_empty() {
        for key in alias_keys {
            env.insert(key.into(), json!(default_exposed_model));
        }
        root["model"] = json!(default_exposed_model);
    } else {
        for key in alias_keys {
            env.remove(key);
        }
        if let Some(obj) = root.as_object_mut() {
            obj.remove("model");
        }
    }
    // 用户显式配置的自定义 ENV 优先级最高，可覆盖生成值（仍必须通过安全策略）。
    for (key, value) in &plan.env {
        if crate::agents::env_policy::is_allowed_env_key(key) {
            env.insert(key.trim().to_string(), json!(value));
        }
    }
    root["env"] = Value::Object(env);

    // 写入 modelPicker，使 Claude Code /model 列表与 ProviderDock 配置一致。
    let mut seen = HashSet::new();
    let mut options = vec![];
    for b in ctx.ordered() {
        if b.model_id.is_empty() {
            continue;
        }
        if plan.route_mode != "proxy"
            && !plan.default_binding.sub_id.is_empty()
            && b.sub_id != plan.default_binding.sub_id
        {
            continue;
        }
        let info = exposed_map.get(&(b.sub_id.clone(), b.model_id.clone()));
        let exposed_id = if plan.route_mode == "proxy" {
            info.map(|v| v.exposed_id.as_str())
                .unwrap_or(b.model_id.as_str())
        } else {
            b.model_id.as_str()
        };
        if !seen.insert(exposed_id.to_string()) {
            continue;
        }
        let sub = ctx.find_sub(&b.sub_id);
        let spec = ctx.find_spec(&b.sub_id, &b.model_id);
        let shown = info
            .map(|v| v.display_name.as_str())
            .unwrap_or_else(|| ctx.model_display_name(&b.sub_id, &b.model_id));
        let mut entry = json!({
            "model": exposed_id,
            "label": shown,
        });
        if let Some(s) = sub.filter(|s| !s.name.is_empty()) {
            let desc = if shown != b.model_id {
                format!("{} · {}", s.name, b.model_id)
            } else {
                s.name.clone()
            };
            entry["description"] = json!(desc);
        } else if shown != b.model_id {
            entry["description"] = json!(b.model_id);
        }
        if !b.model_id.to_lowercase().starts_with("claude-")
            && spec.is_some_and(|s| !s.reasoning_levels.is_empty())
        {
            entry["behavesAs"] = json!("claude-sonnet-4-6");
        }
        options.push(entry);
    }
    if options.is_empty() {
        if let Some(obj) = root.as_object_mut() {
            obj.remove("modelPicker");
        }
    } else {
        root["modelPicker"] = json!({
            "replaceBuiltInOptions": true,
            "options": options,
        });
    }

    json_pretty(&root)
}

pub(crate) fn reset_claude_code_in(
    settings_path: &Path,
    backup_root: &Path,
) -> Result<String, String> {
    if settings_path.is_file() {
        atomic_replace(settings_path, "{}\n")?;
    }
    clear_agent_backups_in(backup_root, &["claude"]);
    Ok("已重置 Claude Code 为官方默认配置".into())
}

impl Agent for ClaudeCodeAgent {
    fn id(&self) -> &str {
        "claude"
    }

    fn is_installed(&self) -> bool {
        command_exists("claude") || config_dir_exists("~/.claude")
    }

    fn icon_file(&self) -> &str {
        "claude-color.svg"
    }

    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            id: "claude".into(),
            display_name: "Claude Code".into(),
            icon_glyph: "✳".into(),
            supports_multi_provider: true,
            primary_config_path: "~/.claude/settings.json".into(),
            skills_dir: "~/.claude/skills".into(),
        }
    }

    // ---- Thinking tiers ----

    fn thinking_tiers(&self) -> Vec<crate::agents::HarnessThinkingTier> {
        // 该 harness 的目录不包含 minimal 档；关闭 + low/medium/high/xhigh/max。
        crate::agents::claude_thinking_tiers()
    }

    fn thinking_forward_mode(&self) -> ThinkingForwardMode {
        ThinkingForwardMode::AliasInherited
    }

    fn default_ingress_protocol(&self) -> WireProtocol {
        WireProtocol::Anthropic
    }

    fn normalize_incoming_model(&self, model_id: &str) -> String {
        if model_id.to_lowercase().ends_with("[1m]") {
            model_id[..model_id.len() - 4].to_string()
        } else {
            model_id.to_string()
        }
    }

    fn preview_config(&self, ctx: &PlanCtx<'_>) -> String {
        let real = expand_home("~/.claude/settings.json");
        let mut root = read_jsonc(&real);
        if !root.is_object() {
            root = json!({});
        }
        render_claude_code_settings(ctx, root)
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let path = "~/.claude/settings.json";
        let real = expand_home(path);
        let _ = read_jsonc_strict(&real)?;
        atomic_write_private("claude", path, &self.preview_config(ctx))?;
        Ok(format!("已写入 {}", path))
    }

    fn restore(&self) -> Result<(), String> {
        let real = expand_home("~/.claude/settings.json");
        if backup_file_path("claude", &real).exists() {
            restore_backup("claude", "~/.claude/settings.json")
        } else if real.exists() {
            let mut root = read_jsonc_strict(&real)?;
            if let Some(obj) = root.as_object_mut() {
                obj.remove("modelPicker");
                obj.remove("model");
                if let Some(env) = obj.get_mut("env").and_then(|v| v.as_object_mut()) {
                    for key in [
                        "ANTHROPIC_BASE_URL",
                        "ANTHROPIC_AUTH_TOKEN",
                        "ANTHROPIC_MODEL",
                        "ANTHROPIC_DEFAULT_SONNET_MODEL",
                        "ANTHROPIC_DEFAULT_OPUS_MODEL",
                        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                    ] {
                        env.remove(key);
                    }
                }
            }
            write_atomic(&real, json_pretty(&root).as_bytes())
                .map_err(|e| format!("还原 Claude Code 配置失败：{}", e))
        } else {
            Ok(())
        }
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        // Preserving merge: ~/.claude.json holds lots of state the app itself
        // writes; only ProviderDock-owned mcpServers entries may be replaced.
        merge_json_mcp_and_write_preserving(
            "claude",
            "~/.claude.json",
            "mcpServers",
            servers,
            JsonMcpFormat::Standard,
            None,
        )
    }

    fn scan_mcp(&self) -> Vec<Value> {
        read_json_mcp("~/.claude.json", "mcpServers")
    }

    fn reset_to_factory_default(&self) -> Result<String, String> {
        remove_owned_mcp_entries("claude", "~/.claude.json", "mcpServers")?;
        reset_claude_code_in(&expand_home("~/.claude/settings.json"), &backups_dir())
    }
}
