use crate::agents::config_io::*;
use crate::agents::{
    application_exists, command_exists, config_dir_exists, Agent, AgentDescriptor, PlanCtx,
    ThinkingForwardMode,
};
use crate::model::WireProtocol;
use crate::paths::{backups_dir, expand_home};
use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use toml_edit::{DocumentMut, Item, Table};

pub struct CodexAgent;

const CODEX_DEFAULT_BASE_INSTRUCTIONS: &str = "You are Codex, an agent that works alongside the user in their workspace. Collaborate with the user until their goal is completely handled. Inspect files before changing them, prefer targeted patches, verify your work by running commands, and keep responses concise.";

/// Fresh-install restore: remove ProviderDock-written Codex sections with toml_edit.
pub(crate) fn strip_codex_managed_config_keys(text: &str, managed_keys: &[String]) -> String {
    let Ok(mut doc) = text.parse::<DocumentMut>() else {
        return text.to_string();
    };
    let mut keys: Vec<&str> = managed_keys.iter().map(String::as_str).collect();
    if !keys.contains(&"providerdock") {
        keys.push("providerdock");
    }
    let mut removal = ManagedTableRemoval::default();
    if let Some(providers) = doc
        .get_mut("model_providers")
        .and_then(|item| item.as_table_mut())
    {
        for key in &keys {
            removal.remove(providers, key);
        }
    }
    {
        let root = doc.as_table_mut();
        if let Some(current) = root.get("model_provider").and_then(|item| item.as_str()) {
            if keys.contains(&current) {
                root.remove("model_provider");
            }
        }
        root.remove("model_catalog_json");
    }
    removal.finish(&mut doc).trim().to_string()
}

#[cfg(test)]
pub(crate) fn strip_codex_managed_config(text: &str) -> String {
    strip_codex_managed_config_keys(text, &[])
}

fn read_codex_config_with_managed(
    ctx: &PlanCtx<'_>,
    previous_managed: &[String],
) -> Result<String, String> {
    let real = expand_home("~/.codex/config.toml");
    let existing = match fs::read_to_string(&real) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(format!(
                "读取 Codex 配置失败：{} ({})",
                real.display(),
                e
            ))
        }
    };
    build_codex_config_from_with_managed(&existing, ctx, previous_managed)
}

fn build_codex_config(ctx: &PlanCtx<'_>) -> Result<String, String> {
    let previous = read_managed_provider_keys("codex");
    read_codex_config_with_managed(ctx, &previous)
}

#[cfg(test)]
pub(crate) fn build_codex_config_from(existing: &str, ctx: &PlanCtx<'_>) -> Result<String, String> {
    let previous = read_managed_provider_keys("codex");
    build_codex_config_from_with_managed(existing, ctx, &previous)
}

fn build_codex_config_from_with_managed(
    existing: &str,
    ctx: &PlanCtx<'_>,
    previous_managed: &[String],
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
    if let Some(providers) = root
        .get_mut("model_providers")
        .and_then(|i| i.as_table_mut())
    {
        providers.remove(&provider_key);
        providers.remove("providerdock");
        for key in previous_managed {
            providers.remove(key.as_str());
        }
    }

    let catalog = expand_home("~/.codex/providerdock-model-catalog.json")
        .to_string_lossy()
        .to_string();
    let exposed_map = ctx.exposed_model_map();
    root.insert("model_provider", toml_edit::value(provider_key.as_str()));
    if !plan.default_binding.model_id.is_empty() {
        let def_model = if plan.route_mode == "proxy" {
            exposed_map
                .get(&(
                    plan.default_binding.sub_id.clone(),
                    plan.default_binding.model_id.clone(),
                ))
                .map(|v| v.exposed_id.as_str())
                .unwrap_or(plan.default_binding.model_id.as_str())
        } else {
            plan.default_binding.model_id.as_str()
        };
        root.insert("model", toml_edit::value(def_model));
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
            toml_edit::value(crate::gateway_auth::agent_gateway_token()),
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

    // ---- Thinking tiers ----

    fn thinking_tiers(&self) -> Vec<crate::agents::HarnessThinkingTier> {
        crate::agents::canonical_thinking_tiers()
    }

    fn thinking_forward_mode(&self) -> ThinkingForwardMode {
        ThinkingForwardMode::CanonicalPassthrough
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
        let exposed_map = ctx.exposed_model_map();
        let mut models = vec![];
        for (i, b) in ordered.iter().enumerate() {
            let sub = ctx.find_sub(&b.sub_id);
            let spec = ctx.find_spec(&b.sub_id, &b.model_id);
            let mut m = tmpl.clone();
            let ctx_win = spec
                .map(|s| i64::from(s.context_limit_k).saturating_mul(1000).max(1000))
                .unwrap_or(200000);
            let info = exposed_map.get(&(b.sub_id.clone(), b.model_id.clone()));
            let exposed_id = if plan.route_mode == "proxy" {
                info.map(|v| v.exposed_id.as_str())
                    .unwrap_or(b.model_id.as_str())
            } else {
                b.model_id.as_str()
            };
            let display_name = info
                .map(|v| v.display_name.as_str())
                .unwrap_or_else(|| ctx.model_display_name(&b.sub_id, &b.model_id));
            m["slug"] = json!(exposed_id);
            m["display_name"] = json!(display_name);
            m["description"] = json!(match sub {
                Some(s) => format!("{} · {}", s.name, display_name),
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
            "~/.codex/providerdock-model-catalog.json",
            &json_pretty(&catalog),
        )?;

        if plan.route_mode != "proxy" {
            if let Some(def_sub) = ctx.find_sub(&plan.default_binding.sub_id) {
                if !def_sub.api_key.is_empty() {
                    let auth_path = expand_home("~/.codex/auth.json");
                    let mut auth = read_jsonc_strict(&auth_path)?;
                    auth["OPENAI_API_KEY"] = json!(def_sub.api_key);
                    atomic_write_private(
                        &format!("{}_auth", plan.agent_id),
                        "~/.codex/auth.json",
                        &json_pretty(&auth),
                    )?;
                }
            }
        }
        let provider_key = if plan.route_mode == "proxy" {
            "providerdock".to_string()
        } else if !plan.default_binding.sub_id.is_empty() {
            plan.default_binding.sub_id.clone()
        } else {
            "providerdock".to_string()
        };
        let previous = read_managed_provider_keys(&plan.agent_id);
        let content = read_codex_config_with_managed(ctx, &previous)?;
        atomic_write_private(&plan.agent_id, "~/.codex/config.toml", &content)?;
        record_managed_provider_keys(&plan.agent_id, &[provider_key]);
        Ok(format!(
            "已写入 {}",
            expand_home("~/.codex/config.toml").display()
        ))
    }

    fn restore(&self) -> Result<(), String> {
        restore_backup_if_exists("codex_catalog", "~/.codex/providerdock-model-catalog.json")?;
        let auth_real = expand_home("~/.codex/auth.json");
        if backup_file_path("codex_auth", &auth_real).exists() {
            restore_backup_if_exists("codex_auth", "~/.codex/auth.json")?;
        } else if backup_absent_marker_path("codex_auth", &auth_real).exists() && auth_real.exists()
        {
            if let Ok(mut auth) = read_jsonc_strict(&auth_real) {
                if let Some(obj) = auth.as_object_mut() {
                    if obj.remove("OPENAI_API_KEY").is_some() {
                        let _ = atomic_replace(&auth_real, &format!("{}\n", json_pretty(&auth)));
                    }
                }
            }
        }
        restore_backup_if_exists("codex_prompt", "~/.codex/AGENTS.md")?;
        let real = expand_home("~/.codex/config.toml");
        if backup_file_path("codex", &real).exists() {
            let res = restore_backup("codex", "~/.codex/config.toml");
            if res.is_ok() {
                clear_managed_provider_keys("codex");
            }
            res
        } else if real.exists() {
            // Fresh install (no pre-existing config.toml): strip our managed block cleanly.
            let managed_keys = read_managed_provider_keys("codex");
            let text = fs::read_to_string(&real)
                .map_err(|e| format!("读取 Codex 配置失败：{} ({})", real.display(), e))?;
            let stripped = crate::agents::config_io::remove_owned_mcp_servers_from_toml(
                "codex",
                "~/.codex/config.toml",
                &text,
            );
            let cleaned = strip_codex_managed_config_keys(&stripped, &managed_keys);
            write_atomic(
                &real,
                if cleaned.is_empty() {
                    b""
                } else {
                    cleaned.as_bytes()
                },
            )
            .map_err(|e| format!("还原 Codex 配置失败：{}", e))?;
            clear_managed_provider_keys("codex");
            Ok(())
        } else {
            clear_managed_provider_keys("codex");
            Ok(())
        }
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        let real = expand_home("~/.codex/config.toml");
        let existing_raw = if real.exists() {
            fs::read_to_string(&real)
                .map_err(|e| format!("读取 Codex 配置失败：{} ({})", real.display(), e))?
        } else {
            String::new()
        };
        let merged = crate::agents::config_io::merge_mcp_servers_into_toml(
            "codex",
            "~/.codex/config.toml",
            &existing_raw,
            servers,
        )?;
        atomic_write_private("codex", "~/.codex/config.toml", &merged.text)?;
        crate::agents::config_io::record_mcp_owned_entries_in_file(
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
}
