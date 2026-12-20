use crate::agents::config_io::*;
use crate::agents::{
    application_exists, command_exists, config_dir_exists, Agent, AgentDescriptor, PlanCtx,
};
use crate::model::WireProtocol;
use crate::paths::{backups_dir, expand_home};
use serde_json::Value;
use std::fs;
use std::path::Path;
use toml_edit::{DocumentMut, Item, Table};

pub struct GrokBuildAgent;

fn config_path() -> &'static str {
    "~/.grok/config.toml"
}

/// 删除 Grok Build 配置中 ProviderDock 托管的模型表：
/// `[model.providerdock-*]` 与 `[models]`，其余内容（含注释）原样保留。
pub(crate) fn strip_grok_managed_models(text: &str) -> String {
    let Ok(mut doc) = text.parse::<DocumentMut>() else {
        return text.to_string();
    };
    let mut removal = ManagedTableRemoval::default();
    if let Some(model_tbl) = doc.get_mut("model").and_then(|item| item.as_table_mut()) {
        let managed: Vec<String> = model_tbl
            .iter()
            .map(|(name, _)| name.to_string())
            .filter(|name| name.starts_with("providerdock-"))
            .collect();
        for name in managed {
            removal.remove(model_tbl, &name);
        }
    }
    removal.remove(doc.as_table_mut(), "models");
    removal.finish(&mut doc)
}

fn build_grok_config(ctx: &PlanCtx<'_>) -> Result<String, String> {
    let plan = ctx.plan;
    let real = expand_home(config_path());
    let mut doc: DocumentMut = if real.exists() {
        let text = fs::read_to_string(&real)
            .map_err(|e| format!("读取 Grok Build 配置失败：{} ({})", real.display(), e))?;
        text.parse()
            .map_err(|e| format!("{} 解析失败：{}", real.display(), e))?
    } else {
        DocumentMut::new()
    };

    let root = doc.as_table_mut();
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
    let exposed_map = ctx.exposed_model_map();
    for (i, b) in ordered.iter().enumerate() {
        let name = format!("providerdock-{}-{}", i + 1, i + 1);
        let sub = ctx.find_sub(&b.sub_id);
        let spec = ctx.find_spec(&b.sub_id, &b.model_id);
        let mut table = Table::new();
        let info = exposed_map.get(&(b.sub_id.clone(), b.model_id.clone()));
        let exposed_id = if is_proxy {
            info.map(|v| v.exposed_id.as_str())
                .unwrap_or(b.model_id.as_str())
        } else {
            b.model_id.as_str()
        };
        let display_name = info
            .map(|v| v.display_name.as_str())
            .unwrap_or_else(|| ctx.model_display_name(&b.sub_id, &b.model_id));
        table.insert("model", toml_edit::value(exposed_id));
        table.insert("name", toml_edit::value(display_name));
        if is_proxy {
            table.insert(
                "base_url",
                toml_edit::value(format!(
                    "http://127.0.0.1:{}/route/grok-build/v1",
                    plan.gateway_port
                )),
            );
            table.insert("api_backend", toml_edit::value("chat_completions"));
            table.insert("api_key", toml_edit::value(crate::gateway_auth::agent_gateway_token()));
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
            .map(|s| i64::from(s.context_limit_k).saturating_mul(1000).max(1000))
            .unwrap_or(200000);
        table.insert("context_window", toml_edit::value(ctx_win));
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
        )
        .map(|m| m.text)
        .unwrap_or(base)
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let content = build_grok_config(ctx)?;
        atomic_write_private("grok-build", config_path(), &content)?;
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
        // 全新安装（无备份）：按托管命名规则移除模型表与 MCP 条目。
        let text = fs::read_to_string(&real)
            .map_err(|e| format!("读取 Grok Build 配置失败：{} ({})", real.display(), e))?;
        let text = strip_grok_managed_models(&text);
        let cleaned = crate::agents::config_io::remove_owned_mcp_servers_from_toml(
            "grok-build",
            config_path(),
            &text,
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
            fs::read_to_string(&real)
                .map_err(|e| format!("读取 Grok Build 配置失败：{} ({})", real.display(), e))?
        } else {
            String::new()
        };
        let merged = crate::agents::config_io::merge_mcp_servers_into_toml(
            "grok-build",
            config_path(),
            &existing_raw,
            servers,
        )?;
        atomic_write_private("grok-build", config_path(), &merged.text)?;
        crate::agents::config_io::record_mcp_owned_entries_in_file(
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
}
