use crate::agents::config_io::*;
use crate::agents::{
    command_exists, config_dir_exists, Agent, AgentDescriptor, PlanCtx, ThinkingForwardMode,
};
use crate::model::{AgentBinding, ModelSpec, SubscriptionAccount, WireProtocol};
use crate::paths::{backups_dir, expand_home};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use yaml_edit::{Document, Mapping, Sequence};

pub struct OmpAgent;

fn filter_omp_modalities(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = normalize_input_modalities(raw)
        .into_iter()
        .filter(|m| m == "text" || m == "image" || m == "audio")
        .collect();
    if out.is_empty() {
        out.push("text".to_string());
    }
    out
}

fn omp_model_value(
    model_id: &str,
    label: &str,
    spec: Option<&ModelSpec>,
    per_model_api: &str,
) -> Mapping {
    let model = Mapping::new();
    model.set("id", model_id);
    model.set("name", label);
    if !per_model_api.is_empty() {
        model.set("api", per_model_api);
    }
    if let Some(spec) = spec {
        model.set("contextWindow", i64::from(spec.context_limit_k) * 1000);
        model.set("maxTokens", i64::from(spec.max_output_tokens_k) * 1000);
        let modalities = filter_omp_modalities(&spec.input_modalities);
        let input_seq = Sequence::new();
        for m in &modalities {
            input_seq.push(m.as_str());
        }
        model.set("input", input_seq);
        let levels = normalize_reasoning_levels(&spec.reasoning_levels);
        let efforts_seq = Sequence::new();
        for level in &levels {
            if level.as_str() != "none" {
                efforts_seq.push(level.as_str());
            }
        }
        model.set("reasoning", !levels.is_empty());
        if !efforts_seq.is_empty() {
            let thinking = Mapping::new();
            thinking.set("mode", "effort");
            thinking.set("efforts", efforts_seq);
            model.set("thinking", thinking);
            let compat = Mapping::new();
            compat.set("supportsReasoningEffort", true);
            model.set("compat", compat);
        }
    }
    model
}

fn omp_provider_value(api: &str, base_url: &str, api_key: &str, models: Vec<Mapping>) -> Mapping {
    let provider = Mapping::new();
    provider.set("api", api);
    provider.set("baseUrl", base_url);
    provider.set("apiKey", api_key);
    let seq = Sequence::new();
    for m in models {
        seq.push(m);
    }
    provider.set("models", seq);
    provider
}

fn parse_providers(text: &str) -> Option<Mapping> {
    let doc: Document = text.parse().ok()?;
    doc.get_mapping("providers")
}

fn remove_managed_providers(providers: &Mapping, managed_keys: &HashSet<String>) {
    for key in managed_keys {
        providers.remove(key.as_str());
    }
}

fn providers_mapping_from_text(text: &str, managed_keys: &HashSet<String>) -> Mapping {
    if let Some(providers) = parse_providers(text) {
        remove_managed_providers(&providers, managed_keys);
        return providers;
    }
    // 旧版本按 2 空格缩进追加托管项，而 omp 自己写 3 空格；同级缩进不一致会让整份文件
    // 解析失败，此时只抽取外来 provider 片段重新解析，避免丢失用户手工添加的配置。
    let foreign = preserve_foreign_omp_providers(text, managed_keys);
    if foreign.is_empty() {
        return Mapping::new();
    }
    let fragment = format!("providers:\n{}\n", foreign.join("\n"));
    let providers = parse_providers(&fragment).unwrap_or_default();
    remove_managed_providers(&providers, managed_keys);
    providers
}

fn replace_yaml_default(text: &str, new_ref: &str) -> String {
    let Ok(doc) = text.parse::<Document>() else {
        return text.to_string();
    };
    let mut replaced = false;
    for section in ["modelRoles", "defaultModels", "models"] {
        let Some(entries) = doc.get_mapping(section) else {
            continue;
        };
        if entries.contains_key("default") {
            entries.set("default", new_ref);
            replaced = true;
            break;
        }
    }
    if !replaced {
        return text.to_string();
    }
    doc.to_string()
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

    // ---- Thinking tiers ----

    fn thinking_tiers(&self) -> Vec<crate::agents::HarnessThinkingTier> {
        crate::agents::canonical_thinking_tiers()
    }

    fn thinking_forward_mode(&self) -> ThinkingForwardMode {
        ThinkingForwardMode::CanonicalPassthrough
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
        let mut managed_keys: HashSet<String> = HashSet::new();
        managed_keys.insert("providerdock".into());
        for b in &ordered {
            managed_keys.insert(b.sub_id.clone());
        }
        let existing_path = expand_home("~/.omp/agent/models.yml");
        let providers = if existing_path.exists() {
            fs::read_to_string(&existing_path)
                .map(|t| providers_mapping_from_text(&t, &managed_keys))
                .unwrap_or_default()
        } else {
            Mapping::new()
        };

        let exposed_map = ctx.exposed_model_map();
        if plan.route_mode == "proxy" {
            let mut seen = HashSet::new();
            let mut models = Vec::new();
            for b in &ordered {
                let info = exposed_map.get(&(b.sub_id.clone(), b.model_id.clone()));
                let exposed_id = info
                    .map(|v| v.exposed_id.as_str())
                    .unwrap_or(b.model_id.as_str());
                if !seen.insert(exposed_id.to_string()) {
                    continue;
                }
                let sub = ctx.find_sub(&b.sub_id);
                let spec = ctx.find_spec(&b.sub_id, &b.model_id);
                let label = info
                    .map(|v| v.display_name.as_str())
                    .unwrap_or_else(|| ctx.model_display_name(&b.sub_id, &b.model_id));
                let api = if resolve_proto(sub) == WireProtocol::OpenAiResponses {
                    "openai-responses"
                } else {
                    ""
                };
                models.push(omp_model_value(exposed_id, label, spec, api));
            }
            providers.set(
                "providerdock",
                omp_provider_value(
                    "openai-completions",
                    &format!("http://127.0.0.1:{}/route/omp/v1", plan.gateway_port),
                    "local-gateway-token",
                    models,
                ),
            );
        } else {
            let mut order: Vec<String> = vec![];
            let mut grouped: HashMap<String, Vec<AgentBinding>> = HashMap::new();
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
                let models = grouped
                    .get(&sid)
                    .map(|bindings| {
                        bindings
                            .iter()
                            .map(|b| {
                                let spec = ctx.find_spec(&sid, &b.model_id);
                                let display_name = exposed_map
                                    .get(&(sid.clone(), b.model_id.clone()))
                                    .map(|v| v.display_name.as_str())
                                    .unwrap_or_else(|| ctx.model_display_name(&sid, &b.model_id));
                                omp_model_value(&b.model_id, display_name, spec, "")
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let api_key = if sub.api_key.is_empty() {
                    "sk-••••"
                } else {
                    &sub.api_key
                };
                providers.set(
                    sub.id.as_str(),
                    omp_provider_value(
                        sub_proto.config_key(),
                        &crate::agents::endpoint_for_sub(sub, sub_proto),
                        api_key,
                        models,
                    ),
                );
            }
        }

        let doc = Document::new_mapping();
        doc.set("providers", providers);
        let mut output = doc.to_string();
        if !output.ends_with('\n') {
            output.push('\n');
        }
        output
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
                    let (prefix, model_key) = if plan.route_mode == "proxy" {
                        let exposed_map = ctx.exposed_model_map();
                        let exposed = exposed_map
                            .get(&(
                                plan.default_binding.sub_id.clone(),
                                plan.default_binding.model_id.clone(),
                            ))
                            .map(|v| v.exposed_id.clone())
                            .unwrap_or_else(|| plan.default_binding.model_id.clone());
                        ("providerdock".to_string(), exposed)
                    } else {
                        (
                            plan.default_binding.sub_id.clone(),
                            plan.default_binding.model_id.clone(),
                        )
                    };
                    let new_default = format!("{}/{}", prefix, model_key);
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
        restore_backup_if_exists("omp_prompt", "~/.omp/agent/SYSTEM.md")?;
        restore_backup("omp", "~/.omp/agent/models.yml")
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        // Preserving merge: the omp app's own UI may add entries to this file.
        merge_json_mcp_and_write_preserving(
            "omp",
            "~/.omp/agent/mcp.json",
            "mcpServers",
            servers,
            JsonMcpFormat::Standard,
            None,
        )
    }

    fn scan_mcp(&self) -> Vec<Value> {
        read_json_mcp("~/.omp/agent/mcp.json", "mcpServers")
    }

    fn reset_to_factory_default(&self) -> Result<String, String> {
        reset_omp_in(&expand_home("~/.omp/agent"), &backups_dir())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_yaml_default_handles_block_and_inline_flow_syntax() {
        let block = "modelRoles:\n  default: fundeai/qwen4-35b-a3b-fp8\n  small: a/b\n";
        let updated = replace_yaml_default(block, "custom_959e77/Qwen-Next");
        let parsed: Document = updated.parse().unwrap();
        assert_eq!(
            parsed
                .get_mapping("modelRoles")
                .unwrap()
                .get("default")
                .and_then(|v| v.as_scalar().map(|s| s.as_string())),
            Some("custom_959e77/Qwen-Next".into())
        );
        assert_eq!(
            parsed
                .get_mapping("modelRoles")
                .unwrap()
                .get("small")
                .and_then(|v| v.as_scalar().map(|s| s.as_string())),
            Some("a/b".into())
        );

        let flow = "modelRoles: { default: fundeai/qwen4-35b-a3b-fp8 }\n";
        let updated = replace_yaml_default(flow, "custom_959e77/Qwen-Next");
        let parsed: Document = updated.parse().unwrap();
        assert_eq!(
            parsed
                .get_mapping("modelRoles")
                .unwrap()
                .get("default")
                .and_then(|v| v.as_scalar().map(|s| s.as_string())),
            Some("custom_959e77/Qwen-Next".into())
        );

        let untouched = "theme:\n  dark: dark\n";
        assert_eq!(replace_yaml_default(untouched, "a/b"), untouched);
    }

    #[test]
    fn providers_mapping_salvages_foreign_entries_from_mixed_indentation() {
        let broken = concat!(
            "providers:\n",
            "   fundai:\n",
            "      baseUrl: https://newapi.fundeai.cn/v1\n",
            "  providerdock:\n",
            "    api: openai-completions\n",
            "    baseUrl: \"http://127.0.0.1:18080/route/omp/v1\"\n",
        );
        let mut managed = HashSet::new();
        managed.insert("providerdock".to_string());

        let providers = providers_mapping_from_text(broken, &managed);
        assert!(providers.contains_key("fundai"));
        assert!(!providers.contains_key("providerdock"));
    }

    #[test]
    fn providers_mapping_keeps_foreign_and_drops_managed_on_valid_yaml() {
        let existing = concat!(
            "providers:\n",
            "  fundai:\n",
            "    baseUrl: https://newapi.fundeai.cn/v1\n",
            "  providerdock:\n",
            "    api: openai-completions\n",
        );
        let mut managed = HashSet::new();
        managed.insert("providerdock".to_string());

        let providers = providers_mapping_from_text(existing, &managed);
        assert!(providers.contains_key("fundai"));
        assert!(!providers.contains_key("providerdock"));
    }
}
