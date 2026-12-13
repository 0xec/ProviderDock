use crate::agents::config_io::*;
use crate::agents::{
    command_exists, config_dir_exists, Agent, AgentDescriptor, PlanCtx, LEGACY_PROVIDER_KEY,
};
use crate::model::{AgentBinding, ModelSpec, SubscriptionAccount, WireProtocol};
use crate::paths::{backups_dir, expand_home};
use serde_json::Value;
use std::fs;
use std::path::Path;

pub struct OmpAgent;

fn filter_omp_modalities(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = normalize_input_modalities(raw)
        .into_iter()
        .filter(|m| m == "text" || m == "image")
        .collect();
    if out.is_empty() {
        out.push("text".to_string());
    }
    out
}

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
        let mods = filter_omp_modalities(&spec.input_modalities);
        lines.push(format!("        input: [{}]", mods.join(", ")));
        let norm_levels = normalize_reasoning_levels(&spec.reasoning_levels);
        let efforts: Vec<String> = norm_levels
            .iter()
            .filter(|r| r.as_str() != "none")
            .cloned()
            .collect();
        let has_r = !norm_levels.is_empty();
        lines.push(format!("        reasoning: {}", has_r));
        if !efforts.is_empty() {
            lines.push("        thinking:".into());
            lines.push("          mode: effort".into());
            lines.push(format!("          efforts: [{}]", efforts.join(", ")));
            lines.push("        compat:".into());
            lines.push("          supportsReasoningEffort: true".into());
        }
    }
}

fn replace_yaml_default(text: &str, new_default: &str) -> String {
    let mut out = String::new();
    let mut replaced = false;
    let mut in_model_section = false;
    for line in text.split('\n') {
        let trimmed = line.trim_start();
        let indent_len = line.len() - trimmed.len();
        if indent_len == 0 && !trimmed.is_empty() && !trimmed.starts_with('#') {
            in_model_section = trimmed.starts_with("modelRoles:")
                || trimmed.starts_with("defaultModels:")
                || trimmed.starts_with("models:");
        }
        if !replaced && in_model_section && indent_len > 0 && trimmed.starts_with("default:") {
            let indent = &line[..indent_len];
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

fn preserve_foreign_omp_providers(
    existing_text: &str,
    managed_keys: &std::collections::HashSet<String>,
) -> Vec<String> {
    let mut kept = vec![];
    let mut in_providers = false;
    let mut skip_current = false;
    for ln in existing_text.split('\n') {
        let trimmed = ln.trim();
        let indent = ln.len() - ln.trim_start().len();
        if indent == 0 && !trimmed.is_empty() && !trimmed.starts_with('#') {
            in_providers = trimmed == "providers:";
            skip_current = false;
            continue;
        }
        if !in_providers {
            continue;
        }
        if indent == 2 && trimmed.ends_with(':') && !trimmed.starts_with('-') {
            let key = trimmed.trim_end_matches(':').trim().trim_matches('"');
            skip_current = managed_keys.contains(key);
        }
        if !skip_current && (!kept.is_empty() || !trimmed.is_empty()) {
            kept.push(ln.to_string());
        }
    }
    while kept.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
        kept.pop();
    }
    kept
}

pub(crate) fn reset_omp_in(agent_dir: &Path, backup_root: &Path) -> Result<String, String> {
    let models_yml = agent_dir.join("models.yml");
    let models_yaml = agent_dir.join("models.yaml");
    let models_json = agent_dir.join("models.json");
    let had_alt = models_yaml.is_file() || models_json.is_file();
    remove_file_if_exists(&models_yaml)?;
    remove_file_if_exists(&models_json)?;
    if models_yml.is_file() || had_alt {
        atomic_replace(&models_yml, "providers: {}\n")?;
    }
    let cfg_yml = agent_dir.join("config.yml");
    if cfg_yml.is_file() {
        atomic_replace(&cfg_yml, "")?;
    }
    let mcp_json = agent_dir.join("mcp.json");
    if mcp_json.is_file() {
        atomic_replace(&mcp_json, "{\n  \"mcpServers\": {}\n}\n")?;
    }
    clear_agent_backups_in(backup_root, &["omp", "omp_cfg", "omp_prompt"]);
    Ok("已重置 omp 为官方默认配置".into())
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
        let ordered = ctx.ordered();
        let resolve_proto = |sub: Option<&SubscriptionAccount>| -> WireProtocol {
            match sub {
                None => WireProtocol::OpenAiChat,
                Some(s) => {
                    if let Some(prov) = crate::providers::registry().get(&s.provider_id) {
                        prov.resolve_upstream_protocol(s, WireProtocol::OpenAiChat, "")
                    } else if !s.protocol.contains('/') {
                        WireProtocol::from_label(&s.protocol).unwrap_or(WireProtocol::OpenAiChat)
                    } else {
                        WireProtocol::OpenAiChat
                    }
                }
            }
        };
        let mut managed_keys: std::collections::HashSet<String> = std::collections::HashSet::new();
        managed_keys.insert("providerdock".into());
        managed_keys.insert(LEGACY_PROVIDER_KEY.into());
        for b in &ordered {
            managed_keys.insert(b.sub_id.clone());
        }
        let existing_path = expand_home("~/.omp/agent/models.yml");
        let foreign_lines = if existing_path.exists() {
            fs::read_to_string(&existing_path)
                .map(|t| preserve_foreign_omp_providers(&t, &managed_keys))
                .unwrap_or_default()
        } else {
            vec![]
        };

        let mut lines: Vec<String> = vec!["providers:".into()];
        if !foreign_lines.is_empty() {
            lines.extend(foreign_lines);
        }
        if plan.route_mode == "proxy" {
            lines.push("  providerdock:".into());
            lines.push("    api: openai-completions".into());
            lines.push(format!(
                "    baseUrl: \"http://127.0.0.1:{}/route/omp/v1\"",
                plan.gateway_port
            ));
            lines.push("    apiKey: \"local-gateway-token\"".into());
            lines.push("    models:".into());
            for b in &ordered {
                let sub = ctx.find_sub(&b.sub_id);
                let spec = ctx.find_spec(&b.sub_id, &b.model_id);
                let label = match sub {
                    // 展示统一用模型显示名称（未设置时回退模型 ID），后接供应商名。
                    Some(s) => format!("{} ({})", spec.map(|sp| sp.display_name_for_user()).unwrap_or(b.model_id.as_str()), s.name),
                    None => b.model_id.clone(),
                };
                let api = if resolve_proto(sub) == WireProtocol::OpenAiResponses {
                    "openai-responses"
                } else {
                    ""
                };
                append_omp_model(&mut lines, &b.model_id, &label, spec, api);
            }
        } else {
            let mut order: Vec<String> = vec![];
            let mut grouped: std::collections::HashMap<String, Vec<AgentBinding>> =
                std::collections::HashMap::new();
            for b in &ordered {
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
                let sub_proto = resolve_proto(Some(sub));
                lines.push(format!("  {}:", sub.id));
                lines.push(format!("    api: {}", sub_proto.config_key()));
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
                    let display_name = spec
                        .map(|sp| sp.display_name_for_user())
                        .unwrap_or(b.model_id.as_str());
                    append_omp_model(&mut lines, &b.model_id, display_name, spec, "");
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
                        "providerdock".to_string()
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
        remove_owned_mcp_entries("omp", "~/.omp/agent/mcp.json", "mcpServers")?;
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

    fn reset_to_factory_default(&self) -> Result<String, String> {
        reset_omp_in(&expand_home("~/.omp/agent"), &backups_dir())
    }

    fn local_usage_capability(&self) -> crate::agents::LocalUsageCapability {
        crate::agents::LocalUsageCapability {
            support: "full",
            note: "只读增量解析 ~/.omp/agent/sessions/**/*.jsonl（含精确成本与首字延迟）",
        }
    }

    fn local_usage_source(&self) -> Option<Box<dyn crate::usage_import::UsageSource>> {
        Some(Box::new(crate::usage_import::omp::OmpUsageSource::default()))
    }
}
