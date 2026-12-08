use crate::agents::config_io::*;
use crate::agents::{application_exists, command_exists, config_dir_exists, Agent, AgentDescriptor, PlanCtx};
use crate::model::WireProtocol;
use crate::paths::expand_home;
use serde_json::{json, Value};
use std::fs;

pub struct CodexAgent;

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
        let plan = ctx.plan;
        let provider_key = if plan.route_mode == "proxy" {
            "ai-sub-switch".to_string()
        } else if plan.default_binding.sub_id.is_empty() {
            "custom".to_string()
        } else {
            plan.default_binding.sub_id.clone()
        };

        let real = expand_home("~/.codex/config.toml");
        let mut top_other_lines: Vec<String> = vec![];
        let mut other_sections: Vec<String> = vec![];
        if real.exists() {
            let text = fs::read_to_string(&real).unwrap_or_default();
            let mut in_section = false;
            let mut skip_section = false;
            for ln in text.split('\n') {
                let trimmed = ln.trim();
                if trimmed.starts_with('[') {
                    in_section = true;
                    let target = format!("[model_providers.{}]", provider_key);
                    skip_section =
                        trimmed == target || trimmed == "[model_providers.ai-sub-switch]";
                }
                if !in_section {
                    if trimmed.starts_with("model_provider")
                        || trimmed.starts_with("model =")
                        || trimmed.starts_with("model=")
                        || trimmed.starts_with("model_catalog_json")
                    {
                        continue;
                    }
                    top_other_lines.push(ln.to_string());
                } else if !skip_section {
                    other_sections.push(ln.to_string());
                }
            }
        }

        let mut lines: Vec<String> = vec![];
        lines.push(format!("model_provider = \"{}\"", provider_key));
        if !plan.default_binding.model_id.is_empty() {
            lines.push(format!("model = \"{}\"", plan.default_binding.model_id));
        }
        lines.push(format!(
            "model_catalog_json = \"{}\"",
            expand_home("~/.codex/ai-sub-switch-model-catalog.json").display()
        ));
        for tl in &top_other_lines {
            if !tl.trim().is_empty() {
                lines.push(tl.clone());
            }
        }
        lines.push(String::new());

        let def_sub = ctx.find_sub(&plan.default_binding.sub_id);
        if plan.route_mode == "proxy" {
            lines.push("[model_providers.ai-sub-switch]".into());
            lines.push("name = \"ProviderDock Gateway\"".into());
            lines.push(format!(
                "base_url = \"http://127.0.0.1:{}/route/codex/v1\"",
                plan.gateway_port
            ));
            lines.push("wire_api = \"responses\"".into());
            lines.push("experimental_bearer_token = \"local-gateway-token\"".into());
        } else {
            let ep = match def_sub {
                Some(s) => crate::agents::endpoint_for_sub(s, WireProtocol::OpenAiResponses),
                None => "https://api.openai.com/v1".into(),
            };
            lines.push(format!("[model_providers.{}]", provider_key));
            lines.push(format!(
                "name = \"{}\"",
                def_sub.map(|s| s.name.as_str()).unwrap_or(&provider_key)
            ));
            lines.push(format!("base_url = \"{}\"", ep));
            lines.push("wire_api = \"responses\"".into());
            lines.push("requires_openai_auth = true".into());
            if let Some(sub) = def_sub {
                if !sub.api_key.is_empty() {
                    lines.push(format!("experimental_bearer_token = \"{}\"", sub.api_key));
                }
            }
        }

        if !other_sections.is_empty() {
            lines.push(String::new());
            lines.extend(other_sections);
        }
        format!("{}\n", lines.join("\n").trim())
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let plan = ctx.plan;
        let tmpl: Option<Value> = {
            let cc = expand_home("~/.codex/cc-switch-model-catalog.json");
            if cc.exists() {
                fs::read_to_string(&cc).ok().and_then(|text| {
                    serde_json::from_str::<Value>(&text).ok().and_then(|v| {
                        v.get("models")
                            .and_then(|m| m.as_array())
                            .and_then(|a| a.first())
                            .cloned()
                    })
                })
            } else {
                None
            }
        };
        let tmpl = tmpl.unwrap_or_else(|| {
            json!({
                "apply_patch_tool_type": "freeform",
                "effective_context_window_percent": 95,
                "shell_type": "unified_exec",
                "support_verbosity": true,
                "supports_parallel_tool_calls": true,
                "supports_reasoning_summaries": true,
                "supports_search_tool": true,
                "web_search_tool_type": "text_and_image"
            })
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
                Some(s) => format!("{} ({})", b.model_id, s.name),
                None => b.model_id.clone(),
            });
            m["description"] = json!(match sub {
                Some(s) => format!("{} · {}", s.name, b.model_id),
                None => b.model_id.clone(),
            });
            m["context_window"] = json!(ctx_win);
            m["max_context_window"] = json!(ctx_win);
            m["auto_compact_token_limit"] = json!((ctx_win as f64 * 0.9) as i64);
            m["priority"] = json!(i + 1);
            m["visibility"] = json!("list");
            m["supported_in_api"] = json!(true);
            let mut mods = vec![];
            if let Some(spec) = spec {
                for md in &spec.input_modalities {
                    let lower = md.trim().to_lowercase();
                    if (lower == "text" || lower == "image" || lower == "audio")
                        && !mods.contains(&lower)
                    {
                        mods.push(lower);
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
            "cc_switch_official_speed_tiers": false,
            "models": models
        });
        atomic_write(
            &format!("{}_catalog", plan.agent_id),
            &expand_home("~/.codex/ai-sub-switch-model-catalog.json").to_string_lossy(),
            &json_pretty(&catalog),
        )?;

        if plan.route_mode != "proxy" {
            if let Some(def_sub) = ctx.find_sub(&plan.default_binding.sub_id) {
                if !def_sub.api_key.is_empty() {
                    let auth_path = expand_home("~/.codex/auth.json");
                    let mut auth = if auth_path.exists() {
                        serde_json::from_str::<Value>(
                            &fs::read_to_string(&auth_path).unwrap_or_default(),
                        )
                        .unwrap_or(json!({}))
                    } else {
                        json!({})
                    };
                    auth["OPENAI_API_KEY"] = json!(def_sub.api_key);
                    atomic_write(
                        &format!("{}_auth", plan.agent_id),
                        &auth_path.to_string_lossy(),
                        &json_pretty(&auth),
                    )?;
                }
            }
        }
        let content = self.preview_config(ctx);
        atomic_write(&plan.agent_id, "~/.codex/config.toml", &content)?;
        Ok(format!(
            "已写入 {}",
            expand_home("~/.codex/config.toml").display()
        ))
    }

    fn restore(&self) -> Result<(), String> {
        restore_backup_if_exists("codex_catalog", "~/.codex/ai-sub-switch-model-catalog.json")?;
        restore_backup_if_exists("codex_auth", "~/.codex/auth.json")?;
        restore_backup_if_exists("codex_prompt", "~/.codex/AGENTS.md")?;
        restore_backup_if_exists("codex_mcp", "~/.codex/config.toml")?;
        restore_backup("codex", "~/.codex/config.toml")
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        let real = expand_home("~/.codex/config.toml");
        let mut existing = if real.exists() {
            fs::read_to_string(&real).unwrap_or_default()
        } else {
            String::new()
        };
        if let Some(marker) = existing.find("\n# --- ai-sub-switch mcp ---") {
            existing.truncate(marker);
        }
        let mut toml: Vec<String> = vec![];
        if !existing.trim().is_empty() {
            toml.push(existing.trim().to_string());
        }
        toml.push("\n# --- ai-sub-switch mcp ---".into());
        for m in servers {
            let name = str_field(m, "name");
            let transport = str_field(m, "transport").trim().to_string();
            if name.is_empty() || transport.is_empty() {
                continue;
            }
            toml.push(format!("[mcp_servers.{}]", name));
            let lower = transport.to_lowercase();
            if lower.starts_with("sse")
                || lower.starts_with("http://")
                || lower.starts_with("https://")
            {
                let url = match transport.find("http") {
                    Some(idx) => transport[idx..].trim().to_string(),
                    None => transport.clone(),
                };
                toml.push(format!("url = \"{}\"", url));
            } else {
                let parts: Vec<&str> = transport.split_whitespace().collect();
                if parts.is_empty() {
                    continue;
                }
                toml.push(format!("command = \"{}\"", parts[0]));
                let quoted: Vec<String> = parts[1..].iter().map(|p| format!("\"{}\"", p)).collect();
                toml.push(format!("args = [{}]", quoted.join(", ")));
            }
            toml.push(String::new());
        }
        atomic_write("codex_mcp", "~/.codex/config.toml", &toml.join("\n"))
    }

    fn scan_mcp(&self) -> Vec<Value> {
        let real = expand_home("~/.codex/config.toml");
        let text = match fs::read_to_string(&real) {
            Ok(t) => t,
            Err(_) => return vec![],
        };
        let mut out = vec![];
        let mut cur_name = String::new();
        let mut cur_cmd = String::new();
        let mut cur_args: Vec<String> = vec![];
        let mut cur_url = String::new();
        let mut cur_enabled = true;
        let flush = |out: &mut Vec<Value>,
                     name: &mut String,
                     cmd: &mut String,
                     args: &mut Vec<String>,
                     url: &mut String,
                     enabled: &mut bool| {
            if name.is_empty() {
                return;
            }
            let transport = if !url.is_empty() {
                url.clone()
            } else if !cmd.is_empty() {
                let mut parts = vec![cmd.clone()];
                parts.extend(args.clone());
                parts.join(" ")
            } else {
                String::new()
            };
            if !transport.is_empty() {
                out.push(
                    json!({"name": name.clone(), "transport": transport, "enabled": *enabled}),
                );
            }
            name.clear();
            cmd.clear();
            args.clear();
            url.clear();
            *enabled = true;
        };
        for raw in text.split('\n') {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                flush(
                    &mut out,
                    &mut cur_name,
                    &mut cur_cmd,
                    &mut cur_args,
                    &mut cur_url,
                    &mut cur_enabled,
                );
                if line.starts_with("[mcp_servers.") && line.ends_with(']') {
                    let sec = line["[mcp_servers.".len()..line.len() - 1].trim();
                    if !sec.contains('.') {
                        cur_name = sec.trim_matches(|c| c == '"' || c == '\'').to_string();
                    }
                }
                continue;
            }
            if cur_name.is_empty() {
                continue;
            }
            if let Some(eq) = line.find('=') {
                let key = line[..eq].trim();
                let val = line[eq + 1..]
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'');
                match key {
                    "command" => cur_cmd = val.to_string(),
                    "url" => cur_url = val.to_string(),
                    "enabled" => cur_enabled = val != "false",
                    "args" if val.starts_with('[') && val.ends_with(']') => {
                        let inner = &val[1..val.len() - 1];
                        cur_args = inner
                            .split(',')
                            .map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                    }
                    _ => {}
                }
            }
        }
        flush(
            &mut out,
            &mut cur_name,
            &mut cur_cmd,
            &mut cur_args,
            &mut cur_url,
            &mut cur_enabled,
        );
        out
    }
}
