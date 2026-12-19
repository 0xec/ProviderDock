//! ZCode：桌面端和 CLI 共用 `~/.zcode/v2/provider_config.json`。
//!
//! 只合并 `providerdock*` 规则。日常 restore 不用整份 `.orig` 覆盖，
//! 因为启用之后桌面端可能又写入了新的账号 provider。`.orig` 只是首次写入留下的诊断副本。
//! MCP 不进这份文件，由 `mcp` 模块双写 CLI 的两份配置。

mod mcp;

#[cfg(test)]
mod tests;

use crate::agents::config_io::*;
use crate::agents::{
    anthropic_endpoint_for_sub, application_exists, command_exists, config_dir_exists,
    endpoint_for_sub, protocol_for_sub, sanitize_ascii_slug, Agent, AgentDescriptor, PlanCtx,
};
use crate::model::{AgentBinding, WireProtocol};
use crate::paths::{backups_dir, expand_home};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

pub struct ZcodeAgent;

const PROVIDER_FILE: &str = "~/.zcode/v2/provider_config.json";
const GATEWAY_TOKEN: &str = "local-gateway-token";

fn is_our_id(id: &str) -> bool {
    id == "providerdock" || id.starts_with("providerdock-")
}

fn is_reserved(id: &str) -> bool {
    matches!(id, "bigmodel" | "zai" | "glm") || id.starts_with("account:")
}

fn canonical(proto: WireProtocol) -> &'static str {
    match proto {
        WireProtocol::OpenAiChat => "providerdock",
        WireProtocol::OpenAiResponses => "providerdock-responses",
        WireProtocol::Anthropic => "providerdock-anthropic",
    }
}

fn api_type(proto: WireProtocol) -> &'static str {
    match proto {
        WireProtocol::OpenAiChat => "openai-chat-completions",
        WireProtocol::OpenAiResponses => "openai-responses",
        WireProtocol::Anthropic => "anthropic-messages",
    }
}

fn proxy_base(port: u16, proto: WireProtocol) -> String {
    if proto == WireProtocol::Anthropic {
        format!("http://127.0.0.1:{port}/route/zcode")
    } else {
        format!("http://127.0.0.1:{port}/route/zcode/v1")
    }
}

fn sidecar_path() -> PathBuf {
    backups_dir()
        .join("zcode")
        .join("default-model-selection.json")
}

struct Group {
    proto: WireProtocol,
    base: String,
    api_key: String,
    sub_id: String,
    model_ids: Vec<String>,
    holds_default: bool,
    default_model: String,
}

fn active_bindings(ctx: &PlanCtx<'_>) -> Vec<AgentBinding> {
    ctx.ordered()
        .into_iter()
        .filter(|b| !b.sub_id.trim().is_empty() && !b.model_id.trim().is_empty())
        .collect()
}

fn choose_default<'a>(ctx: &'a PlanCtx<'a>, ordered: &'a [AgentBinding]) -> &'a AgentBinding {
    ordered
        .iter()
        .find(|b| {
            b.sub_id == ctx.plan.default_binding.sub_id
                && b.model_id == ctx.plan.default_binding.model_id
        })
        .unwrap_or(&ordered[0])
}

fn slugged(sub_id: &str, used: &mut HashSet<String>) -> Result<String, String> {
    let slug = sanitize_ascii_slug(sub_id).unwrap_or_else(|| "sub".into());
    let mut id = format!("providerdock-{slug}");
    if id == "providerdock-responses" || id == "providerdock-anthropic" {
        id.push_str("-key");
    }
    if is_reserved(&id) || !is_our_id(&id) {
        return Err(format!("拒绝写入保留的 providerId：{id}"));
    }
    if used.insert(id.clone()) {
        return Ok(id);
    }
    let mut n = 2u32;
    loop {
        let candidate = format!("{id}-{n}");
        if is_reserved(&candidate) {
            return Err(format!("拒绝写入保留的 providerId：{candidate}"));
        }
        if used.insert(candidate.clone()) {
            return Ok(candidate);
        }
        n += 1;
    }
}

fn build_groups(ctx: &PlanCtx<'_>) -> Result<Vec<Group>, String> {
    let ordered = active_bindings(ctx);
    if ordered.is_empty() {
        return Err("没有可写入 ZCode 的模型绑定".into());
    }
    let proxy = ctx.plan.route_mode == "proxy";
    let exposed = ctx.exposed_model_map();
    let default_binding = choose_default(ctx, &ordered);
    let mut groups: Vec<Group> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for binding in &ordered {
        let sub = ctx
            .find_sub(&binding.sub_id)
            .ok_or_else(|| format!("找不到订阅 {}", binding.sub_id))?;
        let proto = protocol_for_sub(Some(sub));
        let base = if proxy {
            proxy_base(ctx.plan.gateway_port, proto)
        } else if proto == WireProtocol::Anthropic {
            anthropic_endpoint_for_sub(Some(sub))
        } else {
            endpoint_for_sub(sub, proto)
        };
        let api_key = if proxy {
            GATEWAY_TOKEN.to_string()
        } else {
            sub.api_key.clone()
        };
        let exposed_id = exposed
            .get(&(binding.sub_id.clone(), binding.model_id.clone()))
            .map(|info| info.exposed_id.clone())
            .unwrap_or_else(|| binding.model_id.clone());
        let holds_default = binding.sub_id == default_binding.sub_id
            && binding.model_id == default_binding.model_id;
        let key = format!("{proto:?}\n{base}\n{api_key}");
        if let Some(slot) = index.get(&key).copied() {
            groups[slot].model_ids.push(exposed_id.clone());
            if holds_default {
                groups[slot].holds_default = true;
                groups[slot].default_model = exposed_id;
            }
        } else {
            index.insert(key, groups.len());
            groups.push(Group {
                proto,
                base,
                api_key,
                sub_id: binding.sub_id.clone(),
                model_ids: vec![exposed_id.clone()],
                holds_default,
                default_model: if holds_default {
                    exposed_id
                } else {
                    String::new()
                },
            });
        }
    }
    Ok(groups)
}

fn assign_ids(groups: &[Group]) -> Result<Vec<String>, String> {
    let mut counts = [0usize; 3];
    for group in groups {
        let idx = match group.proto {
            WireProtocol::OpenAiChat => 0,
            WireProtocol::OpenAiResponses => 1,
            WireProtocol::Anthropic => 2,
        };
        counts[idx] += 1;
    }
    let mut used = HashSet::new();
    let mut ids = Vec::with_capacity(groups.len());
    for group in groups {
        let idx = match group.proto {
            WireProtocol::OpenAiChat => 0,
            WireProtocol::OpenAiResponses => 1,
            WireProtocol::Anthropic => 2,
        };
        let id = if counts[idx] <= 1 {
            let id = canonical(group.proto).to_string();
            if is_reserved(&id) {
                return Err(format!("拒绝写入保留的 providerId：{id}"));
            }
            used.insert(id.clone());
            id
        } else {
            slugged(&group.sub_id, &mut used)?
        };
        ids.push(id);
    }
    Ok(ids)
}

fn load_root() -> Result<Value, String> {
    let path = expand_home(PROVIDER_FILE);
    if !path.exists() {
        return Ok(json!({"schemaVersion": 1, "config": {}}));
    }
    let text =
        fs::read_to_string(&path).map_err(|e| format!("无法读取 {}：{e}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(json!({"schemaVersion": 1, "config": {}}));
    }
    let root: Value = serde_json::from_str(&text)
        .map_err(|e| format!("ZCode provider 配置解析失败：{e}（已中止写入）"))?;
    if !root.is_object() {
        return Err("ZCode provider 配置根节点不是对象，已中止写入".into());
    }
    if let Some(config) = root.get("config") {
        if !config.is_object() {
            return Err("ZCode provider 配置的 config 不是对象，已中止写入".into());
        }
    }
    match root.pointer("/config/providerConfigRules/providerRules") {
        None | Some(Value::Array(_)) => Ok(root),
        Some(_) => Err("providerRules 不是数组，已中止写入".into()),
    }
}

fn access_type(rule: &Value) -> Option<&str> {
    rule.pointer("/config/access/type").and_then(|v| v.as_str())
}

struct Merged {
    value: Value,
    previous_selection: Value,
}

fn merge(ctx: &PlanCtx<'_>) -> Result<Merged, String> {
    let groups = build_groups(ctx)?;
    let ids = assign_ids(&groups)?;
    let mut root = load_root()?;
    let previous_selection = root
        .pointer("/config/defaultModelSelection")
        .cloned()
        .unwrap_or(Value::Null);
    let existing = root
        .pointer("/config/providerConfigRules/providerRules")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    for rule in &existing {
        let id = rule
            .get("providerId")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !is_our_id(id) {
            continue;
        }
        if let Some(kind) = access_type(rule) {
            if kind != "api-key" {
                return Err(format!("已有 {id} 的 access.type 为 {kind}，拒绝覆盖"));
            }
        }
    }

    let mut kept = Vec::new();
    for rule in existing {
        let id = rule
            .get("providerId")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if !is_our_id(id) {
            kept.push(rule);
        }
    }

    let mut selection = Value::Null;
    for (group, id) in groups.iter().zip(ids.iter()) {
        if is_reserved(id) || !is_our_id(id) {
            return Err(format!("拒绝写入保留的 providerId：{id}"));
        }
        kept.push(json!({
            "providerId": id,
            "config": {
                "group": "standard-personal",
                "access": {"type": "api-key", "apiKey": group.api_key},
                "api": {"type": api_type(group.proto), "baseUrl": group.base},
                "personalModelIds": group.model_ids,
            }
        }));
        if group.holds_default {
            selection = json!({"providerId": id, "modelId": group.default_model});
        }
    }

    let obj = root
        .as_object_mut()
        .ok_or("ZCode provider 配置根节点不是对象")?;
    obj.entry("schemaVersion").or_insert(json!(1));
    let config = obj.entry("config").or_insert_with(|| json!({}));
    let config_obj = config
        .as_object_mut()
        .ok_or("ZCode provider 配置的 config 不是对象")?;
    {
        let wrap = config_obj
            .entry("providerConfigRules")
            .or_insert_with(|| json!({}));
        let wrap_obj = wrap
            .as_object_mut()
            .ok_or("providerConfigRules 不是对象，已中止写入")?;
        wrap_obj.insert("providerRules".into(), Value::Array(kept));
    }
    config_obj.insert("defaultModelSelection".into(), selection);
    Ok(Merged {
        value: root,
        previous_selection,
    })
}

fn to_pretty(value: &Value) -> Result<String, String> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| format!("序列化 ZCode provider 配置失败：{e}"))?;
    Ok(format!("{text}\n"))
}

fn save_sidecar_once(selection: &Value) -> Result<(), String> {
    let path = sidecar_path();
    if path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("无法创建备份目录：{e}"))?;
    }
    let body = json!({"defaultModelSelection": selection});
    let text =
        serde_json::to_string_pretty(&body).map_err(|e| format!("序列化默认模型旁路失败：{e}"))?;
    write_atomic(&path, text.as_bytes()).map_err(|e| format!("无法写入默认模型旁路：{e}"))?;
    Ok(())
}

fn read_sidecar() -> Option<Value> {
    let text = fs::read_to_string(sidecar_path()).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    Some(
        value
            .get("defaultModelSelection")
            .cloned()
            .unwrap_or(Value::Null),
    )
}

fn current_default_provider(root: &Value) -> String {
    root.pointer("/config/defaultModelSelection/providerId")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

/// 删掉本程序的规则，并把启用前记下的默认模型写回去。
/// 不调用 `restore_backup`：整份 `.orig` 会抹掉启用之后桌面端新增的账号 provider。
fn restore_provider() -> Result<(), String> {
    let path = expand_home(PROVIDER_FILE);
    if !path.is_file() {
        return Ok(());
    }
    let mut root = load_root()?;
    let existing = root
        .pointer("/config/providerConfigRules/providerRules")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let kept: Vec<Value> = existing
        .into_iter()
        .filter(|rule| {
            let id = rule
                .get("providerId")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            !is_our_id(id)
        })
        .collect();
    let saved = read_sidecar();
    let default_is_ours = is_our_id(&current_default_provider(&root));
    let clear_default = saved.is_none() && default_is_ours;
    let config = root
        .as_object_mut()
        .and_then(|obj| obj.get_mut("config"))
        .and_then(|config| config.as_object_mut());
    if let Some(config) = config {
        if let Some(wrap) = config
            .get_mut("providerConfigRules")
            .and_then(|v| v.as_object_mut())
        {
            wrap.insert("providerRules".into(), Value::Array(kept));
        }
        match saved {
            Some(Value::Null) => {
                if default_is_ours {
                    config.remove("defaultModelSelection");
                }
            }
            Some(value) => {
                config.insert("defaultModelSelection".into(), value);
            }
            None if clear_default => {
                config.remove("defaultModelSelection");
            }
            None => {}
        }
    }
    atomic_replace_private(PROVIDER_FILE, &to_pretty(&root)?)?;
    remove_file_if_exists(&sidecar_path())
}

impl Agent for ZcodeAgent {
    fn id(&self) -> &str {
        "zcode"
    }

    fn icon_file(&self) -> &str {
        "zcode.svg"
    }

    fn is_installed(&self) -> bool {
        command_exists("zcode") || config_dir_exists("~/.zcode") || application_exists(&["ZCode"])
    }

    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            id: "zcode".into(),
            display_name: "ZCode".into(),
            icon_glyph: "✶".into(),
            supports_multi_provider: true,
            primary_config_path: PROVIDER_FILE.into(),
            skills_dir: "~/.zcode/skills".into(),
        }
    }

    fn preview_config(&self, ctx: &PlanCtx<'_>) -> String {
        merge(ctx)
            .and_then(|merged| to_pretty(&merged.value))
            .unwrap_or_else(|err| err)
    }

    fn preview_config_with_mcp(&self, ctx: &PlanCtx<'_>, _mcp_servers: &[Value]) -> String {
        // MCP 写在 CLI 的两份文件里，不能出现在 provider 预览中。
        self.preview_config(ctx)
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let merged = merge(ctx)?;
        save_sidecar_once(&merged.previous_selection)?;
        atomic_write_private("zcode", PROVIDER_FILE, &to_pretty(&merged.value)?)?;
        Ok("已写入 ZCode 配置".into())
    }

    fn restore(&self) -> Result<(), String> {
        restore_provider()
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        mcp::sync(servers)
    }

    fn scan_mcp(&self) -> Vec<Value> {
        mcp::scan()
    }

    fn reset_to_factory_default(&self) -> Result<String, String> {
        restore_provider()?;
        clear_agent_backups_in(
            &backups_dir(),
            &["zcode", "zcode_mcp_config", "zcode_mcp_setting"],
        );
        Ok("已重置 ZCode 的 ProviderDock 配置".into())
    }
}
