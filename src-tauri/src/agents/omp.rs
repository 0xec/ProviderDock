use crate::agents::config_io::*;
use crate::agents::{command_exists, config_dir_exists, Agent, AgentDescriptor, PlanCtx};
use crate::model::{AgentBinding, ModelSpec, SubscriptionAccount, WireProtocol};
use crate::paths::expand_home;
use serde_json::Value;
use std::fs;

pub struct OmpAgent;

fn append_omp_model(
    lines: &mut Vec<String>,
    model_id: &str,
    label: &str,
    spec: Option<&ModelSpec>,
    per_model_api: &str,
) {
    lines.push(format!("      - id: \"{}\"", model_id));
    lines.push(format!("        name: \"{}\"", label));
    if !per_model_api.is_empty() {
        lines.push(format!("        api: {}", per_model_api));
    }
    if let Some(spec) = spec {
        lines.push(format!(
            "        contextWindow: {}",
            spec.context_limit_k * 1000
        ));
        lines.push(format!(
            "        maxTokens: {}",
            spec.max_output_tokens_k * 1000
        ));
        let mods = if spec.input_modalities.is_empty() {
            vec!["text".to_string()]
        } else {
            spec.input_modalities.clone()
        };
        lines.push(format!("        input: [{}]", mods.join(", ")));
        let has_r = !spec.reasoning_levels.is_empty();
        lines.push(format!("        reasoning: {}", has_r));
        if has_r {
            lines.push("        thinking:".into());
            lines.push("          mode: effort".into());
            lines.push(format!(
                "          efforts: [{}]",
                spec.reasoning_levels.join(", ")
            ));
            lines.push("        compat:".into());
            lines.push("          supportsReasoningEffort: true".into());
        }
    }
}

fn replace_yaml_default(text: &str, new_default: &str) -> String {
    let mut out = String::new();
    let mut replaced = false;
    for line in text.split('\n') {
        let trimmed = line.trim_start();
        if !replaced && trimmed.starts_with("default:") {
            let indent = &line[..line.len() - trimmed.len()];
            out.push_str(indent);
            out.push_str(new_default.trim_start());
            replaced = true;
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    if out.ends_with('\n') && !text.ends_with('\n') {
        out.pop();
    }
    out
}

impl Agent for OmpAgent {
    fn id(&self) -> &str {
        "omp"
    }

    fn is_installed(&self) -> bool {
        command_exists("omp") || config_dir_exists("~/.omp")
    }

    fn icon_file(&self) -> &str {
        "omp.svg"
    }

    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            id: "omp".into(),
            display_name: "omp".into(),
            icon_glyph: "π".into(),
            supports_multi_provider: true,
            primary_config_path: "~/.omp/agent/models.yml".into(),
            skills_dir: "~/.omp/agent/skills".into(),
        }
    }

    fn default_ingress_protocol(&self) -> WireProtocol {
        WireProtocol::OpenAiChat
    }

    fn preview_config(&self, ctx: &PlanCtx<'_>) -> String {
        let plan = ctx.plan;
        let resolve_api = |sub: Option<&SubscriptionAccount>| -> &'static str {
            match sub {
                None => WireProtocol::OpenAiChat.config_key(),
                Some(s) => {
                    let p = s.protocol.to_lowercase();
                    if p.contains("responses") {
                        WireProtocol::OpenAiResponses.config_key()
                    } else if p.contains("anthropic") && !p.contains("openai") {
                        WireProtocol::Anthropic.config_key()
                    } else {
                        WireProtocol::OpenAiChat.config_key()
                    }
                }
            }
        };
        let mut lines: Vec<String> = vec!["providers:".into()];
        if plan.route_mode == "proxy" {
            lines.push("  ai-sub-switch:".into());
            lines.push("    api: openai-completions".into());
            lines.push(format!(
                "    baseUrl: \"http://127.0.0.1:{}/route/omp/v1\"",
                plan.gateway_port
            ));
            lines.push("    apiKey: \"local-gateway-token\"".into());
            lines.push("    models:".into());
            for b in &plan.bindings {
                let sub = ctx.find_sub(&b.sub_id);
                let spec = ctx.find_spec(&b.sub_id, &b.model_id);
                let label = match sub {
                    Some(s) => format!("{} ({})", b.model_id, s.name),
                    None => b.model_id.clone(),
                };
                let api = match sub {
                    Some(s) if s.protocol.to_lowercase().contains("responses") => {
                        "openai-responses"
                    }
                    _ => "",
                };
                append_omp_model(&mut lines, &b.model_id, &label, spec, api);
            }
        } else {
            let mut order: Vec<String> = vec![];
            let mut grouped: std::collections::HashMap<String, Vec<AgentBinding>> =
                std::collections::HashMap::new();
            for b in &plan.bindings {
                if !grouped.contains_key(&b.sub_id) {
                    order.push(b.sub_id.clone());
                }
                grouped.entry(b.sub_id.clone()).or_default().push(b.clone());
            }
            for sid in order {
                let sub = match ctx.find_sub(&sid) {
                    Some(s) => s,
                    None => continue,
                };
                let sub_proto =
                    WireProtocol::from_label(&sub.protocol).unwrap_or(WireProtocol::OpenAiChat);
                lines.push(format!("  {}:", sub.id));
                lines.push(format!("    api: {}", resolve_api(Some(sub))));
                lines.push(format!(
                    "    baseUrl: \"{}\"",
                    crate::agents::endpoint_for_sub(sub, sub_proto)
                ));
                lines.push(format!(
                    "    apiKey: \"{}\"",
                    if sub.api_key.is_empty() {
                        "sk-••••"
                    } else {
                        &sub.api_key
                    }
                ));
                lines.push("    models:".into());
                for b in grouped.get(&sid).cloned().unwrap_or_default() {
                    let spec = ctx.find_spec(&sid, &b.model_id);
                    append_omp_model(&mut lines, &b.model_id, &b.model_id, spec, "");
                }
            }
        }
        format!("{}\n", lines.join("\n"))
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let plan = ctx.plan;
        atomic_write(
            &plan.agent_id,
            "~/.omp/agent/models.yml",
            &self.preview_config(ctx),
        )?;
        if !plan.default_binding.model_id.is_empty() {
            let cfg_path = expand_home("~/.omp/agent/config.yml");
            if cfg_path.exists() {
                if let Ok(text) = fs::read_to_string(&cfg_path) {
                    let prefix = if plan.route_mode == "proxy" {
                        "ai-sub-switch".to_string()
                    } else {
                        plan.default_binding.sub_id.clone()
                    };
                    let new_default =
                        format!("  default: {}/{}", prefix, plan.default_binding.model_id);
                    let updated = replace_yaml_default(&text, &new_default);
                    atomic_write(
                        &format!("{}_cfg", plan.agent_id),
                        &cfg_path.to_string_lossy(),
                        &updated,
                    )?;
                }
            }
        }
        Ok(format!(
            "已写入 {}",
            expand_home("~/.omp/agent/models.yml").display()
        ))
    }

    fn restore(&self) -> Result<(), String> {
        restore_backup_if_exists("omp_cfg", "~/.omp/agent/config.yml")?;
        // The MCP writer/"omp" id for mcp.json (was "omp_mcp", which never
        // existed as a backup dir, so restoring pre-dated the sync).
        restore_backup("omp", "~/.omp/agent/mcp.json")?;
        restore_backup_if_exists("omp_prompt", "~/.omp/agent/SYSTEM.md")?;
        restore_backup("omp", "~/.omp/agent/models.yml")
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        // Preserving merge: the omp app's own UI may add entries to this file.
        merge_json_mcp_and_write_preserving("omp", "~/.omp/agent/mcp.json", "mcpServers", servers, false)
    }

    fn scan_mcp(&self) -> Vec<Value> {
        read_json_mcp("~/.omp/agent/mcp.json", "mcpServers")
    }
}
