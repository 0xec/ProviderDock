use crate::model::*;
use crate::paths::{expand_home, backups_dir};
use crate::providers::strip_bearer;
use serde_json::{json, Map, Value};
use std::fs;
use std::path::{Path, PathBuf};

// ---------- Agent descriptor ----------

#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDescriptor {
    pub id: String,
    pub display_name: String,
    pub icon_glyph: String,
    pub supports_multi_provider: bool,
    pub primary_config_path: String,
    pub skills_dir: String,
}

pub fn builtin_agents() -> Vec<AgentDescriptor> {
    let a = |id: &str, name: &str, glyph: &str, multi: bool, path: &str, skills: &str| AgentDescriptor {
        id: id.into(),
        display_name: name.into(),
        icon_glyph: glyph.into(),
        supports_multi_provider: multi,
        primary_config_path: path.into(),
        skills_dir: skills.into(),
    };
    vec![
        a("opencode", "OpenCode", "▣", true, "~/.config/opencode/opencode.json", "~/.config/opencode/skills"),
        a("claude", "Claude Code", "✳", false, "~/.claude/settings.json", "~/.claude/skills"),
        a("claude-desktop", "Claude Desktop", "✳", true, "", ""),
        a("codex", "Codex", "◎", true, "~/.codex/config.toml", "~/.codex/skills"),
        a("omp", "omp", "π", true, "~/.omp/agent/models.yml", "~/.omp/agent/skills"),
        a("antigravity", "Antigravity", "▲", true, "~/.gemini/config/config.json", "~/.gemini/config/skills"),
    ]
}

pub fn agent_by_id(id: &str) -> Option<AgentDescriptor> {
    builtin_agents().into_iter().find(|a| a.id == id)
}

// ---------- Plan context ----------

pub struct PlanCtx<'a> {
    pub plan: &'a AgentConfigPlan,
    pub subscriptions: &'a [SubscriptionAccount],
}

impl<'a> PlanCtx<'a> {
    pub fn find_sub(&self, sub_id: &str) -> Option<&'a SubscriptionAccount> {
        self.subscriptions.iter().find(|s| s.id == sub_id)
    }
    pub fn find_spec(&self, sub_id: &str, model_id: &str) -> Option<&'a ModelSpec> {
        self.find_sub(sub_id)
            .and_then(|s| s.models.iter().find(|m| m.id == model_id))
    }
    pub fn ordered(&self) -> Vec<AgentBinding> {
        ordered_bindings_default_first(self.plan)
    }
}

// ---------- File helpers ----------

pub fn backup_file_path(agent_id: &str, real: &Path) -> PathBuf {
    let name = real.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
    backups_dir().join(agent_id).join(format!("{}.orig", name))
}

fn ensure_backup(agent_id: &str, real: &Path) {
    if !real.exists() {
        return;
    }
    let bak = backup_file_path(agent_id, real);
    if bak.exists() {
        return;
    }
    if let Some(parent) = bak.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::copy(real, &bak);
}

fn write_atomic(real: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = real.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = real.with_extension(format!(
        "{}.tmp",
        real.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default()
    ));
    fs::write(&tmp, bytes)?;
    match fs::rename(&tmp, real) {
        Ok(()) => Ok(()),
        Err(_) => {
            // Fall back to direct write (Windows may lock the target).
            fs::write(real, bytes)?;
            let _ = fs::remove_file(&tmp);
            Ok(())
        }
    }
}

pub fn atomic_write(agent_id: &str, path_template: &str, content: &str) -> Result<(), String> {
    let real = expand_home(path_template);
    ensure_backup(agent_id, &real);
    write_atomic(&real, content.as_bytes()).map_err(|e| format!("原子写入失败：{} ({})", real.display(), e))
}

pub fn atomic_replace(path: &Path, content: &str) -> Result<(), String> {
    write_atomic(path, content.as_bytes()).map_err(|e| format!("原子写入失败：{} ({})", path.display(), e))
}

pub fn restore_backup(agent_id: &str, path_template: &str) -> Result<(), String> {
    let real = expand_home(path_template);
    let bak = backup_file_path(agent_id, &real);
    if !bak.exists() {
        return Ok(());
    }
    let bytes = fs::read(&bak).map_err(|e| format!("无法读取备份：{} ({})", bak.display(), e))?;
    write_atomic(&real, &bytes).map_err(|e| format!("还原提交失败：{} ({})", real.display(), e))
}

pub fn restore_backup_if_exists(agent_id: &str, path_template: &str) -> Result<(), String> {
    let real = expand_home(path_template);
    if !backup_file_path(agent_id, &real).exists() {
        return Ok(());
    }
    restore_backup(agent_id, path_template)
}

fn read_jsonc(path: &Path) -> Value {
    match fs::read_to_string(path) {
        Ok(text) => {
            let stripped = strip_jsonc(&text);
            serde_json::from_str(&stripped).unwrap_or(json!({}))
        }
        Err(_) => json!({}),
    }
}

fn strip_jsonc(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut in_str = false;
    let mut escaped = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
        } else if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
        } else if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            if i < chars.len() {
                out.push('\n');
                i += 1;
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn json_pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| "{}".to_string())
}

// ---------- shared bits ----------

fn model_spec_to_opencode(spec: Option<&ModelSpec>, fallback_name: &str) -> Value {
    let mut obj = Map::new();
    obj.insert("name".into(), json!(fallback_name));
    if let Some(spec) = spec {
        obj.insert(
            "limit".into(),
            json!({
                "context": spec.context_limit_k * 1000,
                "output": spec.max_output_tokens_k * 1000,
            }),
        );
        let mut inputs: Vec<String> = spec.input_modalities.clone();
        if inputs.is_empty() {
            inputs.push("text".into());
        }
        let mut caps = Map::new();
        caps.insert("tools".into(), json!(true));
        caps.insert("input".into(), json!(inputs));
        caps.insert("output".into(), json!(["text"]));
        if !spec.reasoning_levels.is_empty() {
            caps.insert(
                "reasoning".into(),
                json!({
                    "supported": true,
                    "toggle": true,
                    "effort": spec.reasoning_levels,
                }),
            );
        }
        obj.insert("capabilities".into(), Value::Object(caps));
    }
    Value::Object(obj)
}

pub fn anthropic_endpoint(sub: Option<&SubscriptionAccount>) -> String {
    let sub = match sub {
        Some(s) => s,
        None => return "https://api.anthropic.com".to_string(),
    };
    match sub.provider_id.as_str() {
        "opencode" if sub.endpoint.to_lowercase().contains("opencode.ai/zen/go") => {
            "https://opencode.ai/inference/go/anthropic".to_string()
        }
        "deepseek" if sub.endpoint.to_lowercase().contains("api.deepseek.com") => {
            "https://api.deepseek.com/anthropic".to_string()
        }
        "glm" if sub.endpoint.to_lowercase().contains("open.bigmodel.cn/api/paas") => {
            "https://open.bigmodel.cn/api/anthropic".to_string()
        }
        "minimax" => {
            let mut ep = sub.endpoint.trim().trim_end_matches('/').to_string();
            if ep.ends_with("/v1") {
                ep.truncate(ep.len() - 3);
            }
            format!("{}/anthropic", ep)
        }
        "command" => sub.endpoint.trim().trim_end_matches('/').trim_end_matches("/v1").to_string(),
        _ => {
            let mut ep = sub.endpoint.trim().trim_end_matches('/').to_string();
            if ep.ends_with("/v1") {
                ep.truncate(ep.len() - 3);
            }
            if ep.is_empty() {
                "https://api.anthropic.com".to_string()
            } else {
                ep
            }
        }
    }
}

fn mcp_json_map(servers: &[Value], opencode_format: bool) -> Value {
    let mut out = Map::new();
    for m in servers {
        let name = s(m, "name");
        let transport = s(m, "transport").trim().to_string();
        if name.is_empty() {
            continue;
        }
        let lower = transport.to_lowercase();
        if lower.starts_with("sse") || lower.starts_with("http") {
            let url = match transport.find("http") {
                Some(idx) => transport[idx..].trim().to_string(),
                None => transport.trim().to_string(),
            };
            if opencode_format {
                out.insert(name, json!({"type": "remote", "url": url, "enabled": true}));
            } else {
                out.insert(name, json!({"type": "http", "url": url, "enabled": true}));
            }
        } else {
            let parts: Vec<&str> = transport.split_whitespace().collect();
            if parts.is_empty() {
                continue;
            }
            if opencode_format {
                out.insert(name, json!({"type": "local", "command": parts, "enabled": true}));
            } else {
                out.insert(
                    name,
                    json!({"type": "stdio", "command": parts[0], "args": &parts[1..], "enabled": true}),
                );
            }
        }
    }
    Value::Object(out)
}

fn read_json_mcp(path_template: &str, key: &str) -> Vec<Value> {
    let real = expand_home(path_template);
    let text = match fs::read_to_string(&real) {
        Ok(t) => t,
        Err(_) => return vec![],
    };
    let root: Value = match serde_json::from_str(&strip_jsonc(&text)) {
        Ok(v) => v,
        Err(_) => return vec![],
    };
    let mcp = match root.get(key).and_then(|v| v.as_object()) {
        Some(m) => m,
        None => return vec![],
    };
    let mut out = vec![];
    for (name, entry) in mcp {
        if !entry.is_object() {
            continue;
        }
        let mut url = s(entry, "url");
        if url.trim().is_empty() {
            url = s(entry, "serverUrl");
        }
        let transport = if !url.trim().is_empty() {
            url.trim().to_string()
        } else if let Some(arr) = entry.get("command").and_then(|v| v.as_array()) {
            arr.iter()
                .filter_map(|c| c.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            let cmd = s(entry, "command").trim().to_string();
            if cmd.is_empty() {
                continue;
            }
            let mut parts = vec![cmd];
            if let Some(args) = entry.get("args").and_then(|v| v.as_array()) {
                for a in args {
                    if let Some(t) = a.as_str() {
                        if !t.trim().is_empty() {
                            parts.push(t.trim().to_string());
                        }
                    }
                }
            }
            parts.join(" ")
        };
        let enabled = entry.get("enabled").and_then(|v| v.as_bool()).unwrap_or(true);
        out.push(json!({"name": name.trim(), "transport": transport, "enabled": enabled}));
    }
    out
}

fn merge_json_mcp_and_write(
    agent_id: &str,
    path_template: &str,
    key: &str,
    servers: &[Value],
    opencode_format: bool,
) -> Result<(), String> {
    let real = expand_home(path_template);
    let mut root = if real.exists() {
        let text = fs::read_to_string(&real).unwrap_or_default();
        serde_json::from_str::<Value>(&strip_jsonc(&text)).unwrap_or(json!({}))
    } else {
        json!({})
    };
    if !root.is_object() {
        root = json!({});
    }
    root[key] = mcp_json_map(servers, opencode_format);
    atomic_write(agent_id, path_template, &json_pretty(&root))
}

// ---------- per-agent config generation ----------

pub fn preview_config(agent_id: &str, ctx: &PlanCtx) -> String {
    let plan = ctx.plan;
    match agent_id {
        "opencode" => preview_opencode(ctx),
        "claude" => preview_claude(ctx),
        "codex" => preview_codex(ctx),
        "omp" => preview_omp(ctx),
        "antigravity" => preview_antigravity(ctx),
        "claude-desktop" => preview_claude_desktop(ctx),
        _ => {
            let _ = plan;
            String::new()
        }
    }
}

fn opencode_primary_path() -> String {
    if expand_home("~/.config/opencode/opencode.jsonc").exists() {
        "~/.config/opencode/opencode.jsonc".to_string()
    } else {
        "~/.config/opencode/opencode.json".to_string()
    }
}

fn preview_opencode(ctx: &PlanCtx) -> String {
    let plan = ctx.plan;
    let path = opencode_primary_path();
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

    if plan.route_mode == "proxy" {
        let mut models = Map::new();
        for b in &plan.bindings {
            let sub = ctx.find_sub(&b.sub_id);
            let spec = ctx.find_spec(&b.sub_id, &b.model_id);
            let label = match sub {
                Some(s) => format!("{} ({})", b.model_id, s.name),
                None => b.model_id.clone(),
            };
            models.insert(b.model_id.clone(), model_spec_to_opencode(spec, &label));
        }
        providers.insert(
            "ai-sub-switch".into(),
            json!({
                "name": "AI Sub Switch",
                "package": "@opencode/ai/providers/openai-compatible",
                "settings": {
                    "baseURL": format!("http://127.0.0.1:{}/route/opencode/v1", plan.gateway_port),
                    "apiKey": "local-gateway-token"
                },
                "models": Value::Object(models)
            }),
        );
    } else {
        providers.remove("ai-sub-switch");
        let mut built: Vec<(String, Value)> = vec![];
        for b in &plan.bindings {
            let sub = match ctx.find_sub(&b.sub_id) {
                Some(s) => s,
                None => continue,
            };
            let idx = built.iter().position(|(k, _)| k == &sub.id);
            let entry = match idx {
                Some(i) => &mut built[i].1,
                None => {
                    let is_responses = sub.protocol.to_lowercase().contains("responses");
                    let anth_only = !is_responses
                        && sub.protocol.to_lowercase().contains("anthropic")
                        && !sub.protocol.to_lowercase().contains("openai");
                    let package = if is_responses {
                        "@opencode/ai/providers/openai"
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
                                "baseURL": sub.endpoint,
                                "apiKey": if sub.api_key.is_empty() { "sk-••••" } else { &sub.api_key },
                            },
                        }),
                    ));
                    &mut built.last_mut().unwrap().1
                }
            };
            let spec = ctx.find_spec(&b.sub_id, &b.model_id);
            entry["models"][b.model_id.clone()] = model_spec_to_opencode(spec, &b.model_id);
        }
        for (k, v) in built {
            providers.insert(k, v);
        }
    }
    obj.insert("providers".into(), Value::Object(providers));
    if !plan.default_binding.model_id.is_empty() {
        let prefix = if plan.route_mode == "proxy" {
            "ai-sub-switch".to_string()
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

fn preview_claude(ctx: &PlanCtx) -> String {
    let plan = ctx.plan;
    let real = expand_home("~/.claude/settings.json");
    let mut root = if real.exists() {
        serde_json::from_str::<Value>(&fs::read_to_string(&real).unwrap_or_default())
            .unwrap_or(json!({}))
    } else {
        json!({})
    };
    if !root.is_object() {
        root = json!({});
    }
    let def_sub = ctx.find_sub(&plan.default_binding.sub_id);
    let mut env = root.get("env").and_then(|v| v.as_object()).cloned().unwrap_or_default();
    if plan.route_mode == "proxy" {
        env.insert(
            "ANTHROPIC_BASE_URL".into(),
            json!(format!("http://127.0.0.1:{}/route/claude", plan.gateway_port)),
        );
        env.insert("ANTHROPIC_AUTH_TOKEN".into(), json!("local-gateway-token"));
    } else {
        env.insert("ANTHROPIC_BASE_URL".into(), json!(anthropic_endpoint(def_sub)));
        let token = match def_sub {
            Some(s) if !s.api_key.is_empty() => s.api_key.clone(),
            _ => "sk-••••".to_string(),
        };
        env.insert("ANTHROPIC_AUTH_TOKEN".into(), json!(token));
    }
    if !plan.default_binding.model_id.is_empty() {
        for key in [
            "ANTHROPIC_MODEL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "ANTHROPIC_DEFAULT_OPUS_MODEL",
            "ANTHROPIC_DEFAULT_HAIKU_MODEL",
        ] {
            env.insert(key.into(), json!(plan.default_binding.model_id));
        }
    }
    root["env"] = Value::Object(env);
    json_pretty(&root)
}

fn preview_codex(ctx: &PlanCtx) -> String {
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
        lines.push("name = \"AI Sub Switch Gateway\"".into());
        lines.push(format!(
            "base_url = \"http://127.0.0.1:{}/route/codex/v1\"",
            plan.gateway_port
        ));
        lines.push("wire_api = \"responses\"".into());
        lines.push("experimental_bearer_token = \"local-gateway-token\"".into());
    } else {
        let ep = match def_sub {
            Some(s) => s.endpoint.clone(),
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

fn preview_omp(ctx: &PlanCtx) -> String {
    let plan = ctx.plan;
    let resolve_api = |sub: Option<&SubscriptionAccount>| -> String {
        match sub {
            None => "openai-completions".into(),
            Some(s) => {
                let p = s.protocol.to_lowercase();
                if p.contains("responses") {
                    "openai-responses".into()
                } else if p.contains("anthropic") && !p.contains("openai") {
                    "anthropic-messages".into()
                } else {
                    "openai-completions".into()
                }
            }
        }
    };
    let mut lines: Vec<String> = vec!["providers:".into()];
    if plan.route_mode == "proxy" {
        lines.push("  ai-sub-switch:".into());
        lines.push("    api: openai-completions".into());
        lines.push(format!(
            "    baseUrl: \"http://127.0.0.1:{}/route/omp/v1\"",
            plan.gateway_port
        ));
        lines.push("    apiKey: \"local-gateway-token\"".into());
        lines.push("    models:".into());
        for b in &plan.bindings {
            let sub = ctx.find_sub(&b.sub_id);
            let spec = ctx.find_spec(&b.sub_id, &b.model_id);
            let label = match sub {
                Some(s) => format!("{} ({})", b.model_id, s.name),
                None => b.model_id.clone(),
            };
            let api = match sub {
                Some(s) if s.protocol.to_lowercase().contains("responses") => "openai-responses",
                _ => "",
            };
            append_omp_model(&mut lines, &b.model_id, &label, spec, api);
        }
    } else {
        let mut order: Vec<String> = vec![];
        let mut grouped: std::collections::HashMap<String, Vec<AgentBinding>> = std::collections::HashMap::new();
        for b in &plan.bindings {
            if !grouped.contains_key(&b.sub_id) {
                order.push(b.sub_id.clone());
            }
            grouped.entry(b.sub_id.clone()).or_default().push(b.clone());
        }
        for sid in order {
            let sub = match ctx.find_sub(&sid) {
                Some(s) => s,
                None => continue,
            };
            lines.push(format!("  {}:", sub.id));
            lines.push(format!("    api: {}", resolve_api(Some(sub))));
            lines.push(format!("    baseUrl: \"{}\"", sub.endpoint));
            lines.push(format!(
                "    apiKey: \"{}\"",
                if sub.api_key.is_empty() { "sk-••••" } else { &sub.api_key }
            ));
            lines.push("    models:".into());
            for b in grouped.get(&sid).cloned().unwrap_or_default() {
                let spec = ctx.find_spec(&sid, &b.model_id);
                append_omp_model(&mut lines, &b.model_id, &b.model_id, spec, "");
            }
        }
    }
    format!("{}\n", lines.join("\n"))
}

fn append_omp_model(
    lines: &mut Vec<String>,
    model_id: &str,
    label: &str,
    spec: Option<&ModelSpec>,
    per_model_api: &str,
) {
    lines.push(format!("      - id: \"{}\"", model_id));
    lines.push(format!("        name: \"{}\"", label));
    if !per_model_api.is_empty() {
        lines.push(format!("        api: {}", per_model_api));
    }
    if let Some(spec) = spec {
        lines.push(format!("        contextWindow: {}", spec.context_limit_k * 1000));
        lines.push(format!("        maxTokens: {}", spec.max_output_tokens_k * 1000));
        let mods = if spec.input_modalities.is_empty() {
            vec!["text".to_string()]
        } else {
            spec.input_modalities.clone()
        };
        lines.push(format!("        input: [{}]", mods.join(", ")));
        let has_r = !spec.reasoning_levels.is_empty();
        lines.push(format!("        reasoning: {}", has_r));
        if has_r {
            lines.push("        thinking:".into());
            lines.push("          mode: effort".into());
            lines.push(format!(
                "          efforts: [{}]",
                spec.reasoning_levels.join(", ")
            ));
            lines.push("        compat:".into());
            lines.push("          supportsReasoningEffort: true".into());
        }
    }
}

fn preview_antigravity(ctx: &PlanCtx) -> String {
    let plan = ctx.plan;
    let real = expand_home("~/.gemini/config/config.json");
    let mut root = if real.exists() {
        serde_json::from_str::<Value>(&fs::read_to_string(&real).unwrap_or_default())
            .unwrap_or(json!({}))
    } else {
        json!({})
    };
    if !root.is_object() {
        root = json!({});
    }
    let def_sub = ctx.find_sub(&plan.default_binding.sub_id);
    let ordered = ctx.ordered();
    let mut model_list = vec![];
    for b in &ordered {
        let sub = ctx.find_sub(&b.sub_id);
        let spec = ctx.find_spec(&b.sub_id, &b.model_id);
        let max_tokens = spec.filter(|s| s.context_limit_k > 0).map(|s| s.context_limit_k * 1000).unwrap_or(200000);
        let max_out = spec
            .filter(|s| s.max_output_tokens_k > 0)
            .map(|s| s.max_output_tokens_k * 1000)
            .unwrap_or(64000);
        let supports_img = spec
            .map(|s| s.input_modalities.iter().any(|m| m.eq_ignore_ascii_case("image")))
            .unwrap_or(false);
        let display = match sub {
            Some(s) => format!("{} ({})", b.model_id, s.name),
            None => b.model_id.clone(),
        };
        model_list.push(json!({
            "modelId": b.model_id,
            "displayName": display,
            "maxTokens": max_tokens,
            "maxOutputTokens": max_out,
            "supportsImages": supports_img
        }));
    }
    let default_model_id = if !plan.default_binding.model_id.is_empty() {
        plan.default_binding.model_id.clone()
    } else {
        ordered.first().map(|b| b.model_id.clone()).unwrap_or_default()
    };
    let mut models_obj = json!({ "list": model_list });
    if !default_model_id.is_empty() {
        models_obj["defaultModelId"] = json!(default_model_id);
    }
    let is_proxy = plan.route_mode == "proxy";
    let gw_url = if is_proxy {
        format!("http://127.0.0.1:{}/route/antigravity/v1", plan.gateway_port)
    } else {
        match def_sub {
            Some(s) if !s.endpoint.is_empty() => s.endpoint.clone(),
            _ => "https://api.openai.com/v1".into(),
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
        "wireProtocol": "openai",
        "models": models_obj
    });
    json_pretty(&root)
}

// ---- Claude Desktop ----

fn claude_desktop_dir(third_party: bool) -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| dirs::home_dir().unwrap_or_default().join("AppData/Local"))
    } else {
        dirs::home_dir().unwrap_or_default().join("Library/Application Support")
    };
    base.join(if third_party { "Claude-3p" } else { "Claude" })
}

fn claude_desktop_profile_id() -> &'static str {
    "00000000-0000-4000-8000-000000157210"
}

fn claude_desktop_profile_path() -> PathBuf {
    claude_desktop_dir(true)
        .join("configLibrary")
        .join(format!("{}.json", claude_desktop_profile_id()))
}

fn claude_desktop_meta_path() -> PathBuf {
    claude_desktop_dir(true).join("configLibrary").join("_meta.json")
}

pub fn claude_desktop_alias_public(index: usize, model_id: &str) -> String {
    claude_desktop_alias(index, model_id)
}

pub fn claude_desktop_primary_path_display() -> String {
    claude_desktop_profile_path().display().to_string()
}

fn claude_desktop_alias(index: usize, model_id: &str) -> String {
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

fn preview_claude_desktop(ctx: &PlanCtx) -> String {
    let plan = ctx.plan;
    let mut root = read_jsonc(&claude_desktop_profile_path());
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
        root["inferenceGatewayBaseUrl"] = json!(anthropic_endpoint(def_sub));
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
            "name": claude_desktop_alias(i, &b.model_id),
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

// ---------- setup / restore ----------

pub fn setup(agent_id: &str, ctx: &PlanCtx) -> Result<String, String> {
    match agent_id {
        "codex" => setup_codex(ctx),
        "claude-desktop" => setup_claude_desktop(ctx),
        "omp" => setup_omp(ctx),
        _ => {
            let path = match agent_id {
                "opencode" => opencode_primary_path(),
                "claude" => "~/.claude/settings.json".to_string(),
                "antigravity" => "~/.gemini/config/config.json".to_string(),
                _ => return Err(format!("未知 Agent: {}", agent_id)),
            };
            let content = preview_config(agent_id, ctx);
            atomic_write(agent_id, &path, &content)?;
            Ok(format!("已写入 {}", path))
        }
    }
}

fn setup_codex(ctx: &PlanCtx) -> Result<String, String> {
    let plan = ctx.plan;
    let tmpl: Option<Value> = {
        let cc = expand_home("~/.codex/cc-switch-model-catalog.json");
        if cc.exists() {
            if let Ok(text) = fs::read_to_string(&cc) {
                serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|v| v.get("models").and_then(|m| m.as_array()).and_then(|a| a.first()).cloned())
            } else {
                None
            }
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
        let ctx_win = spec.map(|s| (s.context_limit_k * 1000).max(1000)).unwrap_or(200000);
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
                if (lower == "text" || lower == "image" || lower == "audio") && !mods.contains(&lower) {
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
                    serde_json::from_str::<Value>(&fs::read_to_string(&auth_path).unwrap_or_default())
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
    let content = preview_codex(ctx);
    atomic_write(&plan.agent_id, "~/.codex/config.toml", &content)?;
    Ok(format!("已写入 {}", expand_home("~/.codex/config.toml").display()))
}

fn setup_claude_desktop(ctx: &PlanCtx) -> Result<String, String> {
    let plan = ctx.plan;
    let tag = "claude-desktop";
    for (key, path) in [
        (format!("{}_main", tag), claude_desktop_dir(false).join("claude_desktop_config.json")),
        (format!("{}_main3p", tag), claude_desktop_dir(true).join("claude_desktop_config.json")),
    ] {
        write_deployment_mode(&key, &path, "3p")?;
    }
    let meta_path = claude_desktop_meta_path();
    let mut meta = read_jsonc(&meta_path);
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
        if e.get("id").and_then(|v| v.as_str()) == Some(claude_desktop_profile_id()) {
            e["name"] = json!("AI Sub Switch");
            listed = true;
            break;
        }
    }
    if !listed {
        entries.push(json!({"id": claude_desktop_profile_id(), "name": "AI Sub Switch"}));
    }
    meta["entries"] = Value::Array(entries);
    meta["appliedId"] = json!(claude_desktop_profile_id());
    if let Some(parent) = meta_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    ensure_backup(&format!("{}_meta", plan.agent_id), &meta_path);
    write_atomic(&meta_path, json_pretty(&meta).as_bytes())
        .map_err(|e| format!("原子写入失败：{} ({})", meta_path.display(), e))?;

    let profile = claude_desktop_profile_path();
    if let Some(parent) = profile.parent() {
        let _ = fs::create_dir_all(parent);
    }
    ensure_backup(&plan.agent_id, &profile);
    write_atomic(&profile, preview_claude_desktop(ctx).as_bytes())
        .map_err(|e| format!("原子写入失败：{} ({})", profile.display(), e))?;
    Ok(format!("已写入 {}", profile.display()))
}

fn setup_omp(ctx: &PlanCtx) -> Result<String, String> {
    let plan = ctx.plan;
    atomic_write(&plan.agent_id, "~/.omp/agent/models.yml", &preview_omp(ctx))?;
    if !plan.default_binding.model_id.is_empty() {
        let cfg_path = expand_home("~/.omp/agent/config.yml");
        if cfg_path.exists() {
            if let Ok(text) = fs::read_to_string(&cfg_path) {
                let prefix = if plan.route_mode == "proxy" {
                    "ai-sub-switch".to_string()
                } else {
                    plan.default_binding.sub_id.clone()
                };
                let new_default = format!("  default: {}/{}", prefix, plan.default_binding.model_id);
                let re = regex_like_replace_default(&text, &new_default);
                atomic_write(
                    &format!("{}_cfg", plan.agent_id),
                    &cfg_path.to_string_lossy(),
                    &re,
                )?;
            }
        }
    }
    Ok(format!("已写入 {}", expand_home("~/.omp/agent/models.yml").display()))
}

fn regex_like_replace_default(text: &str, new_default: &str) -> String {
    // Replace a `default: xxx` line (any indent) with the new value, preserving indent.
    let mut out = String::new();
    let mut replaced = false;
    for line in text.split('\n') {
        let trimmed = line.trim_start();
        if !replaced && trimmed.starts_with("default:") {
            let indent = &line[..line.len() - trimmed.len()];
            out.push_str(indent);
            out.push_str(new_default.trim_start());
            replaced = true;
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    if out.ends_with('\n') && !text.ends_with('\n') {
        out.pop();
    }
    out
}

pub fn restore(agent_id: &str) -> Result<(), String> {
    match agent_id {
        "opencode" => {
            restore_backup_if_exists("opencode_prompt", "~/.config/opencode/AGENTS.md")?;
            restore_backup_if_exists("opencode_mcp", &opencode_primary_path())?;
            restore_backup("opencode", &opencode_primary_path())?;
        }
        "claude" => {
            restore_backup_if_exists("claude_mcp", "~/.claude.json")?;
            restore_backup_if_exists("claude_prompt", "~/.claude/CLAUDE.md")?;
            restore_backup("claude", "~/.claude/settings.json")?;
        }
        "antigravity" => {
            restore_backup_if_exists("antigravity_mcp", "~/.gemini/antigravity/mcp_config.json")?;
            restore_backup_if_exists("antigravity_prompt", "~/.gemini/GEMINI.md")?;
            restore_backup("antigravity", "~/.gemini/config/config.json")?;
        }
        "codex" => {
            restore_backup_if_exists("codex_catalog", "~/.codex/ai-sub-switch-model-catalog.json")?;
            restore_backup_if_exists("codex_auth", "~/.codex/auth.json")?;
            restore_backup_if_exists("codex_prompt", "~/.codex/AGENTS.md")?;
            restore_backup_if_exists("codex_mcp", "~/.codex/config.toml")?;
            restore_backup("codex", "~/.codex/config.toml")?;
        }
        "omp" => {
            restore_backup_if_exists("omp_cfg", "~/.omp/agent/config.yml")?;
            restore_backup_if_exists("omp_mcp", "~/.omp/agent/mcp.json")?;
            restore_backup_if_exists("omp_prompt", "~/.omp/agent/SYSTEM.md")?;
            restore_backup("omp", "~/.omp/agent/models.yml")?;
        }
        "claude-desktop" => restore_claude_desktop()?,
        _ => {}
    }
    Ok(())
}

fn restore_claude_desktop() -> Result<(), String> {
    for (key, path) in [
        ("claude-desktop_main".to_string(), claude_desktop_dir(false).join("claude_desktop_config.json")),
        ("claude-desktop_main3p".to_string(), claude_desktop_dir(true).join("claude_desktop_config.json")),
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
    let meta_path = claude_desktop_meta_path();
    if meta_path.exists() {
        let mut meta = read_jsonc(&meta_path);
        if let Some(entries) = meta.get("entries").and_then(|v| v.as_array()).cloned() {
            let remaining: Vec<Value> = entries
                .iter()
                .filter(|e| e.get("id").and_then(|v| v.as_str()) != Some(claude_desktop_profile_id()))
                .cloned()
                .collect();
            if remaining.len() != entries.len() {
                meta["entries"] = Value::Array(remaining.clone());
                if meta.get("appliedId").and_then(|v| v.as_str()) == Some(claude_desktop_profile_id()) {
                    if remaining.is_empty() {
                        if let Some(obj) = meta.as_object_mut() {
                            obj.remove("appliedId");
                        }
                    } else {
                        meta["appliedId"] =
                            remaining[0].get("id").cloned().unwrap_or(json!(null));
                    }
                }
                let _ = atomic_replace(&meta_path, &json_pretty(&meta));
            }
        }
    }
    restore_backup("claude-desktop", &claude_desktop_profile_path().to_string_lossy())
}

// ---------- MCP sync / scan ----------

pub fn sync_mcp(agent_id: &str, servers: &[Value]) -> Result<(), String> {
    match agent_id {
        "opencode" => merge_json_mcp_and_write("opencode", &opencode_primary_path(), "mcp", servers, true),
        "claude" => merge_json_mcp_and_write("claude", "~/.claude.json", "mcpServers", servers, false),
        "antigravity" => merge_json_mcp_and_write(
            "antigravity",
            "~/.gemini/antigravity/mcp_config.json",
            "mcpServers",
            servers,
            false,
        ),
        "omp" => merge_json_mcp_and_write("omp", "~/.omp/agent/mcp.json", "mcpServers", servers, false),
        "claude-desktop" => {
            let p3p = claude_desktop_dir(true).join("claude_desktop_config.json");
            if p3p.exists() {
                merge_json_mcp_and_write(
                    "claude-desktop_3p",
                    &p3p.to_string_lossy(),
                    "mcpServers",
                    servers,
                    false,
                )
            } else {
                merge_json_mcp_and_write(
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
        "codex" => write_codex_mcp(servers),
        _ => Ok(()),
    }
}

fn write_codex_mcp(servers: &[Value]) -> Result<(), String> {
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
        let name = s(m, "name");
        let transport = s(m, "transport").trim().to_string();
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

pub fn scan_mcp(agent_id: &str) -> Vec<Value> {
    match agent_id {
        "opencode" => read_json_mcp(&opencode_primary_path(), "mcp"),
        "claude" => read_json_mcp("~/.claude.json", "mcpServers"),
        "antigravity" => read_json_mcp("~/.gemini/antigravity/mcp_config.json", "mcpServers"),
        "omp" => read_json_mcp("~/.omp/agent/mcp.json", "mcpServers"),
        "claude-desktop" => {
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
        "codex" => scan_codex_mcp(),
        _ => vec![],
    }
}

fn scan_codex_mcp() -> Vec<Value> {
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
            out.push(json!({"name": name.clone(), "transport": transport, "enabled": *enabled}));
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
            flush(&mut out, &mut cur_name, &mut cur_cmd, &mut cur_args, &mut cur_url, &mut cur_enabled);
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
            let val = line[eq + 1..].trim().trim_matches(|c| c == '"' || c == '\'');
            match key {
                "command" => cur_cmd = val.to_string(),
                "url" => cur_url = val.to_string(),
                "enabled" => cur_enabled = val != "false",
                "args" => {
                    if val.starts_with('[') && val.ends_with(']') {
                        let inner = &val[1..val.len() - 1];
                        cur_args = inner
                            .split(',')
                            .map(|s| s.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
                            .filter(|s| !s.is_empty())
                            .collect();
                    }
                }
                _ => {}
            }
        }
    }
    flush(&mut out, &mut cur_name, &mut cur_cmd, &mut cur_args, &mut cur_url, &mut cur_enabled);
    out
}

// keep strip_bearer referenced (used by some providers) — no-op helper
#[allow(dead_code)]
fn _use_strip(s: &str) -> String {
    strip_bearer(s)
}
