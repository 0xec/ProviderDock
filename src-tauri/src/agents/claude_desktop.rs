use crate::agents::config_io::*;
use crate::agents::{anthropic_endpoint_for_sub, application_exists, Agent, AgentDescriptor, PlanCtx};
use crate::model::WireProtocol;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub struct ClaudeDesktopAgent;

fn claude_desktop_dir(third_party: bool) -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| dirs::home_dir().unwrap_or_default().join("AppData/Local"))
    } else {
        dirs::home_dir()
            .unwrap_or_default()
            .join("Library/Application Support")
    };
    base.join(if third_party { "Claude-3p" } else { "Claude" })
}

fn profile_id() -> &'static str {
    "00000000-0000-4000-8000-000000157210"
}

fn profile_path() -> PathBuf {
    claude_desktop_dir(true)
        .join("configLibrary")
        .join(format!("{}.json", profile_id()))
}

fn meta_path() -> PathBuf {
    claude_desktop_dir(true)
        .join("configLibrary")
        .join("_meta.json")
}

fn write_deployment_mode(backup_key: &str, path: &Path, mode: &str) -> Result<(), String> {
    let mut root = read_jsonc(path);
    if !root.is_object() {
        root = json!({});
    }
    if let Some(obj) = root.as_object_mut() {
        obj.remove("_aiSubSwitch");
        obj.insert("deploymentMode".into(), json!(mode));
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    ensure_backup(backup_key, path);
    write_atomic(path, json_pretty(&root).as_bytes())
        .map_err(|e| format!("原子写入失败：{} ({})", path.display(), e))
}

impl Agent for ClaudeDesktopAgent {
    fn id(&self) -> &str {
        "claude-desktop"
    }

    fn icon_file(&self) -> &str {
        "claude-color.svg"
    }

    fn is_installed(&self) -> bool {
        application_exists(&["Claude"]) || claude_desktop_dir(false).is_dir()
    }

    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            id: "claude-desktop".into(),
            display_name: "Claude Desktop".into(),
            icon_glyph: "✳".into(),
            supports_multi_provider: true,
            primary_config_path: String::new(),
            skills_dir: String::new(),
        }
    }

    fn display_config_path(&self) -> String {
        profile_path().display().to_string()
    }

    fn default_ingress_protocol(&self) -> WireProtocol {
        WireProtocol::Anthropic
    }

    fn public_model_id(&self, index: usize, model_id: &str) -> String {
        if model_id.to_lowercase().starts_with("claude-") {
            return model_id.to_string();
        }
        match index {
            0 => "claude-sonnet-4-5".into(),
            1 => "claude-opus-4-5".into(),
            2 => "claude-haiku-4-5".into(),
            _ => format!("claude-sonnet-4-5-aisub-{}", index),
        }
    }

    fn normalize_incoming_model(&self, model_id: &str) -> String {
        if model_id.to_lowercase().ends_with("[1m]") {
            model_id[..model_id.len() - 4].to_string()
        } else {
            model_id.to_string()
        }
    }

    fn preview_config(&self, ctx: &PlanCtx<'_>) -> String {
        let plan = ctx.plan;
        let mut root = read_jsonc(&profile_path());
        if !root.is_object() {
            root = json!({});
        }
        let def_sub = ctx.find_sub(&plan.default_binding.sub_id);
        root["inferenceProvider"] = json!("gateway");
        root["inferenceGatewayAuthScheme"] = json!("bearer");
        if plan.route_mode == "proxy" {
            root["inferenceGatewayBaseUrl"] = json!(format!(
                "http://127.0.0.1:{}/route/claude-desktop",
                plan.gateway_port
            ));
            root["inferenceGatewayApiKey"] = json!("local-gateway-token");
        } else {
            root["inferenceGatewayBaseUrl"] = json!(anthropic_endpoint_for_sub(def_sub));
            let key = match def_sub {
                Some(s) if !s.api_key.is_empty() => s.api_key.clone(),
                _ => "sk-••••".into(),
            };
            root["inferenceGatewayApiKey"] = json!(key);
        }
        let ordered = ctx.ordered();
        let mut models = vec![];
        for (i, b) in ordered.iter().enumerate() {
            let sub = ctx.find_sub(&b.sub_id);
            let spec = ctx.find_spec(&b.sub_id, &b.model_id);
            let mut m = json!({
                "name": self.public_model_id(i, &b.model_id),
                "labelOverride": match sub {
                    Some(s) => format!("{} / {}", s.name, b.model_id),
                    None => b.model_id.clone(),
                },
            });
            if let Some(spec) = spec {
                if spec.context_limit_k >= 500 {
                    m["supports1m"] = json!(true);
                    m["prefer1m"] = json!(true);
                }
            }
            models.push(m);
        }
        if !models.is_empty() {
            root["inferenceModels"] = Value::Array(models);
        }
        root["modelDiscoveryEnabled"] = json!(true);
        if root.get("coworkEgressAllowedHosts").is_none() {
            root["coworkEgressAllowedHosts"] = json!(["*"]);
        }
        root["disableDeploymentModeChooser"] = json!(true);
        json_pretty(&root)
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let plan = ctx.plan;
        let tag = "claude-desktop";
        for (key, path) in [
            (
                format!("{}_main", tag),
                claude_desktop_dir(false).join("claude_desktop_config.json"),
            ),
            (
                format!("{}_main3p", tag),
                claude_desktop_dir(true).join("claude_desktop_config.json"),
            ),
        ] {
            write_deployment_mode(&key, &path, "3p")?;
        }
        let mp = meta_path();
        let mut meta = read_jsonc(&mp);
        if !meta.is_object() {
            meta = json!({});
        }
        let mut entries = meta
            .get("entries")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let mut listed = false;
        for e in entries.iter_mut() {
            if e.get("id").and_then(|v| v.as_str()) == Some(profile_id()) {
                e["name"] = json!("ProviderDock");
                listed = true;
                break;
            }
        }
        if !listed {
            entries.push(json!({"id": profile_id(), "name": "ProviderDock"}));
        }
        meta["entries"] = Value::Array(entries);
        meta["appliedId"] = json!(profile_id());
        if let Some(parent) = mp.parent() {
            let _ = fs::create_dir_all(parent);
        }
        ensure_backup(&format!("{}_meta", plan.agent_id), &mp);
        write_atomic(&mp, json_pretty(&meta).as_bytes())
            .map_err(|e| format!("原子写入失败：{} ({})", mp.display(), e))?;

        let profile = profile_path();
        if let Some(parent) = profile.parent() {
            let _ = fs::create_dir_all(parent);
        }
        ensure_backup(&plan.agent_id, &profile);
        write_atomic(&profile, self.preview_config(ctx).as_bytes())
            .map_err(|e| format!("原子写入失败：{} ({})", profile.display(), e))?;
        Ok(format!("已写入 {}", profile.display()))
    }

    fn restore(&self) -> Result<(), String> {
        for (key, path) in [
            (
                "claude-desktop_main".to_string(),
                claude_desktop_dir(false).join("claude_desktop_config.json"),
            ),
            (
                "claude-desktop_main3p".to_string(),
                claude_desktop_dir(true).join("claude_desktop_config.json"),
            ),
        ] {
            if backup_file_path(&key, &path).exists() {
                let bytes = fs::read(backup_file_path(&key, &path)).map_err(|e| e.to_string())?;
                let _ = write_atomic(&path, &bytes);
            } else if path.exists() {
                let mut root = read_jsonc(&path);
                if root.is_object() {
                    root["deploymentMode"] = json!("1p");
                    let _ = atomic_replace(&path, &json_pretty(&root));
                }
            }
        }
        let mp = meta_path();
        if mp.exists() {
            let mut meta = read_jsonc(&mp);
            if let Some(entries) = meta.get("entries").and_then(|v| v.as_array()).cloned() {
                let remaining: Vec<Value> = entries
                    .iter()
                    .filter(|e| e.get("id").and_then(|v| v.as_str()) != Some(profile_id()))
                    .cloned()
                    .collect();
                if remaining.len() != entries.len() {
                    meta["entries"] = Value::Array(remaining.clone());
                    if meta.get("appliedId").and_then(|v| v.as_str()) == Some(profile_id()) {
                        if remaining.is_empty() {
                            if let Some(obj) = meta.as_object_mut() {
                                obj.remove("appliedId");
                            }
                        } else {
                            meta["appliedId"] =
                                remaining[0].get("id").cloned().unwrap_or(json!(null));
                        }
                    }
                    let _ = atomic_replace(&mp, &json_pretty(&meta));
                }
            }
        }
        restore_backup("claude-desktop", &profile_path().to_string_lossy())
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        let p3p = claude_desktop_dir(true).join("claude_desktop_config.json");
        if p3p.exists() {
            merge_json_mcp_and_write_preserving(
                "claude-desktop_3p",
                &p3p.to_string_lossy(),
                "mcpServers",
                servers,
                false,
            )
        } else {
            merge_json_mcp_and_write_preserving(
                "claude-desktop",
                &claude_desktop_dir(false)
                    .join("claude_desktop_config.json")
                    .to_string_lossy(),
                "mcpServers",
                servers,
                false,
            )
        }
    }

    fn scan_mcp(&self) -> Vec<Value> {
        let p3p = claude_desktop_dir(true).join("claude_desktop_config.json");
        if p3p.exists() {
            read_json_mcp(&p3p.to_string_lossy(), "mcpServers")
        } else {
            read_json_mcp(
                &claude_desktop_dir(false)
                    .join("claude_desktop_config.json")
                    .to_string_lossy(),
                "mcpServers",
            )
        }
    }
}
