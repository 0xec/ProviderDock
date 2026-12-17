use crate::agents::config_io::*;
use crate::agents::{
    application_exists, command_exists, config_dir_exists, Agent, AgentDescriptor,
    HarnessThinkingTier, PlanCtx, ThinkingForwardMode,
};
use crate::model::WireProtocol;
use crate::paths::{backups_dir, expand_home};
use serde_json::{json, Value};
use std::path::Path;

pub struct AntigravityAgent;

pub(crate) fn reset_antigravity_in(
    config_dir: &Path,
    backup_root: &Path,
) -> Result<String, String> {
    let cfg = config_dir.join("config.json");
    if cfg.is_file() {
        atomic_replace(&cfg, "{}\n")?;
    }
    let mcp = config_dir.join("mcp_config.json");
    if mcp.is_file() {
        atomic_replace(&mcp, "{\n  \"mcpServers\": {}\n}\n")?;
    }
    clear_agent_backups_in(backup_root, &["antigravity", "antigravity_prompt"]);
    Ok("已重置 Antigravity 为官方默认配置".into())
}

impl Agent for AntigravityAgent {
    fn id(&self) -> &str {
        "antigravity"
    }

    fn icon_file(&self) -> &str {
        "antigravity.svg"
    }

    fn is_installed(&self) -> bool {
        command_exists("antigravity")
            || application_exists(&["Antigravity"])
            || config_dir_exists("~/.gemini")
    }

    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            id: "antigravity".into(),
            display_name: "Antigravity".into(),
            icon_glyph: "▲".into(),
            supports_multi_provider: true,
            primary_config_path: "~/.gemini/config/config.json".into(),
            skills_dir: "~/.gemini/config/skills".into(),
        }
    }

    fn default_ingress_protocol(&self) -> WireProtocol {
        WireProtocol::OpenAiChat
    }

    fn supports_auxiliary_model_lock(&self) -> bool {
        true
    }

    // ---- Thinking tiers ----

    fn thinking_tiers(&self) -> Vec<HarnessThinkingTier> {
        // Antigravity 当前版本不为自定义网关模型提供思考等级选择器，
        // 因此不暴露映射 UI，也不参与网关思考档位改写。
        Vec::new()
    }

    fn thinking_forward_mode(&self) -> ThinkingForwardMode {
        ThinkingForwardMode::PassthroughIdentity
    }

    fn intercept_background_probes(&self, plan: Option<&crate::model::AgentConfigPlan>) -> bool {
        plan.is_some_and(|p| p.lock_auxiliary_model)
    }

    fn preview_config(&self, ctx: &PlanCtx<'_>) -> String {
        let plan = ctx.plan;
        let real = expand_home("~/.gemini/config/config.json");
        let mut root = read_jsonc(&real);
        if !root.is_object() {
            root = json!({});
        }
        let def_sub = ctx.find_sub(&plan.default_binding.sub_id);
        let ordered = ctx.ordered();
        let exposed_map = ctx.exposed_model_map();
        let is_proxy = plan.route_mode == "proxy";
        let mut model_list = vec![];
        for b in &ordered {
            let spec = ctx.find_spec(&b.sub_id, &b.model_id);
            let max_tokens = spec
                .filter(|s| s.context_limit_k > 0)
                .map(|s| s.context_limit_k * 1000)
                .unwrap_or(200000);
            let max_out = spec
                .filter(|s| s.max_output_tokens_k > 0)
                .map(|s| s.max_output_tokens_k * 1000)
                .unwrap_or(64000);
            let supports_img = spec
                .map(|s| {
                    s.input_modalities
                        .iter()
                        .any(|m| canonical_input_modality(m) == Some("image"))
                })
                .unwrap_or(false);
            let info = exposed_map.get(&(b.sub_id.clone(), b.model_id.clone()));
            let exposed_id = if is_proxy {
                info.map(|v| v.exposed_id.as_str())
                    .unwrap_or(b.model_id.as_str())
            } else {
                b.model_id.as_str()
            };
            let display = if is_proxy {
                info.map(|v| v.display_name.as_str())
                    .unwrap_or_else(|| ctx.model_display_name(&b.sub_id, &b.model_id))
            } else {
                ctx.model_display_name(&b.sub_id, &b.model_id)
            };
            // Antigravity 当前版本不支持自定义网关模型的思考等级选择，
            // 不再写入任何 reasoning 能力字段，避免残留无效配置。
            model_list.push(json!({
                "modelId": exposed_id,
                "displayName": display,
                "maxTokens": max_tokens,
                "maxOutputTokens": max_out,
                "supportsImages": supports_img
            }));
        }
        let default_model_id = if !plan.default_binding.model_id.is_empty() {
            if is_proxy {
                exposed_map
                    .get(&(
                        plan.default_binding.sub_id.clone(),
                        plan.default_binding.model_id.clone(),
                    ))
                    .map(|v| v.exposed_id.clone())
                    .unwrap_or_else(|| plan.default_binding.model_id.clone())
            } else {
                plan.default_binding.model_id.clone()
            }
        } else {
            ordered
                .first()
                .map(|b| {
                    if is_proxy {
                        exposed_map
                            .get(&(b.sub_id.clone(), b.model_id.clone()))
                            .map(|v| v.exposed_id.clone())
                            .unwrap_or_else(|| b.model_id.clone())
                    } else {
                        b.model_id.clone()
                    }
                })
                .unwrap_or_default()
        };
        let mut models_obj = json!({ "list": model_list });
        if !default_model_id.is_empty() {
            models_obj["defaultModelId"] = json!(default_model_id);
        }
        let gw_url = if is_proxy {
            format!(
                "http://127.0.0.1:{}/route/antigravity/v1",
                plan.gateway_port
            )
        } else {
            match def_sub {
                Some(s) => {
                    let ep = crate::agents::endpoint_for_sub(s, WireProtocol::OpenAiChat);
                    if ep.is_empty() {
                        "https://api.openai.com/v1".into()
                    } else {
                        ep
                    }
                }
                None => "https://api.openai.com/v1".into(),
            }
        };
        let gw_key = if is_proxy {
            "local-gateway-token".to_string()
        } else {
            def_sub.map(|s| s.api_key.clone()).unwrap_or_default()
        };
        root["gateway"] = json!({
            "enabled": true,
            "url": gw_url,
            "apiKey": gw_key,
            "wireProtocol": "openai"
        });
        // Antigravity 的模型发现只读取顶层 `models.list`（Tier 1 Inline），
        // `gateway.models` 仅供网关路由自身使用，两处同步写入。
        root["models"] = models_obj;
        json_pretty(&root)
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let path = "~/.gemini/config/config.json";
        let real = expand_home(path);
        let _ = read_jsonc_strict(&real)?;
        atomic_write("antigravity", path, &self.preview_config(ctx))?;
        Ok(format!("已写入 {}", path))
    }

    fn restore(&self) -> Result<(), String> {
        restore_backup_if_exists("antigravity_prompt", "~/.gemini/GEMINI.md")?;
        let real = expand_home("~/.gemini/config/config.json");
        if backup_file_path("antigravity", &real).exists() {
            restore_backup("antigravity", "~/.gemini/config/config.json")
        } else if real.exists() {
            let mut root = read_jsonc_strict(&real)?;
            if let Some(obj) = root.as_object_mut() {
                obj.remove("gateway");
                obj.remove("models");
            }
            write_atomic(&real, json_pretty(&root).as_bytes())
                .map_err(|e| format!("还原 Antigravity 配置失败：{}", e))
        } else {
            Ok(())
        }
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        // Antigravity keeps its MCP servers in the shared global config, which its
        // own settings UI also edits, so preserve entries this app does not own.
        merge_json_mcp_and_write_preserving(
            "antigravity",
            "~/.gemini/config/mcp_config.json",
            "mcpServers",
            servers,
            JsonMcpFormat::Standard,
            None,
        )
    }

    fn scan_mcp(&self) -> Vec<Value> {
        read_json_mcp("~/.gemini/config/mcp_config.json", "mcpServers")
    }

    fn reset_to_factory_default(&self) -> Result<String, String> {
        reset_antigravity_in(&expand_home("~/.gemini/config"), &backups_dir())
    }
}
