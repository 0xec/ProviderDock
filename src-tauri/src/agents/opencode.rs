use crate::agents::config_io::*;
use crate::agents::{
    application_exists, command_exists, config_dir_exists, Agent, AgentDescriptor,
    CurrentConfigView, PlanCtx, ThinkingForwardMode,
};
use crate::model::WireProtocol;
use crate::paths::{backups_dir, expand_home};
use serde_json::{json, Map, Value};
use std::path::Path;

pub struct OpenCodeAgent;

const JSONC_PATH: &str = "~/.config/opencode/opencode.jsonc";
const JSON_PATH: &str = "~/.config/opencode/opencode.json";

fn primary_path() -> String {
    if expand_home(JSONC_PATH).is_file() {
        JSONC_PATH.to_string()
    } else {
        JSON_PATH.to_string()
    }
}

/// Return whichever OpenCode config files already exist (`opencode.jsonc`, `opencode.json`,
/// or both); if neither exists yet, default to `opencode.json`.
fn target_paths() -> Vec<String> {
    let has_jsonc = expand_home(JSONC_PATH).is_file();
    let has_json = expand_home(JSON_PATH).is_file();
    match (has_jsonc, has_json) {
        (true, true) => vec![JSONC_PATH.to_string(), JSON_PATH.to_string()],
        (true, false) => vec![JSONC_PATH.to_string()],
        (false, true) | (false, false) => vec![JSON_PATH.to_string()],
    }
}

pub(crate) fn reset_opencode_in(dir: &Path, backup_root: &Path) -> Result<String, String> {
    let jsonc = dir.join("opencode.jsonc");
    let json_file = dir.join("opencode.json");
    let had_jsonc = jsonc.is_file();
    if had_jsonc {
        remove_file_if_exists(&jsonc)?;
    }
    if json_file.is_file() || had_jsonc {
        atomic_replace(
            &json_file,
            "{\n  \"$schema\": \"https://opencode.ai/config.json\"\n}\n",
        )?;
    }
    clear_agent_backups_in(backup_root, &["opencode", "opencode_prompt"]);
    Ok("已重置 OpenCode 为官方默认配置".into())
}

impl OpenCodeAgent {
    fn render_config_for_path(&self, ctx: &PlanCtx<'_>, path_template: &str) -> String {
        let plan = ctx.plan;
        let real = expand_home(path_template);
        let root = read_jsonc_cst_strict(&real)
            .unwrap_or_else(|_| parse_jsonc_cst("{}\n").expect("empty jsonc"));
        let obj = root.object_value_or_set();
        if obj.get("$schema").is_none() {
            cst_set_prop(&obj, "$schema", &json!("https://opencode.ai/config.json"));
        }
        let previous_managed = read_managed_provider_keys("opencode");
        let providers = obj.object_value_or_set("providers");
        let mut current_keys: std::collections::HashSet<String> = std::collections::HashSet::new();

        let ordered = ctx.ordered();
        let exposed_map = ctx.exposed_model_map();
        if plan.route_mode == "proxy" {
            let mut models = Map::new();
            for b in &ordered {
                let info = exposed_map.get(&(b.sub_id.clone(), b.model_id.clone()));
                let exposed_id = info
                    .map(|v| v.exposed_id.as_str())
                    .unwrap_or(b.model_id.as_str());
                let spec = ctx.find_spec(&b.sub_id, &b.model_id);
                let label = info
                    .map(|v| v.display_name.as_str())
                    .unwrap_or_else(|| ctx.model_display_name(&b.sub_id, &b.model_id));
                models.insert(exposed_id.to_string(), model_spec_to_opencode(spec, label));
            }
            cst_set_prop(
                &providers,
                "providerdock",
                &json!({
                    "name": "ProviderDock",
                    "package": "@opencode/ai/providers/openai-compatible",
                    "settings": {
                        "baseURL": format!("http://127.0.0.1:{}/route/opencode/v1", plan.gateway_port),
                        "apiKey": crate::gateway_auth::agent_gateway_token()
                    },
                    "models": Value::Object(models)
                }),
            );
            current_keys.insert("providerdock".to_string());
        } else {
            cst_remove_prop(&providers, "providerdock");
            let mut built: Vec<(String, Value)> = vec![];
            for b in &ordered {
                let sub = match ctx.find_sub(&b.sub_id) {
                    Some(s) => s,
                    None => continue,
                };
                let idx = built.iter().position(|(k, _)| k == &sub.id);
                let entry = match idx {
                    Some(i) => &mut built[i].1,
                    None => {
                        let single_proto = if !sub.protocol.contains('/') {
                            WireProtocol::from_label(&sub.protocol)
                        } else {
                            None
                        };
                        let is_responses = single_proto == Some(WireProtocol::OpenAiResponses);
                        let anth_only = single_proto == Some(WireProtocol::Anthropic)
                            || (single_proto.is_none()
                                && sub.protocol.to_lowercase().contains("anthropic")
                                && !sub.protocol.to_lowercase().contains("openai"));
                        let sub_proto = if is_responses {
                            WireProtocol::OpenAiResponses
                        } else if anth_only {
                            WireProtocol::Anthropic
                        } else {
                            WireProtocol::OpenAiChat
                        };
                        let resolved_url = if anth_only {
                            crate::agents::anthropic_endpoint_for_sub(Some(sub))
                        } else {
                            crate::agents::endpoint_for_sub(sub, sub_proto)
                        };
                        let package = if is_responses {
                            if resolved_url.to_ascii_lowercase().contains("api.openai.com") {
                                "@opencode/ai/providers/openai/responses"
                            } else {
                                "@opencode/ai/providers/openai-compatible/responses"
                            }
                        } else if anth_only {
                            "@opencode/ai/providers/anthropic"
                        } else {
                            "@opencode/ai/providers/openai-compatible"
                        };
                        built.push((
                            sub.id.clone(),
                            json!({
                                "name": sub.name,
                                "package": package,
                                "settings": {
                                    "baseURL": resolved_url,
                                    "apiKey": if sub.api_key.is_empty() { "sk-••••" } else { &sub.api_key },
                                },
                            }),
                        ));
                        &mut built.last_mut().unwrap().1
                    }
                };
                let spec = ctx.find_spec(&b.sub_id, &b.model_id);
                let display_name = exposed_map
                    .get(&(b.sub_id.clone(), b.model_id.clone()))
                    .map(|v| v.display_name.as_str())
                    .unwrap_or_else(|| ctx.model_display_name(&b.sub_id, &b.model_id));
                entry["models"][b.model_id.clone()] = model_spec_to_opencode(spec, display_name);
            }
            for (k, _) in &built {
                current_keys.insert(k.clone());
            }
            for (k, v) in built {
                cst_set_prop(&providers, &k, &v);
            }
        }
        // Drop ProviderDock-managed providers from previous renders that are no
        // longer configured (mode switch / removed subscription); user-defined
        // providers are never touched.
        for key in &previous_managed {
            if !current_keys.contains(key) {
                cst_remove_prop(&providers, key);
            }
        }
        // The legacy singular `provider` section is not written anymore: remove
        // only ProviderDock-owned keys from it instead of wiping user providers.
        if let Some(legacy) = obj.object_value("provider") {
            for key in &previous_managed {
                cst_remove_prop(&legacy, key);
            }
            cst_remove_prop(&legacy, "providerdock");
        }
        if !plan.default_binding.model_id.is_empty() {
            let (prefix, model_key) = if plan.route_mode == "proxy" {
                let exposed = exposed_map
                    .get(&(
                        plan.default_binding.sub_id.clone(),
                        plan.default_binding.model_id.clone(),
                    ))
                    .map(|v| v.exposed_id.as_str())
                    .unwrap_or(plan.default_binding.model_id.as_str());
                ("providerdock".to_string(), exposed.to_string())
            } else {
                (
                    plan.default_binding.sub_id.clone(),
                    plan.default_binding.model_id.clone(),
                )
            };
            cst_set_prop(&obj, "model", &json!(format!("{}/{}", prefix, model_key)));
        }
        cst_to_string_trailing_nl(&root)
    }
}

impl Agent for OpenCodeAgent {
    fn id(&self) -> &str {
        "opencode"
    }

    fn icon_file(&self) -> &str {
        "opencode.svg"
    }

    fn is_installed(&self) -> bool {
        command_exists("opencode")
            || application_exists(&["OpenCode"])
            || config_dir_exists("~/.config/opencode")
    }

    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            id: "opencode".into(),
            display_name: "OpenCode".into(),
            icon_glyph: "▣".into(),
            supports_multi_provider: true,
            primary_config_path: "~/.config/opencode/opencode.json".into(),
            skills_dir: "~/.config/opencode/skills".into(),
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

    fn extract_session_id(&self, headers: &[(String, String)], _body: &Value) -> Option<String> {
        headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("commandcode-session-id"))
            .or_else(|| {
                headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("x-opencode-session"))
            })
            .or_else(|| {
                headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("x-session-id"))
            })
            .map(|(_, v)| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }

    fn preview_config(&self, ctx: &PlanCtx<'_>) -> String {
        self.render_config_for_path(ctx, &primary_path())
    }

    fn preview_config_with_mcp(&self, ctx: &PlanCtx<'_>, mcp_servers: &[Value]) -> String {
        let base = self.preview_config(ctx);
        if mcp_servers.is_empty() {
            return base;
        }
        let Ok(root) = parse_jsonc_cst(&base) else {
            return base;
        };
        if merge_json_mcp_into_cst_preserving(
            "opencode",
            &primary_path(),
            &root,
            "mcp.servers",
            mcp_servers,
            JsonMcpFormat::OpenCode,
            None,
        )
        .is_err()
        {
            return base;
        }
        cst_to_string_trailing_nl(&root)
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let paths = target_paths();
        // Validate all existing configs strictly first so syntax errors abort instead of partial writes.
        for path in &paths {
            let _ = read_jsonc_cst_strict(&expand_home(path))?;
        }
        let mut keys = vec!["providerdock".to_string()];
        for b in ctx.ordered() {
            if !b.sub_id.is_empty() {
                keys.push(b.sub_id.clone());
            }
        }
        for path in &paths {
            let content = self.render_config_for_path(ctx, path);
            atomic_write_private("opencode", path, &content)?;
        }
        // Record after rendering so this pass can still read the previous manifest
        // and remove managed providers that are no longer configured.
        record_managed_provider_keys("opencode", &keys);
        Ok(format!("已写入 {}", paths.join("、")))
    }

    fn restore(&self) -> Result<(), String> {
        restore_backup_if_exists("opencode_prompt", "~/.config/opencode/AGENTS.md")?;
        let mut managed_keys = read_managed_provider_keys("opencode");
        if !managed_keys.iter().any(|k| k == "providerdock") {
            managed_keys.push("providerdock".to_string());
        }
        for path in target_paths() {
            let real = expand_home(&path);
            if backup_file_path("opencode", &real).exists() {
                restore_backup("opencode", &path)?;
            } else {
                remove_owned_mcp_entries("opencode", &path, "mcp.servers")?;
                if real.exists() {
                    if let Ok(root) = read_jsonc_cst_strict(&real) {
                        if let Some(obj) = root.object_value() {
                            if let Some(provs) = obj.object_value("providers") {
                                for key in &managed_keys {
                                    cst_remove_prop(&provs, key);
                                }
                            }
                            if let Some(provs) = obj.object_value("provider") {
                                for key in &managed_keys {
                                    cst_remove_prop(&provs, key);
                                }
                            }
                            if obj
                                .get("model")
                                .and_then(|p| p.value())
                                .and_then(|v| v.to_serde_value())
                                .and_then(|v| {
                                    v.as_str().map(|s| {
                                        managed_keys
                                            .iter()
                                            .any(|k| s.starts_with(&format!("{k}/")))
                                    })
                                })
                                .unwrap_or(false)
                            {
                                cst_remove_prop(&obj, "model");
                            }
                            let _ =
                                write_atomic(&real, cst_to_string_trailing_nl(&root).as_bytes());
                        }
                    }
                }
            }
        }
        clear_managed_provider_keys("opencode");
        Ok(())
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        // OpenCode V2 reads MCP servers from mcp.servers; the flat V1 map is
        // only decoded as a legacy diagnostic. Preserve foreign entries.
        for path in target_paths() {
            merge_json_mcp_and_write_preserving(
                "opencode",
                &path,
                "mcp.servers",
                servers,
                JsonMcpFormat::OpenCode,
                None,
            )?;
        }
        Ok(())
    }

    fn scan_mcp(&self) -> Vec<Value> {
        let mut out = vec![];
        let mut seen = std::collections::HashSet::new();
        for path in target_paths() {
            let v2 = read_json_mcp(&path, "mcp.servers");
            let items = if !v2.is_empty() {
                v2
            } else {
                // Legacy V1 flat layout, shown for display until the next sync migrates it.
                read_json_mcp(&path, "mcp")
            };
            for item in items {
                let name = item
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if seen.insert(name) {
                    out.push(item);
                }
            }
        }
        out
    }

    fn read_current_config(&self) -> Result<CurrentConfigView, String> {
        let raw_path = primary_path();
        let real = expand_home(&raw_path);
        if !real.is_file() {
            return Ok(CurrentConfigView {
                path: raw_path,
                exists: false,
                content: String::new(),
            });
        }
        let content = std::fs::read_to_string(&real)
            .map_err(|e| format!("无法读取配置文件 {}：{}", real.display(), e))?;
        Ok(CurrentConfigView {
            path: raw_path,
            exists: true,
            content,
        })
    }

    fn reset_to_factory_default(&self) -> Result<String, String> {
        reset_opencode_in(&expand_home("~/.config/opencode"), &backups_dir())
    }
}
