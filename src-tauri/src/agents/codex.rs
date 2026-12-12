use crate::agents::config_io::*;
use crate::agents::{
    application_exists, command_exists, config_dir_exists, Agent, AgentDescriptor, PlanCtx,
    LEGACY_MCP_MARKER_END, LEGACY_MCP_MARKER_START, LEGACY_PROVIDER_KEY,
};
use crate::model::WireProtocol;
use crate::paths::expand_home;
use serde_json::{json, Value};
use std::fs;

pub struct CodexAgent;

const CODEX_MCP_START: &str = "# --- providerdock mcp ---";
const CODEX_MCP_END: &str = "# --- end providerdock mcp ---";
const CODEX_DEFAULT_BASE_INSTRUCTIONS: &str = "You are Codex, an agent that works alongside the user in their workspace. Collaborate with the user until their goal is completely handled. Inspect files before changing them, prefer targeted patches, verify your work by running commands, and keep responses concise.";
const CODEX_LEGACY_CATALOG: &str = "~/.codex/ai-sub-switch-model-catalog.json";

pub(crate) fn toml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn toml_table_key(name: &str) -> String {
    if !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        name.to_string()
    } else {
        format!("\"{}\"", toml_escape(name))
    }
}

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

pub(crate) fn update_bracket_depth(line: &str, depth: &mut i32) {
    let mut in_str = false;
    let mut quote = '\0';
    let mut escaped = false;
    for c in line.chars() {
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
            break;
        } else if c == '[' {
            *depth += 1;
        } else if c == ']' {
            *depth = (*depth - 1).max(0);
        }
    }
}

pub(crate) fn parse_toml_string_array(val: &str) -> Vec<String> {
    let trimmed = val.trim();
    if !(trimmed.starts_with('[') && trimmed.ends_with(']')) {
        return vec![];
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    let mut out = vec![];
    let mut cur = String::new();
    let mut in_str = false;
    let mut quote = '\0';
    let mut escaped = false;
    let mut has_item = false;

    for c in inner.chars() {
        if in_str {
            if escaped {
                match c {
                    'n' => cur.push('\n'),
                    'r' => cur.push('\r'),
                    't' => cur.push('\t'),
                    '\\' => cur.push('\\'),
                    '"' => cur.push('"'),
                    other => cur.push(other),
                }
                escaped = false;
            } else if c == '\\' && quote == '"' {
                escaped = true;
            } else if c == quote {
                in_str = false;
            } else {
                cur.push(c);
            }
        } else if c == '"' || c == '\'' {
            in_str = true;
            quote = c;
            has_item = true;
        } else if c == ',' {
            if has_item {
                out.push(std::mem::take(&mut cur));
                has_item = false;
            }
        } else if !c.is_whitespace() {
            cur.push(c);
            has_item = true;
        }
    }
    if has_item {
        out.push(cur);
    }
    out
}

/// Remove the ProviderDock-managed MCP block from a Codex `config.toml` string
/// while preserving any user or Codex sections that come after it.
pub(crate) fn strip_codex_managed_mcp_block(text: &str) -> String {
    // 旧版本写的标记块按当前标记处理，升级后能一并清理。
    let normalized = text
        .replace(LEGACY_MCP_MARKER_START, CODEX_MCP_START)
        .replace(LEGACY_MCP_MARKER_END, CODEX_MCP_END);
    let lines: Vec<&str> = normalized.split('\n').collect();
    let Some(start_idx) = lines.iter().position(|l| l.trim() == CODEX_MCP_START) else {
        return normalized;
    };
    let mut end_idx = lines.len();
    if let Some(rel_end) = lines[start_idx + 1..]
        .iter()
        .position(|l| l.trim() == CODEX_MCP_END)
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
            "providerdock".to_string()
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
            let mut bracket_depth = 0i32;
            let target_plain = format!("[model_providers.{}]", provider_key);
            let target_key = format!("[model_providers.{}]", toml_table_key(&provider_key));
            let legacy_target = format!("[model_providers.{}]", LEGACY_PROVIDER_KEY);
            for ln in text.split('\n') {
                let trimmed = ln.trim();
                // Never swallow the ProviderDock MCP marker when skipping our model_providers block.
                if trimmed == CODEX_MCP_START || trimmed == LEGACY_MCP_MARKER_START {
                    in_section = true;
                    skip_section = false;
                } else if bracket_depth == 0 && is_toml_section_header(trimmed) {
                    in_section = true;
                    skip_section = trimmed == target_plain
                        || trimmed == target_key
                        || trimmed == legacy_target;
                }
                if !in_section {
                    if bracket_depth == 0
                        && (trimmed.starts_with("model_provider")
                            || trimmed.starts_with("model =")
                            || trimmed.starts_with("model=")
                            || trimmed.starts_with("model_catalog_json"))
                    {
                        update_bracket_depth(ln, &mut bracket_depth);
                        continue;
                    }
                    top_other_lines.push(ln.to_string());
                } else if !skip_section {
                    other_sections.push(ln.to_string());
                }
                if !is_toml_section_header(trimmed) {
                    update_bracket_depth(ln, &mut bracket_depth);
                }
            }
        }

        let mut lines: Vec<String> = vec![];
        lines.push(format!("model_provider = \"{}\"", toml_escape(&provider_key)));
        if !plan.default_binding.model_id.is_empty() {
            lines.push(format!(
                "model = \"{}\"",
                toml_escape(&plan.default_binding.model_id)
            ));
        }
        lines.push(format!(
            "model_catalog_json = \"{}\"",
            toml_escape(
                &expand_home("~/.codex/providerdock-model-catalog.json")
                    .to_string_lossy()
            )
        ));
        for tl in &top_other_lines {
            if !tl.trim().is_empty() {
                lines.push(tl.clone());
            }
        }
        lines.push(String::new());

        let def_sub = ctx.find_sub(&plan.default_binding.sub_id);
        if plan.route_mode == "proxy" {
            lines.push("[model_providers.providerdock]".into());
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
            lines.push(format!("[model_providers.{}]", toml_table_key(&provider_key)));
            lines.push(format!(
                "name = \"{}\"",
                toml_escape(def_sub.map(|s| s.name.as_str()).unwrap_or(&provider_key))
            ));
            lines.push(format!("base_url = \"{}\"", toml_escape(&ep)));
            lines.push("wire_api = \"responses\"".into());
            lines.push("requires_openai_auth = true".into());
            if let Some(sub) = def_sub {
                if !sub.api_key.is_empty() {
                    lines.push(format!(
                        "experimental_bearer_token = \"{}\"",
                        toml_escape(&sub.api_key)
                    ));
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
        let content = self.preview_config(ctx);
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
            let stripped = strip_codex_managed_mcp_block(&text);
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
        let existing = strip_codex_managed_mcp_block(&existing_raw);
        let mut toml: Vec<String> = vec![];
        if !existing.trim().is_empty() {
            toml.push(existing.trim().to_string());
        }
        let mut mcp_block: Vec<String> = vec![];
        for m in servers {
            let name = str_field(m, "name");
            let transport = str_field(m, "transport").trim().to_string();
            if name.is_empty() || transport.is_empty() {
                continue;
            }
            mcp_block.push(format!("[mcp_servers.{}]", toml_table_key(&name)));
            if is_remote_mcp_transport(&transport) {
                let url = extract_http_url(&transport);
                mcp_block.push(format!("url = \"{}\"", toml_escape(&url)));
                // 远程 MCP 的自定义请求头：[mcp_servers.<name>.http_headers]
                let headers = crate::agents::config_io::m_headers(m);
                if let Some(obj) = headers.as_object() {
                    if !obj.is_empty() {
                        mcp_block.push(format!(
                            "[mcp_servers.{}.http_headers]",
                            toml_table_key(&name)
                        ));
                        for (k, v) in obj {
                            mcp_block.push(format!(
                                "\"{}\" = \"{}\"",
                                toml_escape(k),
                                toml_escape(v.as_str().unwrap_or(""))
                            ));
                        }
                    }
                }
            } else {
                let parts = parse_shell_args(&transport);
                if parts.is_empty() {
                    mcp_block.pop();
                    continue;
                }
                mcp_block.push(format!("command = \"{}\"", toml_escape(&parts[0])));
                let quoted: Vec<String> = parts[1..]
                    .iter()
                    .map(|p| format!("\"{}\"", toml_escape(p)))
                    .collect();
                mcp_block.push(format!("args = [{}]", quoted.join(", ")));
            }
            mcp_block.push(String::new());
        }
        if !mcp_block.is_empty() {
            toml.push(format!("\n{}", CODEX_MCP_START));
            toml.extend(mcp_block);
            toml.push(CODEX_MCP_END.into());
        }
        let final_text = if toml.is_empty() {
            String::new()
        } else {
            format!("{}\n", toml.join("\n").trim())
        };
        atomic_write("codex", "~/.codex/config.toml", &final_text)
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
                    let is_quoted = (sec.starts_with('"') && sec.ends_with('"'))
                        || (sec.starts_with('\'') && sec.ends_with('\''));
                    if is_quoted || !sec.contains('.') {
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
                let raw_val = line[eq + 1..].trim();
                let val = raw_val.trim_matches(|c| c == '"' || c == '\'');
                match key {
                    "command" => cur_cmd = val.replace("\\\\", "\\").replace("\\\"", "\""),
                    "url" => cur_url = val.to_string(),
                    "enabled" => cur_enabled = val != "false",
                    "args" if raw_val.starts_with('[') && raw_val.ends_with(']') => {
                        cur_args = parse_toml_string_array(raw_val);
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
