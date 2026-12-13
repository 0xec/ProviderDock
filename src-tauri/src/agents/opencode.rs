use crate::agents::config_io::*;
use crate::agents::{
    application_exists, command_exists, config_dir_exists, Agent, AgentDescriptor,
    CurrentConfigView, PlanCtx, LEGACY_PROVIDER_KEY,
};
use crate::model::WireProtocol;
use crate::paths::{backups_dir, expand_home};
use serde_json::{json, Map, Value};
use std::path::Path;

pub struct OpenCodeAgent;

fn primary_path() -> String {
    if expand_home("~/.config/opencode/opencode.jsonc").exists() {
        "~/.config/opencode/opencode.jsonc".to_string()
    } else {
        "~/.config/opencode/opencode.json".to_string()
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

    fn default_ingress_protocol(&self) -> WireProtocol {
        WireProtocol::OpenAiChat
    }

    fn extract_session_id(&self, headers: &[(String, String)], _body: &Value) -> Option<String> {
        headers
            .iter()
            .find(|(k, _)| k == "x-opencode-session")
            .or_else(|| headers.iter().find(|(k, _)| k == "x-session-id"))
            .map(|(_, v)| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }

    fn preview_config(&self, ctx: &PlanCtx<'_>) -> String {
        let plan = ctx.plan;
        let path = primary_path();
        let mut root = read_jsonc(&expand_home(&path));
        if !root.is_object() {
            root = json!({});
        }
        let obj = root.as_object_mut().unwrap();
        if !obj.contains_key("$schema") {
            obj.insert("$schema".into(), json!("https://opencode.ai/config.json"));
        }
        obj.remove("provider");
        let mut providers = obj
            .get("providers")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();

        let ordered = ctx.ordered();
        if plan.route_mode == "proxy" {
            let mut models = Map::new();
            for b in &ordered {
                let sub = ctx.find_sub(&b.sub_id);
                let spec = ctx.find_spec(&b.sub_id, &b.model_id);
                let label = match sub {
                    // 展示统一用模型显示名称（未设置时回退模型 ID），后接供应商名。
                    Some(s) => format!("{} ({})", spec.map(|sp| sp.display_name_for_user()).unwrap_or(b.model_id.as_str()), s.name),
                    None => b.model_id.clone(),
                };
                models.insert(b.model_id.clone(), model_spec_to_opencode(spec, &label));
            }
            providers.insert(
                "providerdock".into(),
                json!({
                    "name": "ProviderDock",
                    "package": "@opencode/ai/providers/openai-compatible",
                    "settings": {
                        "baseURL": format!("http://127.0.0.1:{}/route/opencode/v1", plan.gateway_port),
                        "apiKey": "local-gateway-token"
                    },
                    "models": Value::Object(models)
                }),
            );
        } else {
            providers.remove("providerdock");
            providers.remove(LEGACY_PROVIDER_KEY);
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
                let display_name = spec
                    .map(|sp| sp.display_name_for_user())
                    .unwrap_or(b.model_id.as_str());
                entry["models"][b.model_id.clone()] = model_spec_to_opencode(spec, display_name);
            }
            for (k, v) in built {
                providers.insert(k, v);
            }
        }
        obj.insert("providers".into(), Value::Object(providers));
        if !plan.default_binding.model_id.is_empty() {
            let prefix = if plan.route_mode == "proxy" {
                "providerdock".to_string()
            } else {
                plan.default_binding.sub_id.clone()
            };
            obj.insert(
                "model".into(),
                json!(format!("{}/{}", prefix, plan.default_binding.model_id)),
            );
        }
        json_pretty(&root)
    }

    fn preview_config_with_mcp(&self, ctx: &PlanCtx<'_>, mcp_servers: &[Value]) -> String {
        let base = self.preview_config(ctx);
        if mcp_servers.is_empty() {
            return base;
        }
        let root: Value = serde_json::from_str(&base).unwrap_or_else(|_| json!({}));
        let (merged, _) = merge_json_mcp_into_value_preserving(
            "opencode",
            &primary_path(),
            root,
            "mcp.servers",
            mcp_servers,
            true,
        );
        json_pretty(&merged)
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let path = primary_path();
        let real = expand_home(&path);
        // Validate existing config strictly so syntax errors abort instead of wiping user settings.
        let _ = read_jsonc_strict(&real)?;
        let content = self.preview_config(ctx);
        atomic_write("opencode", &path, &content)?;
        Ok(format!("已写入 {}", path))
    }

    fn restore(&self) -> Result<(), String> {
        let path = primary_path();
        restore_backup_if_exists("opencode_prompt", "~/.config/opencode/AGENTS.md")?;
        let real = expand_home(&path);
        if backup_file_path("opencode", &real).exists() {
            restore_backup("opencode", &path)
        } else {
            remove_owned_mcp_entries("opencode", &path, "mcp.servers")?;
            if real.exists() {
                if let Ok(mut root) = read_jsonc_strict(&real) {
                    if let Some(obj) = root.as_object_mut() {
                        if let Some(provs) = obj.get_mut("providers").and_then(|v| v.as_object_mut()) {
                            provs.remove("providerdock");
                            provs.remove(LEGACY_PROVIDER_KEY);
                        }
                        if obj
                            .get("model")
                            .and_then(|v| v.as_str())
                            .map(|s| {
                                s.starts_with("providerdock/")
                                    || s.starts_with(&format!("{}/", LEGACY_PROVIDER_KEY))
                            })
                            .unwrap_or(false)
                        {
                            obj.remove("model");
                        }
                        let _ = write_atomic(&real, json_pretty(&root).as_bytes());
                    }
                }
            }
            Ok(())
        }
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        // OpenCode V2 reads MCP servers from mcp.servers; the flat V1 map is
        // only decoded as a legacy diagnostic. Preserve foreign entries.
        merge_json_mcp_and_write_preserving("opencode", &primary_path(), "mcp.servers", servers, true)
    }

    fn scan_mcp(&self) -> Vec<Value> {
        let path = primary_path();
        let v2 = read_json_mcp(&path, "mcp.servers");
        if !v2.is_empty() {
            return v2;
        }
        // Legacy V1 flat layout, shown for display until the next sync migrates it.
        read_json_mcp(&path, "mcp")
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

    fn local_usage_capability(&self) -> crate::agents::LocalUsageCapability {
        crate::agents::LocalUsageCapability {
            support: "full",
            note: "只读解析 ~/.local/share/opencode/opencode.db（兼容旧版 storage/message JSON）",
        }
    }

    fn local_usage_source(&self) -> Option<Box<dyn crate::usage_import::UsageSource>> {
        Some(Box::new(
            crate::usage_import::opencode::OpenCodeUsageSource::default(),
        ))
    }
}
