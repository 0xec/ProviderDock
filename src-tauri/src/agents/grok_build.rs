use crate::agents::codex::{
    is_toml_section_header, parse_toml_string_array, toml_escape, toml_table_key,
};
use crate::agents::config_io::*;
use crate::agents::{
    application_exists, command_exists, config_dir_exists, Agent, AgentDescriptor, PlanCtx,
    LEGACY_MCP_MARKER_END, LEGACY_MCP_MARKER_START, LEGACY_PROVIDER_KEY,
};
use crate::model::WireProtocol;
use crate::paths::expand_home;
use serde_json::{json, Value};
use std::fs;

pub struct GrokBuildAgent;

const GROK_MCP_START: &str = "# --- providerdock mcp ---";
const GROK_MCP_END: &str = "# --- end providerdock mcp ---";

fn config_path() -> &'static str {
    "~/.grok/config.toml"
}

/// 从 TOML 表头 `[model.<name>]` 或 `[mcp_servers.<name>]` 中提取带引号的 `<name>`，
/// 去掉首尾空白，再剥掉两侧引号。非法（引号不配对等）返回 `None`。
fn extract_table_name(prefix: &str, header: &str) -> Option<String> {
    let trimmed = header.trim();
    let inner = trimmed.strip_prefix(prefix)?.strip_suffix(']')?.trim();
    if inner.is_empty() {
        return None;
    }
    if let Some(q) = inner.strip_prefix('"') {
        if !q.ends_with('"') {
            return None;
        }
        return Some(q[1..q.len() - 1].to_string());
    }
    if inner.contains(['.', ' ', '[', ']', '=']) {
        return None;
    }
    Some(inner.to_string())
}

/// 解析 `[model.<name>]` 表头，返回模型名。
fn parse_model_section(header: &str) -> Option<String> {
    extract_table_name("[model.", header)
}

/// 解析 `[mcp_servers.<name>]` 表头，返回服务器名。
fn parse_mcp_section(header: &str) -> Option<String> {
    extract_table_name("[mcp_servers.", header)
}

/// 删除 `text` 中 ProviderDock 托管的区块：
///
/// 1. 托管 MCP 标记块（`GROK_MCP_START`..`GROK_MCP_END`）；
/// 2. `strip_models` 时移除 `[model.providerdock-*]` 表（同步 MCP 时保留）。
///
/// 其余用户与 Grok 自身的配置段落原样保留。
pub(crate) fn strip_grok_managed_blocks(text: &str, strip_models: bool) -> String {
    // 旧版本写的标记块按当前标记处理，升级后能一并清理。
    let normalized = text
        .replace(LEGACY_MCP_MARKER_START, GROK_MCP_START)
        .replace(LEGACY_MCP_MARKER_END, GROK_MCP_END);
    let lines: Vec<&str> = normalized.split('\n').collect();

    // 先剥离 MCP 标记块（含块内的 [mcp_servers.*] 表），与 codex 的处理一致。
    let mcp_start = lines.iter().position(|l| l.trim() == GROK_MCP_START);
    let kept: Vec<&str> = match mcp_start {
        Some(start_idx) => {
            let mut end_idx = lines.len();
            if let Some(rel_end) = lines[start_idx + 1..]
                .iter()
                .position(|l| l.trim() == GROK_MCP_END)
            {
                end_idx = start_idx + 1 + rel_end + 1;
            }
            let mut out: Vec<&str> = Vec::with_capacity(lines.len());
            out.extend_from_slice(&lines[..start_idx]);
            while out.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
                out.pop();
            }
            if end_idx < lines.len() {
                let mut tail_start = end_idx;
                while tail_start < lines.len() && lines[tail_start].trim().is_empty() {
                    tail_start += 1;
                }
                if tail_start < lines.len() {
                    if !out.is_empty() {
                        out.push("");
                    }
                    out.extend_from_slice(&lines[tail_start..]);
                }
            }
            out
        }
        None => lines.clone(),
    };

    if strip_models {
        let mut out: Vec<&str> = Vec::with_capacity(kept.len());
        let mut skip = false;
        for ln in &kept {
            let t = ln.trim();
            if is_toml_section_header(t) {
                let is_managed_model = parse_model_section(t)
                    .map(|n| n.starts_with("providerdock-"))
                    .unwrap_or(false);
                // 托管 [models] 表整表移除（default 指向托管键；用户键可在
                // 下次 setup 时按原样重新写入）。
                skip = is_managed_model || t == "[models]";
            }
            if skip {
                continue;
            }
            out.push(ln);
        }
        out.join("\n")
    } else {
        kept.join("\n")
    }
}

impl Agent for GrokBuildAgent {
    fn id(&self) -> &str {
        "grok-build"
    }

    fn icon_file(&self) -> &str {
        "grok.svg"
    }

    fn is_installed(&self) -> bool {
        command_exists("grok")
            || application_exists(&["Grok Build", "Cursor"])
            || config_dir_exists("~/.grok")
    }

    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            id: "grok-build".into(),
            display_name: "Grok Build".into(),
            icon_glyph: "⚡".into(),
            supports_multi_provider: true,
            primary_config_path: config_path().into(),
            skills_dir: "".into(),
        }
    }

    fn default_ingress_protocol(&self) -> WireProtocol {
        WireProtocol::OpenAiChat
    }

    fn preview_config(&self, ctx: &PlanCtx<'_>) -> String {
        let plan = ctx.plan;
        let real = expand_home(config_path());

        let managed_names: Vec<String> = (0..ctx.ordered().len())
            .map(|i| format!("providerdock-{}-{}", i + 1, i + 1))
            .collect();

        // 收集现有配置中需要保留的内容：非托管 `[model.*]` 表、
        // 其余用户段落，以及托管 MCP 标记块之外的所有内容。
        // `[models]` 表整体跳过并在输出时重建（保留用户额外键，重写 default）。
        let mut top_other: Vec<String> = vec![];
        let mut kept_sections: Vec<String> = vec![];
        let mut models_other: Vec<String> = vec![];
        if real.exists() {
            let text = fs::read_to_string(&real).unwrap_or_default();
            let mut in_section = false;
            let mut skip_section = false;
            let mut in_mcp_block = false;
            for ln in text.split('\n') {
                let trimmed = ln.trim();
                if trimmed == GROK_MCP_END || trimmed == LEGACY_MCP_MARKER_END {
                    in_mcp_block = false;
                }
                if trimmed == GROK_MCP_START || trimmed == LEGACY_MCP_MARKER_START {
                    in_mcp_block = true;
                    in_section = false;
                    continue;
                }
                if in_mcp_block {
                    continue;
                }
                // 多行数组中的 `[` 会出现在行内（如 args = ["a", "["]），
                // 用括号深度避免把数组行误判为表头。
                if is_toml_section_header(trimmed) {
                    in_section = true;
                    if trimmed == "[models]" {
                        // 跳过 [models] 表，其内容单独收集后在输出时重建。
                        in_section = false;
                        continue;
                    }
                    skip_section = parse_model_section(trimmed)
                        .map(|n| managed_names.contains(&n))
                        .unwrap_or(false)
                        || parse_mcp_section(trimmed)
                            .map(|n| n.starts_with(LEGACY_PROVIDER_KEY))
                            .unwrap_or(false);
                } else if trimmed.starts_with('[') {
                    continue;
                }
                if !in_section {
                    // 跳过顶层旧版 default/model 字段（由新 [models] 表接管）。
                    if trimmed.starts_with("default =")
                        || trimmed.starts_with("default=")
                        || trimmed.starts_with("model =")
                        || trimmed.starts_with("model=")
                    {
                        continue;
                    }
                    top_other.push(ln.to_string());
                } else if !skip_section && trimmed == "[models]" {
                    models_other.push(ln.to_string());
                } else if !skip_section {
                    kept_sections.push(ln.to_string());
                }
            }
        }

        let is_proxy = plan.route_mode == "proxy";

        let mut lines: Vec<String> = vec![];
        lines.extend(top_other);
        lines.push(String::new());

        // 托管模型表：每个绑定一个 [model.providerdock-N-N]。
        let ordered = ctx.ordered();
        for (i, b) in ordered.iter().enumerate() {
            let name = format!("providerdock-{}-{}", i + 1, i + 1);
            let sub = ctx.find_sub(&b.sub_id);
            let spec = ctx.find_spec(&b.sub_id, &b.model_id);
            lines.push(format!("[model.{}]", toml_table_key(&name)));
            lines.push(format!("model = \"{}\"", toml_escape(&b.model_id)));
            lines.push(format!(
                "name = \"{}\"",
                match sub {
                    Some(s) => format!(
                        "{} ({})",
                        spec.map(|sp| sp.display_name_for_user()).unwrap_or(b.model_id.as_str()),
                        s.name
                    ),
                    None => b.model_id.clone(),
                }
            ));
            if is_proxy {
                lines.push(format!(
                    "base_url = \"http://127.0.0.1:{}/route/grok-build/v1\"",
                    plan.gateway_port
                ));
                lines.push("api_backend = \"chat_completions\"".into());
                lines.push("api_key = \"local-gateway-token\"".into());
            } else {
                let ep = match sub {
                    Some(s) => crate::agents::endpoint_for_sub(s, WireProtocol::OpenAiChat),
                    None => String::new(),
                };
                if !ep.is_empty() {
                    lines.push(format!("base_url = \"{}\"", toml_escape(&ep)));
                }
                lines.push("api_backend = \"chat_completions\"".into());
                if let Some(s) = sub {
                    if !s.api_key.is_empty() {
                        lines.push(format!("api_key = \"{}\"", toml_escape(&s.api_key)));
                    }
                }
            }
            let ctx_win = spec
                .map(|s| (s.context_limit_k * 1000).max(1000))
                .unwrap_or(200000);
            lines.push(format!("context_window = {}", ctx_win));
            lines.push(String::new());
        }

        // 默认模型：优先默认绑定，否则第一个绑定。
        let default_model = if !plan.default_binding.model_id.is_empty() {
            &plan.default_binding
        } else {
            ordered.first().unwrap_or(&plan.default_binding)
        };
        if !default_model.model_id.is_empty() {
            let idx = ordered
                .iter()
                .position(|x| x.sub_id == default_model.sub_id && x.model_id == default_model.model_id)
                .unwrap_or(0);
            let default_key = format!("providerdock-{}-{}", idx + 1, idx + 1);
            lines.push("[models]".into());
            lines.push(format!(
                "default = \"{}\"",
                toml_escape(&default_key)
            ));
            // 保留用户在 [models] 表内设置的其他键（排除 default 行）。
            for ml in &models_other {
                let t = ml.trim();
                if t.starts_with("default =") || t.starts_with("default=") {
                    continue;
                }
                lines.push(ml.clone());
            }
            lines.push(String::new());
        }

        if !kept_sections.is_empty() {
            lines.extend(kept_sections);
            if !lines.last().map(|l| l.trim().is_empty()).unwrap_or(false) {
                lines.push(String::new());
            }
        }

        format!("{}\n", lines.join("\n").trim())
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let content = self.preview_config(ctx);
        atomic_write("grok-build", config_path(), &content)?;
        Ok(format!("已写入 {}", expand_home(config_path()).display()))
    }

    fn restore(&self) -> Result<(), String> {
        let real = expand_home(config_path());
        if backup_file_path("grok-build", &real).exists() {
            return restore_backup("grok-build", config_path());
        }
        if !real.exists() {
            return Ok(());
        }
        // 全新安装（无备份）：按托管命名规则移除模型表与 MCP 块。
        let text = fs::read_to_string(&real).unwrap_or_default();
        let cleaned = strip_grok_managed_blocks(&text, true);
        write_atomic(
            &real,
            if cleaned.trim().is_empty() {
                b""
            } else {
                cleaned.as_bytes()
            },
        )
        .map_err(|e| format!("还原 Grok Build 配置失败：{}", e))
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        let real = expand_home(config_path());
        let existing_raw = if real.exists() {
            fs::read_to_string(&real).unwrap_or_default()
        } else {
            String::new()
        };
        // 同步 MCP 时保留托管模型表，只替换 MCP 标记块。
        let existing = strip_grok_managed_blocks(&existing_raw, false);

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
            toml.push(format!("\n{}", GROK_MCP_START));
            toml.extend(mcp_block);
            toml.push(GROK_MCP_END.into());
        }
        let final_text = if toml.is_empty() {
            String::new()
        } else {
            format!("{}\n", toml.join("\n").trim())
        };
        atomic_write("grok-build", config_path(), &final_text)
    }

    fn scan_mcp(&self) -> Vec<Value> {
        let real = expand_home(config_path());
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
                if let Some(sec) = parse_mcp_section(line) {
                    cur_name = sec;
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