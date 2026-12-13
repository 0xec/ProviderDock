use crate::agents::config_io::*;
use crate::agents::{
    application_exists, command_exists, config_dir_exists, Agent, AgentDescriptor, PlanCtx,
    LEGACY_MCP_MARKER_END, LEGACY_MCP_MARKER_START, LEGACY_PROVIDER_KEY,
};
use crate::model::WireProtocol;
use crate::paths::{backups_dir, expand_home};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use toml_edit::{DocumentMut, Item, Table};

pub struct CodexAgent;

const CODEX_OLD_MCP_START: &str = "# --- providerdock mcp ---";
const CODEX_OLD_MCP_END: &str = "# --- end providerdock mcp ---";
const CODEX_DEFAULT_BASE_INSTRUCTIONS: &str = "You are Codex, an agent that works alongside the user in their workspace. Collaborate with the user until their goal is completely handled. Inspect files before changing them, prefer targeted patches, verify your work by running commands, and keep responses concise.";
const CODEX_LEGACY_CATALOG: &str = "~/.codex/ai-sub-switch-model-catalog.json";

pub(crate) fn is_toml_section_header(trimmed: &str) -> bool {
    if !trimmed.starts_with('[') {
        return false;
    }
    // Strip trailing inline comment outside quotes before checking closing `]`.
    let mut in_str = false;
    let mut quote = '\0';
    let mut escaped = false;
    let mut end = trimmed.len();
    for (idx, c) in trimmed.char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if c == '\\' && quote == '"' {
                escaped = true;
            } else if c == quote {
                in_str = false;
            }
        } else if c == '"' || c == '\'' {
            in_str = true;
            quote = c;
        } else if c == '#' {
            end = idx;
            break;
        }
    }
    let clean = trimmed[..end].trim();
    if !clean.ends_with(']') {
        return false;
    }
    let inner = if clean.starts_with("[[") && clean.ends_with("]]") {
        clean[2..clean.len() - 2].trim()
    } else {
        clean[1..clean.len() - 1].trim()
    };
    !inner.is_empty() && !inner.contains('=') && !inner.contains(',')
}

/// Remove the ProviderDock-managed MCP block from a Codex `config.toml` string
/// while preserving any user or Codex sections that come after it.
pub(crate) fn strip_codex_managed_mcp_block(text: &str) -> String {
    // 旧版本写的标记块按当前标记处理，升级后能一并清理。
    let normalized = text
        .replace(LEGACY_MCP_MARKER_START, CODEX_OLD_MCP_START)
        .replace(LEGACY_MCP_MARKER_END, CODEX_OLD_MCP_END);
    let lines: Vec<&str> = normalized.split('\n').collect();
    let Some(start_idx) = lines.iter().position(|l| l.trim() == CODEX_OLD_MCP_START) else {
        return normalized;
    };
    let mut end_idx = lines.len();
    if let Some(rel_end) = lines[start_idx + 1..]
        .iter()
        .position(|l| l.trim() == CODEX_OLD_MCP_END)
    {
        end_idx = start_idx + 1 + rel_end + 1;
    } else {
        // Legacy block without end marker: stop at the first non-[mcp_servers.*] section header.
        for (offset, ln) in lines[start_idx + 1..].iter().enumerate() {
            let t = ln.trim();
            if is_toml_section_header(t) && !t.starts_with("[mcp_servers.") {
                end_idx = start_idx + 1 + offset;
                break;
            }
        }
    }
    let mut kept: Vec<&str> = Vec::with_capacity(lines.len());
    kept.extend_from_slice(&lines[..start_idx]);
    while kept.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
        kept.pop();
    }
    if end_idx < lines.len() {
        let mut tail_start = end_idx;
        while tail_start < lines.len() && lines[tail_start].trim().is_empty() {
            tail_start += 1;
        }
        if tail_start < lines.len() {
            if !kept.is_empty() {
                kept.push("");
            }
            kept.extend_from_slice(&lines[tail_start..]);
        }
    }
    kept.join("\n")
}

fn build_codex_config(ctx: &PlanCtx<'_>) -> Result<String, String> {
    let real = expand_home("~/.codex/config.toml");
    let existing = if real.exists() {
        fs::read_to_string(&real).unwrap_or_default()
    } else {
        String::new()
    };
    build_codex_config_from(&existing, ctx)
}

pub(crate) fn build_codex_config_from(
    existing: &str,
    ctx: &PlanCtx<'_>,
) -> Result<String, String> {
    let plan = ctx.plan;
    let provider_key = if plan.route_mode == "proxy" {
        "providerdock".to_string()
    } else if plan.default_binding.sub_id.is_empty() {
        "custom".to_string()
    } else {
        plan.default_binding.sub_id.clone()
    };

    let mut doc: DocumentMut = if existing.trim().is_empty() {
        DocumentMut::new()
    } else {
        existing
            .parse()
            .map_err(|e| format!("config.toml 解析失败：{}", e))?
    };

    let root = doc.as_table_mut();
    for key in ["model_provider", "model", "model_catalog_json"] {
        if root.get(key).map(|i| i.is_value()).unwrap_or(false) {
            root.remove(key);
        }
    }
    if let Some(providers) = root.get_mut("model_providers").and_then(|i| i.as_table_mut()) {
        providers.remove(&provider_key);
        providers.remove("providerdock");
        providers.remove(LEGACY_PROVIDER_KEY);
    }

    let catalog = expand_home("~/.codex/providerdock-model-catalog.json")
        .to_string_lossy()
        .to_string();
    root.insert("model_provider", toml_edit::value(provider_key.as_str()));
    if !plan.default_binding.model_id.is_empty() {
        root.insert(
            "model",
            toml_edit::value(plan.default_binding.model_id.as_str()),
        );
    }
    root.insert("model_catalog_json", toml_edit::value(catalog));
    root.sort_values();

    let def_sub = ctx.find_sub(&plan.default_binding.sub_id);
    let mut provider = Table::new();
    if plan.route_mode == "proxy" {
        provider.insert("name", toml_edit::value("ProviderDock Gateway"));
        provider.insert(
            "base_url",
            toml_edit::value(format!(
                "http://127.0.0.1:{}/route/codex/v1",
                plan.gateway_port
            )),
        );
        provider.insert("wire_api", toml_edit::value("responses"));
        provider.insert(
            "experimental_bearer_token",
            toml_edit::value("local-gateway-token"),
        );
    } else {
        let ep = match def_sub {
            Some(s) => crate::agents::endpoint_for_sub(s, WireProtocol::OpenAiResponses),
            None => "https://api.openai.com/v1".into(),
        };
        provider.insert(
            "name",
            toml_edit::value(def_sub.map(|s| s.name.as_str()).unwrap_or(&provider_key)),
        );
        provider.insert("base_url", toml_edit::value(ep));
        provider.insert("wire_api", toml_edit::value("responses"));
        provider.insert("requires_openai_auth", toml_edit::value(true));
        if let Some(sub) = def_sub {
            if !sub.api_key.is_empty() {
                provider.insert(
                    "experimental_bearer_token",
                    toml_edit::value(sub.api_key.as_str()),
                );
            }
        }
    }
    if root.get("model_providers").is_none() {
        root.insert("model_providers", Item::Table(Table::new()));
    }
    if let Some(providers) = root
        .get_mut("model_providers")
        .and_then(|i| i.as_table_mut())
    {
        providers.insert(provider_key.as_str(), Item::Table(provider));
    }

    Ok(doc.to_string())
}

pub(crate) fn reset_codex_in(codex_dir: &Path, backup_root: &Path) -> Result<String, String> {
    let cfg = codex_dir.join("config.toml");
    if cfg.is_file() {
        atomic_replace(&cfg, "")?;
    }
    remove_file_if_exists(&codex_dir.join("providerdock-model-catalog.json"))?;
    remove_file_if_exists(&codex_dir.join("ai-sub-switch-model-catalog.json"))?;

    let auth_path = codex_dir.join("auth.json");
    if auth_path.is_file() {
        let mut auth = read_jsonc(&auth_path);
        if let Some(obj) = auth.as_object_mut() {
            if obj.remove("OPENAI_API_KEY").is_some() {
                atomic_replace(&auth_path, &format!("{}\n", json_pretty(&auth)))?;
            }
        }
    }

    clear_agent_backups_in(
        backup_root,
        &["codex", "codex_catalog", "codex_auth", "codex_prompt"],
    );
    Ok("已重置 Codex 为官方默认配置".into())
}

impl Agent for CodexAgent {
    fn id(&self) -> &str {
        "codex"
    }

    fn icon_file(&self) -> &str {
        "openai.svg"
    }

    fn is_installed(&self) -> bool {
        command_exists("codex")
            || application_exists(&["Codex", "ChatGPT"])
            || config_dir_exists("~/.codex")
    }

    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            id: "codex".into(),
            display_name: "Codex".into(),
            icon_glyph: "◎".into(),
            supports_multi_provider: true,
            primary_config_path: "~/.codex/config.toml".into(),
            skills_dir: "~/.codex/skills".into(),
        }
    }

    fn default_ingress_protocol(&self) -> WireProtocol {
        WireProtocol::OpenAiResponses
    }

    fn preview_config(&self, ctx: &PlanCtx<'_>) -> String {
        build_codex_config(ctx).unwrap_or_default()
    }

    fn preview_config_with_mcp(&self, ctx: &PlanCtx<'_>, mcp_servers: &[Value]) -> String {
        let base = self.preview_config(ctx);
        if mcp_servers.is_empty() {
            return base;
        }
        crate::agents::config_io::merge_mcp_servers_into_toml(
            "codex",
            "~/.codex/config.toml",
            &base,
            mcp_servers,
            &[
                (CODEX_OLD_MCP_START, CODEX_OLD_MCP_END),
                (LEGACY_MCP_MARKER_START, LEGACY_MCP_MARKER_END),
            ],
        )
        .map(|m| m.text)
        .unwrap_or(base)
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let plan = ctx.plan;
        let tmpl = json!({
            "apply_patch_tool_type": "freeform",
            "effective_context_window_percent": 95,
            "shell_type": "unified_exec",
            "support_verbosity": true,
            "supports_parallel_tool_calls": true,
            "supports_reasoning_summaries": true,
            "supports_search_tool": true,
            "web_search_tool_type": "text_and_image"
        });

        let ordered = ctx.ordered();
        let mut models = vec![];
        for (i, b) in ordered.iter().enumerate() {
            let sub = ctx.find_sub(&b.sub_id);
            let spec = ctx.find_spec(&b.sub_id, &b.model_id);
            let mut m = tmpl.clone();
            let ctx_win = spec
                .map(|s| (s.context_limit_k * 1000).max(1000))
                .unwrap_or(200000);
            m["slug"] = json!(b.model_id);
            m["display_name"] = json!(match sub {
                // 展示统一用模型显示名称（未设置时回退模型 ID），后接供应商名。
                Some(s) => format!("{} ({})", spec.map(|sp| sp.display_name_for_user()).unwrap_or(b.model_id.as_str()), s.name),
                None => b.model_id.clone(),
            });
            m["description"] = json!(match sub {
                Some(s) => format!("{} · {}", s.name, spec.map(|sp| sp.display_name_for_user()).unwrap_or(b.model_id.as_str())),
                None => b.model_id.clone(),
            });
            m["context_window"] = json!(ctx_win);
            m["max_context_window"] = json!(ctx_win);
            m["auto_compact_token_limit"] = json!((ctx_win as f64 * 0.9) as i64);
            m["priority"] = json!(i + 1);
            m["visibility"] = json!("list");
            m["supported_in_api"] = json!(true);
            // 新版 Codex 的 catalog schema 要求这些字段存在，缺省会解析失败。
            m["truncation_policy"] = json!({"mode": "tokens", "limit": 10000});
            m["experimental_supported_tools"] = json!([]);
            m["base_instructions"] = json!(CODEX_DEFAULT_BASE_INSTRUCTIONS);
            let mut mods = vec![];
            if let Some(spec) = spec {
                for md in normalize_input_modalities(&spec.input_modalities) {
                    if md == "text" || md == "image" || md == "audio" {
                        mods.push(md);
                    }
                }
            }
            if mods.is_empty() {
                mods.push("text".into());
            }
            m["input_modalities"] = json!(mods);
            let levels: Vec<String> = match spec {
                Some(s) if !s.reasoning_levels.is_empty() => s.reasoning_levels.clone(),
                _ => vec!["low".into(), "medium".into(), "high".into()],
            };
            let r_levels: Vec<Value> = levels
                .iter()
                .map(|l| json!({"effort": l, "description": format!("Reasoning effort: {}", l)}))
                .collect();
            m["supported_reasoning_levels"] = Value::Array(r_levels);
            m["default_reasoning_level"] = json!(if levels.contains(&"medium".to_string()) {
                "medium".to_string()
            } else {
                levels.last().cloned().unwrap_or_else(|| "high".into())
            });
            models.push(m);
        }
        let catalog = json!({
            "models": models
        });
        atomic_write(
            &format!("{}_catalog", plan.agent_id),
            &expand_home("~/.codex/providerdock-model-catalog.json").to_string_lossy(),
            &json_pretty(&catalog),
        )?;
        let legacy_catalog = expand_home(CODEX_LEGACY_CATALOG);
        if legacy_catalog.exists() {
            let _ = fs::remove_file(&legacy_catalog);
        }

        if plan.route_mode != "proxy" {
            if let Some(def_sub) = ctx.find_sub(&plan.default_binding.sub_id) {
                if !def_sub.api_key.is_empty() {
                    let auth_path = expand_home("~/.codex/auth.json");
                    let mut auth = read_jsonc_strict(&auth_path)?;
                    auth["OPENAI_API_KEY"] = json!(def_sub.api_key);
                    atomic_write(
                        &format!("{}_auth", plan.agent_id),
                        &auth_path.to_string_lossy(),
                        &json_pretty(&auth),
                    )?;
                }
            }
        }
        let content = build_codex_config(ctx)?;
        atomic_write(&plan.agent_id, "~/.codex/config.toml", &content)?;
        Ok(format!(
            "已写入 {}",
            expand_home("~/.codex/config.toml").display()
        ))
    }

    fn restore(&self) -> Result<(), String> {
        restore_backup_if_exists(
            "codex_catalog",
            "~/.codex/providerdock-model-catalog.json",
        )?;
        restore_backup_if_exists("codex_auth", "~/.codex/auth.json")?;
        restore_backup_if_exists("codex_prompt", "~/.codex/AGENTS.md")?;
        let real = expand_home("~/.codex/config.toml");
        if backup_file_path("codex", &real).exists() {
            restore_backup("codex", "~/.codex/config.toml")
        } else if real.exists() {
            // Fresh install (no pre-existing config.toml): strip our managed block cleanly.
            let text = fs::read_to_string(&real).unwrap_or_default();
            let text = strip_codex_managed_mcp_block(&text);
            let stripped = crate::agents::config_io::remove_owned_mcp_servers_from_toml(
                "codex",
                "~/.codex/config.toml",
                &text,
                &[
                    (CODEX_OLD_MCP_START, CODEX_OLD_MCP_END),
                    (LEGACY_MCP_MARKER_START, LEGACY_MCP_MARKER_END),
                ],
            );
            let legacy_provider = format!("[model_providers.{}]", LEGACY_PROVIDER_KEY);
            let legacy_model_provider = format!("model_provider = \"{}\"", LEGACY_PROVIDER_KEY);
            let mut out_lines = Vec::new();
            let mut skip = false;
            for ln in stripped.split('\n') {
                let t = ln.trim();
                if is_toml_section_header(t) {
                    skip = t == "[model_providers.providerdock]" || t == legacy_provider;
                }
                if skip {
                    continue;
                }
                if t == "model_provider = \"providerdock\""
                    || t == legacy_model_provider
                    || t.starts_with("model_catalog_json = ")
                {
                    continue;
                }
                out_lines.push(ln);
            }
            let cleaned = out_lines.join("\n").trim().to_string();
            write_atomic(
                &real,
                if cleaned.is_empty() {
                    b""
                } else {
                    cleaned.as_bytes()
                },
            )
            .map_err(|e| format!("还原 Codex 配置失败：{}", e))
        } else {
            Ok(())
        }
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        let real = expand_home("~/.codex/config.toml");
        let existing_raw = if real.exists() {
            fs::read_to_string(&real).unwrap_or_default()
        } else {
            String::new()
        };
        let merged = crate::agents::config_io::merge_mcp_servers_into_toml(
            "codex",
            "~/.codex/config.toml",
            &existing_raw,
            servers,
            &[
                (CODEX_OLD_MCP_START, CODEX_OLD_MCP_END),
                (LEGACY_MCP_MARKER_START, LEGACY_MCP_MARKER_END),
            ],
        )?;
        atomic_write("codex", "~/.codex/config.toml", &merged.text)?;
        crate::agents::config_io::record_mcp_owned_names(
            "codex",
            "~/.codex/config.toml",
            &merged.owned,
        );
        Ok(())
    }

    fn scan_mcp(&self) -> Vec<Value> {
        let text = fs::read_to_string(expand_home("~/.codex/config.toml")).unwrap_or_default();
        crate::agents::config_io::scan_toml_mcp(&text)
    }

    fn reset_to_factory_default(&self) -> Result<String, String> {
        reset_codex_in(&expand_home("~/.codex"), &backups_dir())
    }

    fn local_usage_capability(&self) -> crate::agents::LocalUsageCapability {
        crate::agents::LocalUsageCapability {
            support: "full",
            note: "只读增量解析 ~/.codex/sessions/**/rollout-*.jsonl",
        }
    }

    fn local_usage_source(&self) -> Option<Box<dyn crate::usage_import::UsageSource>> {
        Some(Box::new(
            crate::usage_import::codex::CodexUsageSource::default(),
        ))
    }
}
