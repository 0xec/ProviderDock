use crate::agents::config_io::*;
use crate::agents::{command_exists, config_dir_exists, Agent, AgentDescriptor, PlanCtx};
use crate::model::{
    AgentBinding, ModelSpec, SubscriptionAccount, WireProtocol, LEGACY_PROVIDER_KEY,
};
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

fn yaml_double_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn append_omp_model(
    lines: &mut Vec<String>,
    model_id: &str,
    label: &str,
    spec: Option<&ModelSpec>,
    per_model_api: &str,
) {
    lines.push(format!("      - id: {}", yaml_double_quote(model_id)));
    lines.push(format!("        name: {}", yaml_double_quote(label)));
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

fn replace_flow_default_in_line(line: &str, new_ref: &str) -> Option<String> {
    let colon_pos = line.find(':')?;
    let after_colon = &line[colon_pos + 1..];
    let brace_rel = after_colon.find('{')?;
    if !after_colon[..brace_rel].trim().is_empty() {
        return None;
    }
    let open_brace = colon_pos + 1 + brace_rel;
    let close_brace_rel = line[open_brace + 1..].find('}')?;
    let close_brace = open_brace + 1 + close_brace_rel;
    let inner = &line[open_brace + 1..close_brace];

    // 在 `{ ... }` 流式映射中定位独立键 `default:`
    let bytes = inner.as_bytes();
    let mut i = 0;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        if b == b'\'' {
            in_single = true;
            i += 1;
            continue;
        }
        if b == b'"' {
            in_double = true;
            i += 1;
            continue;
        }
        if inner[i..].starts_with("default:") {
            let boundary_ok = i == 0
                || matches!(
                    bytes[i - 1],
                    b' ' | b'\t' | b',' | b'{'
                );
            if boundary_ok {
                let mut val_start = i + "default:".len();
                while val_start < bytes.len() && matches!(bytes[val_start], b' ' | b'\t') {
                    val_start += 1;
                }
                let mut val_end = val_start;
                if val_start < bytes.len() && bytes[val_start] == b'"' {
                    val_end += 1;
                    let mut esc = false;
                    while val_end < bytes.len() {
                        if esc {
                            esc = false;
                        } else if bytes[val_end] == b'\\' {
                            esc = true;
                        } else if bytes[val_end] == b'"' {
                            val_end += 1;
                            break;
                        }
                        val_end += 1;
                    }
                } else if val_start < bytes.len() && bytes[val_start] == b'\'' {
                    val_end += 1;
                    while val_end < bytes.len() {
                        if bytes[val_end] == b'\'' {
                            val_end += 1;
                            break;
                        }
                        val_end += 1;
                    }
                } else {
                    while val_end < bytes.len() && bytes[val_end] != b',' {
                        val_end += 1;
                    }
                    while val_end > val_start && matches!(bytes[val_end - 1], b' ' | b'\t') {
                        val_end -= 1;
                    }
                }
                let abs_start = open_brace + 1 + val_start;
                let abs_end = open_brace + 1 + val_end;
                let mut out = String::with_capacity(line.len() + new_ref.len());
                out.push_str(&line[..abs_start]);
                out.push_str(new_ref);
                out.push_str(&line[abs_end..]);
                return Some(out);
            }
        }
        i += 1;
    }
    None
}

fn yaml_role_scalar(s: &str) -> String {
    let needs_quote = s.is_empty()
        || s.chars().any(|c| {
            c.is_whitespace() || matches!(c, ',' | '{' | '}' | '[' | ']' | ':' | '#' | '"' | '\'' | '\\')
        });
    if needs_quote {
        yaml_double_quote(s)
    } else {
        s.to_string()
    }
}

fn replace_yaml_default(text: &str, new_ref: &str) -> String {
    let safe_ref = yaml_role_scalar(new_ref);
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
            if !replaced && in_model_section {
                if let Some(updated_line) = replace_flow_default_in_line(line, &safe_ref) {
                    out.push_str(&updated_line);
                    out.push('\n');
                    replaced = true;
                    continue;
                }
            }
        }
        if !replaced && in_model_section && indent_len > 0 && trimmed.starts_with("default:") {
            let indent = &line[..indent_len];
            out.push_str(indent);
            out.push_str("default: ");
            out.push_str(&safe_ref);
            replaced = true;
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out.pop();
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
                let label = ctx.model_display_name(&b.sub_id, &b.model_id);
                let api = if resolve_proto(sub) == WireProtocol::OpenAiResponses {
                    "openai-responses"
                } else {
                    ""
                };
                append_omp_model(&mut lines, &b.model_id, label, spec, api);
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
                    "    baseUrl: {}",
                    yaml_double_quote(&crate::agents::endpoint_for_sub(sub, sub_proto))
                ));
                lines.push(format!(
                    "    apiKey: {}",
                    yaml_double_quote(if sub.api_key.is_empty() {
                        "sk-••••"
                    } else {
                        &sub.api_key
                    })
                ));
                lines.push("    models:".into());
                for b in grouped.get(&sid).cloned().unwrap_or_default() {
                    let spec = ctx.find_spec(&sid, &b.model_id);
                    let display_name = ctx.model_display_name(&sid, &b.model_id);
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
                        format!("{}/{}", prefix, plan.default_binding.model_id);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_yaml_default_handles_block_and_inline_flow_syntax() {
        let block = "modelRoles:\n  default: fundeai/qwen4-35b-a3b-fp8\n  small: a/b\n";
        assert_eq!(
            replace_yaml_default(block, "custom_959e77/Qwen-Next"),
            "modelRoles:\n  default: custom_959e77/Qwen-Next\n  small: a/b\n"
        );

        let flow = "modelRoles: { default: fundeai/qwen4-35b-a3b-fp8 }\n";
        assert_eq!(
            replace_yaml_default(flow, "custom_959e77/Qwen-Next"),
            "modelRoles: { default: custom_959e77/Qwen-Next }\n"
        );

        let flow_multi = "modelRoles: { small: a/b, default: \"old/m\", slow: c/d }\n";
        assert_eq!(
            replace_yaml_default(flow_multi, "providerdock/qwen next"),
            "modelRoles: { small: a/b, default: \"providerdock/qwen next\", slow: c/d }\n"
        );
    }

    #[test]
    fn yaml_double_quote_escapes_quotes_and_backslashes() {
        assert_eq!(
            yaml_double_quote(r#"Qwen4 "35B" \ FP8"#),
            r#""Qwen4 \"35B\" \\ FP8""#
        );
    }
}
