use crate::agents::config_io::*;
use crate::agents::{anthropic_endpoint_for_sub, command_exists, config_dir_exists, Agent, AgentDescriptor, PlanCtx};
use crate::model::WireProtocol;
use crate::paths::expand_home;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::fs;

pub struct ClaudeCodeAgent;

/// 更新 settings.json 中由 ProviderDock 管理的自定义 ENV。
/// 先移除上一批自定义键，再写入新值，避免删除配置项后旧键残留。
pub fn write_custom_env(
    previous: &BTreeMap<String, String>,
    next: &BTreeMap<String, String>,
) -> Result<(), String> {
    let path = "~/.claude/settings.json";
    let real = expand_home(path);
    let mut root = if real.exists() {
        serde_json::from_str::<Value>(&fs::read_to_string(&real).unwrap_or_default())
            .unwrap_or(json!({}))
    } else {
        json!({})
    };
    if !root.is_object() {
        root = json!({});
    }
    let mut env = root
        .get("env")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    for key in previous.keys() {
        env.remove(key);
    }
    for (key, value) in next {
        env.insert(key.clone(), json!(value));
    }
    if env.is_empty() {
        root.as_object_mut().map(|obj| obj.remove("env"));
    } else {
        root["env"] = Value::Object(env);
    }
    atomic_write("claude", path, &json_pretty(&root))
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
            supports_multi_provider: false,
            primary_config_path: "~/.claude/settings.json".into(),
            skills_dir: "~/.claude/skills".into(),
        }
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
        let plan = ctx.plan;
        let real = expand_home("~/.claude/settings.json");
        let mut root = if real.exists() {
            serde_json::from_str::<Value>(&fs::read_to_string(&real).unwrap_or_default())
                .unwrap_or(json!({}))
        } else {
            json!({})
        };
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
            env.insert("ANTHROPIC_AUTH_TOKEN".into(), json!("local-gateway-token"));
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
        if !plan.default_binding.model_id.is_empty() {
            for key in [
                "ANTHROPIC_MODEL",
                "ANTHROPIC_DEFAULT_SONNET_MODEL",
                "ANTHROPIC_DEFAULT_OPUS_MODEL",
                "ANTHROPIC_DEFAULT_HAIKU_MODEL",
            ] {
                env.insert(key.into(), json!(plan.default_binding.model_id));
            }
        }
        // 用户显式配置的自定义 ENV 优先级最高，可覆盖生成值。
        for (key, value) in &plan.env {
            env.insert(key.clone(), json!(value));
        }
        root["env"] = Value::Object(env);
        json_pretty(&root)
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let path = "~/.claude/settings.json";
        atomic_write("claude", path, &self.preview_config(ctx))?;
        Ok(format!("已写入 {}", path))
    }

    fn restore(&self) -> Result<(), String> {
        // The MCP writer ids on ".claude.json" is "claude" — the same id used
        // for settings.json, so a single restore covers both backups.
        restore_backup_if_exists("claude", "~/.claude.json")?;
        restore_backup("claude", "~/.claude/settings.json")
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        // Preserving merge: ~/.claude.json holds lots of state the app itself
        // writes; only ProviderDock-owned mcpServers entries may be replaced.
        merge_json_mcp_and_write_preserving("claude", "~/.claude.json", "mcpServers", servers, false)
    }

    fn scan_mcp(&self) -> Vec<Value> {
        read_json_mcp("~/.claude.json", "mcpServers")
    }
}
