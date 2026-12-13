use crate::agents::codex::{
    is_toml_section_header,
};
use crate::agents::config_io::*;
use crate::agents::{
    application_exists, command_exists, config_dir_exists, Agent, AgentDescriptor, PlanCtx,
    LEGACY_MCP_MARKER_END, LEGACY_MCP_MARKER_START,
};
use crate::model::WireProtocol;
use crate::paths::{backups_dir, expand_home};
use serde_json::Value;
use std::fs;
use std::path::Path;
use toml_edit::{DocumentMut, Item, Table};

pub struct GrokBuildAgent;

const GROK_OLD_MCP_START: &str = "# --- providerdock mcp ---";
const GROK_OLD_MCP_END: &str = "# --- end providerdock mcp ---";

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

/// 删除 `text` 中 ProviderDock 托管的区块：
///
/// 1. 托管 MCP 标记块（`GROK_OLD_MCP_START`..`GROK_OLD_MCP_END`）；
/// 2. `strip_models` 时移除 `[model.providerdock-*]` 表（同步 MCP 时保留）。
///
/// 其余用户与 Grok 自身的配置段落原样保留。
pub(crate) fn strip_grok_managed_blocks(text: &str, strip_models: bool) -> String {
    // 旧版本写的标记块按当前标记处理，升级后能一并清理。
    let normalized = text
        .replace(LEGACY_MCP_MARKER_START, GROK_OLD_MCP_START)
        .replace(LEGACY_MCP_MARKER_END, GROK_OLD_MCP_END);
    let lines: Vec<&str> = normalized.split('\n').collect();

    // 先剥离 MCP 标记块（含块内的 [mcp_servers.*] 表），与 codex 的处理一致。
    let mcp_start = lines.iter().position(|l| l.trim() == GROK_OLD_MCP_START);
    let kept: Vec<&str> = match mcp_start {
        Some(start_idx) => {
            let mut end_idx = lines.len();
            if let Some(rel_end) = lines[start_idx + 1..]
                .iter()
                .position(|l| l.trim() == GROK_OLD_MCP_END)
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

fn build_grok_config(ctx: &PlanCtx<'_>) -> Result<String, String> {
    let plan = ctx.plan;
    let real = expand_home(config_path());
    let mut doc: DocumentMut = if real.exists() {
        let text = fs::read_to_string(&real).unwrap_or_default();
        text.parse()
            .map_err(|e| format!("{} 解析失败：{}", real.display(), e))?
    } else {
        DocumentMut::new()
    };

    let root = doc.as_table_mut();
    // 旧版顶层标量键由 [models] 表接管；同名子表（[model.*]）不受影响。
    for key in ["default", "model"] {
        if root.get(key).map(|i| i.is_value()).unwrap_or(false) {
            root.remove(key);
        }
    }
    if let Some(model_tbl) = root.get_mut("model").and_then(|i| i.as_table_mut()) {
        let managed: Vec<String> = model_tbl
            .iter()
            .filter(|(k, _)| k.starts_with("providerdock-"))
            .map(|(k, _)| k.to_string())
            .collect();
        for name in managed {
            model_tbl.remove(&name);
        }
    }

    let is_proxy = plan.route_mode == "proxy";
    let ordered = ctx.ordered();
    for (i, b) in ordered.iter().enumerate() {
        let name = format!("providerdock-{}-{}", i + 1, i + 1);
        let sub = ctx.find_sub(&b.sub_id);
        let spec = ctx.find_spec(&b.sub_id, &b.model_id);
        let mut table = Table::new();
        table.insert("model", toml_edit::value(b.model_id.as_str()));
        table.insert(
            "name",
            toml_edit::value(match sub {
                Some(s) => format!(
                    "{} ({})",
                    spec.map(|sp| sp.display_name_for_user())
                        .unwrap_or(b.model_id.as_str()),
                    s.name
                ),
                None => b.model_id.clone(),
            }),
        );
        if is_proxy {
            table.insert(
                "base_url",
                toml_edit::value(format!(
                    "http://127.0.0.1:{}/route/grok-build/v1",
                    plan.gateway_port
                )),
            );
            table.insert("api_backend", toml_edit::value("chat_completions"));
            table.insert("api_key", toml_edit::value("local-gateway-token"));
        } else {
            let ep = match sub {
                Some(s) => crate::agents::endpoint_for_sub(s, WireProtocol::OpenAiChat),
                None => String::new(),
            };
            if !ep.is_empty() {
                table.insert("base_url", toml_edit::value(ep));
            }
            table.insert("api_backend", toml_edit::value("chat_completions"));
            if let Some(s) = sub {
                if !s.api_key.is_empty() {
                    table.insert("api_key", toml_edit::value(s.api_key.as_str()));
                }
            }
        }
        let ctx_win = spec
            .map(|s| (s.context_limit_k * 1000).max(1000))
            .unwrap_or(200000);
        table.insert("context_window", toml_edit::value(ctx_win as i64));
        if root.get("model").is_none() {
            root.insert("model", Item::Table(Table::new()));
        }
        if let Some(model_tbl) = root.get_mut("model").and_then(|i| i.as_table_mut()) {
            model_tbl.insert(name.as_str(), Item::Table(table));
        }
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
        if root.get("models").is_none() {
            root.insert("models", Item::Table(Table::new()));
        }
        if let Some(models) = root.get_mut("models").and_then(|i| i.as_table_mut()) {
            models.insert("default", toml_edit::value(default_key));
        }
    }

    Ok(doc.to_string())
}

pub(crate) fn reset_grok_build_in(
    config_file: &Path,
    backup_root: &Path,
) -> Result<String, String> {
    if config_file.is_file() {
        atomic_replace(config_file, "")?;
    }
    clear_agent_backups_in(backup_root, &["grok-build"]);
    Ok("已重置 Grok Build 为官方默认配置".into())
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
        build_grok_config(ctx).unwrap_or_default()
    }

    fn preview_config_with_mcp(&self, ctx: &PlanCtx<'_>, mcp_servers: &[Value]) -> String {
        let base = self.preview_config(ctx);
        if mcp_servers.is_empty() {
            return base;
        }
        crate::agents::config_io::merge_mcp_servers_into_toml(
            "grok-build",
            config_path(),
            &base,
            mcp_servers,
            &[
                (GROK_OLD_MCP_START, GROK_OLD_MCP_END),
                (LEGACY_MCP_MARKER_START, LEGACY_MCP_MARKER_END),
            ],
        )
        .map(|m| m.text)
        .unwrap_or(base)
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let content = build_grok_config(ctx)?;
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
        let text = strip_grok_managed_blocks(&text, true);
        let cleaned = crate::agents::config_io::remove_owned_mcp_servers_from_toml(
            "grok-build",
            config_path(),
            &text,
            &[
                (GROK_OLD_MCP_START, GROK_OLD_MCP_END),
                (LEGACY_MCP_MARKER_START, LEGACY_MCP_MARKER_END),
            ],
        );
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
        let merged = crate::agents::config_io::merge_mcp_servers_into_toml(
            "grok-build",
            config_path(),
            &existing_raw,
            servers,
            &[
                (GROK_OLD_MCP_START, GROK_OLD_MCP_END),
                (LEGACY_MCP_MARKER_START, LEGACY_MCP_MARKER_END),
            ],
        )?;
        atomic_write("grok-build", config_path(), &merged.text)?;
        crate::agents::config_io::record_mcp_owned_names(
            "grok-build",
            config_path(),
            &merged.owned,
        );
        Ok(())
    }

    fn scan_mcp(&self) -> Vec<Value> {
        let text = fs::read_to_string(expand_home(config_path())).unwrap_or_default();
        crate::agents::config_io::scan_toml_mcp(&text)
    }

    fn reset_to_factory_default(&self) -> Result<String, String> {
        reset_grok_build_in(&expand_home(config_path()), &backups_dir())
    }

    fn local_usage_capability(&self) -> crate::agents::LocalUsageCapability {
        crate::agents::LocalUsageCapability {
            support: "full",
            note: "只读解析 ~/.grok/sessions/**/usage.json（按 Turn 与模型汇总，含精确成本）",
        }
    }

    fn local_usage_source(&self) -> Option<Box<dyn crate::usage_import::UsageSource>> {
        Some(Box::new(crate::usage_import::grok_build::GrokBuildUsageSource::default()))
    }
}
