use crate::agents::config_io::*;
use crate::agents::{command_exists, config_dir_exists, Agent, AgentDescriptor, PlanCtx};
use crate::model::{AgentBinding, ModelSpec, SubscriptionAccount, WireProtocol};
use crate::paths::{backups_dir, expand_home};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use yaml_serde::{Mapping, Value as YamlValue};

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

fn yaml_string(s: &str) -> YamlValue {
    YamlValue::String(s.to_string())
}

fn omp_model_value(
    model_id: &str,
    label: &str,
    spec: Option<&ModelSpec>,
    per_model_api: &str,
) -> YamlValue {
    let mut model = Mapping::new();
    model.insert(yaml_string("id"), yaml_string(model_id));
    model.insert(yaml_string("name"), yaml_string(label));
    if !per_model_api.is_empty() {
        model.insert(yaml_string("api"), yaml_string(per_model_api));
    }
    if let Some(spec) = spec {
        model.insert(
            yaml_string("contextWindow"),
            YamlValue::Number((i64::from(spec.context_limit_k) * 1000).into()),
        );
        model.insert(
            yaml_string("maxTokens"),
            YamlValue::Number((i64::from(spec.max_output_tokens_k) * 1000).into()),
        );
        let modalities = filter_omp_modalities(&spec.input_modalities);
        model.insert(
            yaml_string("input"),
            YamlValue::Sequence(modalities.iter().map(|m| yaml_string(m)).collect()),
        );
        let levels = normalize_reasoning_levels(&spec.reasoning_levels);
        let efforts: Vec<YamlValue> = levels
            .iter()
            .filter(|level| level.as_str() != "none")
            .map(|level| yaml_string(level))
            .collect();
        model.insert(
            yaml_string("reasoning"),
            YamlValue::Bool(!levels.is_empty()),
        );
        if !efforts.is_empty() {
            let mut thinking = Mapping::new();
            thinking.insert(yaml_string("mode"), yaml_string("effort"));
            thinking.insert(yaml_string("efforts"), YamlValue::Sequence(efforts));
            model.insert(yaml_string("thinking"), YamlValue::Mapping(thinking));
            let mut compat = Mapping::new();
            compat.insert(yaml_string("supportsReasoningEffort"), YamlValue::Bool(true));
            model.insert(yaml_string("compat"), YamlValue::Mapping(compat));
        }
    }
    YamlValue::Mapping(model)
}

fn omp_provider_value(
    api: &str,
    base_url: &str,
    api_key: &str,
    models: Vec<YamlValue>,
) -> YamlValue {
    let mut provider = Mapping::new();
    provider.insert(yaml_string("api"), yaml_string(api));
    provider.insert(yaml_string("baseUrl"), yaml_string(base_url));
    provider.insert(yaml_string("apiKey"), yaml_string(api_key));
    provider.insert(yaml_string("models"), YamlValue::Sequence(models));
    YamlValue::Mapping(provider)
}

fn parse_providers(text: &str) -> Option<Mapping> {
    match yaml_serde::from_str::<YamlValue>(text).ok()? {
        YamlValue::Mapping(mut root) => match root.remove("providers") {
            Some(YamlValue::Mapping(providers)) => Some(providers),
            _ => None,
        },
        _ => None,
    }
}

fn remove_managed_providers(providers: &mut Mapping, managed_keys: &HashSet<String>) {
    for key in managed_keys {
        providers.remove(key.as_str());
    }
}

fn providers_mapping_from_text(text: &str, managed_keys: &HashSet<String>) -> Mapping {
    if let Some(mut providers) = parse_providers(text) {
        remove_managed_providers(&mut providers, managed_keys);
        return providers;
    }
    // 旧版本按 2 空格缩进追加托管项，而 omp 自己写 3 空格；同级缩进不一致会让整份文件
    // 解析失败，此时只抽取外来 provider 片段重新解析，避免丢失用户手工添加的配置。
    let foreign = preserve_foreign_omp_providers(text, managed_keys);
    if foreign.is_empty() {
        return Mapping::new();
    }
    let fragment = format!("providers:\n{}\n", foreign.join("\n"));
    let mut providers = parse_providers(&fragment).unwrap_or_default();
    remove_managed_providers(&mut providers, managed_keys);
    providers
}

fn replace_yaml_default(text: &str, new_ref: &str) -> String {
    let Ok(YamlValue::Mapping(mut root)) = yaml_serde::from_str::<YamlValue>(text) else {
        return text.to_string();
    };
    let mut replaced = false;
    for section in ["modelRoles", "defaultModels", "models"] {
        let Some(YamlValue::Mapping(entries)) = root.get_mut(section) else {
            continue;
        };
        if entries.contains_key("default") {
            entries.insert(yaml_string("default"), yaml_string(new_ref));
            replaced = true;
            break;
        }
    }
    if !replaced {
        return text.to_string();
    }
    yaml_serde::to_string(&YamlValue::Mapping(root)).unwrap_or_else(|_| text.to_string())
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
        let mut managed_keys: HashSet<String> = HashSet::new();
        managed_keys.insert("providerdock".into());
        for b in &ordered {
            managed_keys.insert(b.sub_id.clone());
        }
        let existing_path = expand_home("~/.omp/agent/models.yml");
        let mut providers = if existing_path.exists() {
            fs::read_to_string(&existing_path)
                .map(|t| providers_mapping_from_text(&t, &managed_keys))
                .unwrap_or_default()
        } else {
            Mapping::new()
        };

        if plan.route_mode == "proxy" {
            let models = ordered
                .iter()
                .map(|b| {
                    let sub = ctx.find_sub(&b.sub_id);
                    let spec = ctx.find_spec(&b.sub_id, &b.model_id);
                    let label = ctx.model_display_name(&b.sub_id, &b.model_id);
                    let api = if resolve_proto(sub) == WireProtocol::OpenAiResponses {
                        "openai-responses"
                    } else {
                        ""
                    };
                    omp_model_value(&b.model_id, label, spec, api)
                })
                .collect();
            providers.insert(
                yaml_string("providerdock"),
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
                                let display_name = ctx.model_display_name(&sid, &b.model_id);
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
                providers.insert(
                    yaml_string(&sub.id),
                    omp_provider_value(
                        sub_proto.config_key(),
                        &crate::agents::endpoint_for_sub(sub, sub_proto),
                        api_key,
                        models,
                    ),
                );
            }
        }

        let mut root = Mapping::new();
        root.insert(yaml_string("providers"), YamlValue::Mapping(providers));
        let mut output = yaml_serde::to_string(&YamlValue::Mapping(root))
            .unwrap_or_else(|_| "providers: {}\n".to_string());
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
        let parsed: YamlValue = yaml_serde::from_str(&updated).unwrap();
        assert_eq!(
            parsed["modelRoles"]["default"].as_str(),
            Some("custom_959e77/Qwen-Next")
        );
        assert_eq!(parsed["modelRoles"]["small"].as_str(), Some("a/b"));

        let flow = "modelRoles: { default: fundeai/qwen4-35b-a3b-fp8 }\n";
        let updated = replace_yaml_default(flow, "custom_959e77/Qwen-Next");
        let parsed: YamlValue = yaml_serde::from_str(&updated).unwrap();
        assert_eq!(
            parsed["modelRoles"]["default"].as_str(),
            Some("custom_959e77/Qwen-Next")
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
