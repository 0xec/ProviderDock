use crate::agents::config_io::*;
use crate::agents::{
    anthropic_endpoint_for_sub, application_exists, command_exists, config_dir_exists,
    endpoint_for_sub, Agent, AgentDescriptor, PlanCtx, ThinkingForwardMode,
};
use crate::model::{AgentBinding, ModelSpec, SubscriptionAccount, WireProtocol};
use crate::paths::{backups_dir, expand_home};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

pub struct PiAgent;

const PI_AGENT_DIR_ENV_VAR: &str = "PI_CODING_AGENT_DIR";
const PI_DESKTOP_DIR_ENV_VAR: &str = "PI_DESKTOP_USER_DATA_DIR";

const BACKUP_KEY_MODELS: &str = "pi";
const BACKUP_KEY_PI_SETTINGS: &str = "pi_settings";
const BACKUP_KEY_DESKTOP_SETTINGS: &str = "pi_desktop_settings";
const BACKUP_KEY_PROMPT: &str = "pi_prompt";

fn env_non_empty(key: &str) -> Option<String> {
    env::var_os(key).and_then(|v| {
        let s = v.to_string_lossy();
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn expand_pi_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("file://") {
        let local = if cfg!(windows) {
            rest.strip_prefix('/').unwrap_or(rest).to_string()
        } else {
            rest.to_string()
        };
        return PathBuf::from(local);
    }
    expand_home(trimmed)
}

fn pi_agent_dir_override() -> Option<PathBuf> {
    env_non_empty(PI_AGENT_DIR_ENV_VAR).map(|raw| expand_pi_path(&raw))
}

pub(crate) fn pi_agent_dir() -> PathBuf {
    pi_agent_dir_override().unwrap_or_else(|| expand_home("~/.pi/agent"))
}

pub(crate) fn pi_desktop_dir() -> PathBuf {
    if let Some(raw) = env_non_empty(PI_DESKTOP_DIR_ENV_VAR) {
        return expand_pi_path(&raw);
    }
    let base = if cfg!(windows) {
        env_non_empty("APPDATA")
            .map(PathBuf::from)
            .or_else(dirs::config_dir)
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("AppData/Roaming"))
    } else if cfg!(target_os = "macos") {
        dirs::home_dir()
            .unwrap_or_default()
            .join("Library/Application Support")
    } else {
        env_non_empty("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(dirs::config_dir)
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".config"))
    };
    base.join("pi-desktop")
}

fn resolve_sub_protocol(sub: Option<&SubscriptionAccount>) -> WireProtocol {
    match sub {
        None => WireProtocol::OpenAiChat,
        Some(s) => {
            if let Some(prov) = crate::providers::registry().get(&s.provider_id) {
                prov.resolve_upstream_protocol(s, WireProtocol::OpenAiChat, "")
            } else if !s.protocol.contains('/') {
                WireProtocol::from_label(&s.protocol).unwrap_or(WireProtocol::OpenAiChat)
            } else {
                WireProtocol::OpenAiChat
            }
        }
    }
}

fn filter_pi_modalities(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = normalize_input_modalities(raw)
        .into_iter()
        .filter(|m| m == "text" || m == "image")
        .collect();
    if out.is_empty() {
        out.push("text".to_string());
    }
    out
}

fn model_spec_to_pi(
    model_id: &str,
    label: &str,
    spec: Option<&ModelSpec>,
    per_model_api: Option<&str>,
    effective_proto: WireProtocol,
) -> Value {
    let mut obj = Map::new();
    obj.insert("id".into(), json!(model_id));
    obj.insert("name".into(), json!(label));
    if let Some(api) = per_model_api.filter(|s| !s.is_empty()) {
        obj.insert("api".into(), json!(api));
    }
    if let Some(spec) = spec {
        let has_reasoning = !spec.reasoning_levels.is_empty();
        obj.insert("reasoning".into(), json!(has_reasoning));
        obj.insert(
            "input".into(),
            json!(filter_pi_modalities(&spec.input_modalities)),
        );
        if spec.context_limit_k > 0 {
            obj.insert(
                "contextWindow".into(),
                json!(i64::from(spec.context_limit_k).saturating_mul(1000)),
            );
        }
        if spec.max_output_tokens_k > 0 {
            obj.insert(
                "maxTokens".into(),
                json!(i64::from(spec.max_output_tokens_k).saturating_mul(1000)),
            );
        }
        if spec.has_pricing {
            obj.insert(
                "cost".into(),
                json!({
                    "input": spec.input_cost_per_m,
                    "output": spec.output_cost_per_m,
                    "cacheRead": spec.cache_read_cost_per_m,
                    "cacheWrite": spec.cache_write_cost_per_m,
                }),
            );
        }
        if has_reasoning && effective_proto == WireProtocol::OpenAiChat {
            obj.insert(
                "compat".into(),
                json!({ "supportsReasoningEffort": true, "thinkingFormat": "openai" }),
            );
        }
    }
    Value::Object(obj)
}

fn managed_provider_keys_for(ctx: &PlanCtx<'_>) -> Vec<String> {
    if ctx.plan.route_mode == "proxy" {
        vec!["providerdock".to_string()]
    } else {
        let mut seen = HashSet::new();
        ctx.ordered()
            .into_iter()
            .filter(|b| ctx.find_sub(&b.sub_id).is_some())
            .filter(|b| seen.insert(b.sub_id.clone()))
            .map(|b| b.sub_id)
            .collect()
    }
}

pub(crate) fn build_models_json(ctx: &PlanCtx<'_>, root: Value) -> String {
    let previous = read_managed_provider_keys(BACKUP_KEY_MODELS);
    build_models_json_with_managed(ctx, root, &previous)
}

fn build_models_json_with_managed(
    ctx: &PlanCtx<'_>,
    mut root: Value,
    previous_managed: &[String],
) -> String {
    let plan = ctx.plan;
    let ordered = ctx.ordered();
    if !root.is_object() {
        root = json!({});
    }
    let obj = root.as_object_mut().expect("root ensured to be object");
    let mut providers = obj
        .get("providers")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();

    let exposed_map = ctx.exposed_model_map();
    let mut current_managed: HashSet<String> = HashSet::new();
    if plan.route_mode == "proxy" {
        let mut seen = HashSet::new();
        let mut models = Vec::with_capacity(ordered.len());
        for b in &ordered {
            let info = exposed_map.get(&(b.sub_id.clone(), b.model_id.clone()));
            let exposed_id = info
                .map(|v| v.exposed_id.as_str())
                .unwrap_or(b.model_id.as_str());
            if !seen.insert(exposed_id.to_string()) {
                continue;
            }
            let sub = ctx.find_sub(&b.sub_id);
            let spec = ctx.find_spec(&b.sub_id, &b.model_id);
            let label = info
                .map(|v| v.display_name.as_str())
                .unwrap_or_else(|| ctx.model_display_name(&b.sub_id, &b.model_id));
            let upstream_proto = resolve_sub_protocol(sub);
            let (per_model_api, effective_proto) =
                if upstream_proto == WireProtocol::OpenAiResponses {
                    (Some("openai-responses"), WireProtocol::OpenAiResponses)
                } else {
                    (None, WireProtocol::OpenAiChat)
                };
            models.push(model_spec_to_pi(
                exposed_id,
                label,
                spec,
                per_model_api,
                effective_proto,
            ));
        }
        current_managed.insert("providerdock".into());
        providers.insert(
            "providerdock".into(),
            json!({
                "baseUrl": format!("http://127.0.0.1:{}/route/pi/v1", plan.gateway_port),
                "api": "openai-completions",
                "apiKey": crate::gateway_auth::agent_gateway_token(),
                "models": models,
            }),
        );
    } else {
        providers.remove("providerdock");
        let mut order: Vec<String> = Vec::new();
        let mut grouped: HashMap<String, Vec<AgentBinding>> = HashMap::new();
        for b in &ordered {
            if !grouped.contains_key(&b.sub_id) {
                order.push(b.sub_id.clone());
            }
            grouped.entry(b.sub_id.clone()).or_default().push(b.clone());
        }
        for sid in order {
            let Some(sub) = ctx.find_sub(&sid) else {
                continue;
            };
            current_managed.insert(sid.clone());
            let sub_proto = resolve_sub_protocol(Some(sub));
            let base_url = if sub_proto == WireProtocol::Anthropic {
                anthropic_endpoint_for_sub(Some(sub))
            } else {
                endpoint_for_sub(sub, sub_proto)
            };
            let api_key = if sub.api_key.is_empty() {
                "sk-••••"
            } else {
                sub.api_key.as_str()
            };
            let models: Vec<Value> = grouped
                .get(&sid)
                .map(|bindings| {
                    bindings
                        .iter()
                        .map(|b| {
                            let spec = ctx.find_spec(&sid, &b.model_id);
                            let label = exposed_map
                                .get(&(sid.clone(), b.model_id.clone()))
                                .map(|v| v.display_name.as_str())
                                .unwrap_or_else(|| ctx.model_display_name(&sid, &b.model_id));
                            model_spec_to_pi(&b.model_id, label, spec, None, sub_proto)
                        })
                        .collect()
                })
                .unwrap_or_default();
            providers.insert(
                sub.id.clone(),
                json!({
                    "baseUrl": base_url,
                    "api": sub_proto.config_key(),
                    "apiKey": api_key,
                    "models": models,
                }),
            );
        }
    }

    for key in previous_managed {
        if !current_managed.contains(key) {
            providers.remove(key);
        }
    }

    obj.insert("providers".into(), Value::Object(providers));
    format!("{}\n", json_pretty(&root))
}

fn resolve_default_pair(ctx: &PlanCtx<'_>) -> Option<(String, String)> {
    let plan = ctx.plan;
    let ordered = ctx.ordered();
    let binding = if !plan.default_binding.model_id.is_empty() {
        &plan.default_binding
    } else {
        ordered.first()?
    };
    if binding.model_id.is_empty() {
        return None;
    }
    let (provider, model_id) = if plan.route_mode == "proxy" {
        let exposed = ctx
            .exposed_model_map()
            .get(&(binding.sub_id.clone(), binding.model_id.clone()))
            .map(|v| v.exposed_id.clone())
            .unwrap_or_else(|| binding.model_id.clone());
        ("providerdock".to_string(), exposed)
    } else {
        (binding.sub_id.clone(), binding.model_id.clone())
    };
    if provider.is_empty() {
        return None;
    }
    Some((provider, model_id))
}

fn backup_path_in(backup_root: &Path, key: &str, real: &Path) -> PathBuf {
    let name = real
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_default();
    backup_root.join(key).join(format!("{}.orig", name))
}

fn ensure_backup_in(backup_root: &Path, key: &str, real: &Path) -> Result<(), String> {
    crate::agents::config_io::ensure_backup_in(backup_root, key, real)
}

fn restore_backup_in(backup_root: &Path, key: &str, real: &Path) -> Result<bool, String> {
    let bak = backup_path_in(backup_root, key, real);
    let absent = backup_root.join(key).join(format!(
        "{}.absent",
        real.file_name()
            .map(|f| f.to_string_lossy().to_string())
            .unwrap_or_default()
    ));
    if bak.exists() {
        let bytes =
            fs::read(&bak).map_err(|e| format!("无法读取备份：{} ({})", bak.display(), e))?;
        crate::util::write_atomic_private(real, &bytes)
            .map_err(|e| format!("还原提交失败：{} ({})", real.display(), e))?;
        let _ = fs::remove_file(&absent);
        return Ok(true);
    }
    if absent.exists() {
        match fs::remove_file(real) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!("删除生成的配置文件失败：{} ({})", real.display(), e))
            }
        }
        let _ = fs::remove_file(&absent);
        return Ok(true);
    }
    Ok(false)
}

fn atomic_write_with_backup(
    backup_root: &Path,
    key: &str,
    real: &Path,
    content: &str,
) -> Result<(), String> {
    ensure_backup_in(backup_root, key, real)?;
    crate::util::write_atomic_private(real, content.as_bytes())
        .map_err(|e| format!("原子写入失败：{} ({})", real.display(), e))
}

fn non_empty_json_str(val: Option<&Value>) -> bool {
    val.and_then(|v| v.as_str())
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

fn is_managed_provider_with(val: Option<&Value>, managed_keys: &[String]) -> bool {
    val.and_then(|v| v.as_str())
        .map(|s| s == "providerdock" || managed_keys.iter().any(|k| k == s))
        .unwrap_or(false)
}

fn sync_pi_settings_with_backup(
    backup_root: &Path,
    settings_path: &Path,
    default_provider: &str,
    default_model: &str,
) -> Result<(), String> {
    let mut root = read_jsonc_strict(settings_path)?;
    if let Some(obj) = root.as_object_mut() {
        obj.insert("defaultProvider".into(), json!(default_provider));
        obj.insert("defaultModel".into(), json!(default_model));
    }
    let body = format!("{}\n", json_pretty(&root));
    atomic_write_with_backup(backup_root, BACKUP_KEY_PI_SETTINGS, settings_path, &body)
}

fn sync_pi_desktop_settings_with_backup(
    backup_root: &Path,
    desktop_settings_path: &Path,
    default_provider: &str,
    default_model: &str,
) -> Result<(), String> {
    if !desktop_settings_path.exists() {
        return Ok(());
    }
    let mut root = read_jsonc_strict(desktop_settings_path)?;
    let Some(obj) = root.as_object_mut() else {
        return Ok(());
    };
    let engine = obj
        .get("piEngine")
        .and_then(|v| v.as_str())
        .unwrap_or("auto");
    if engine == "omp" {
        return Ok(());
    }
    let should_sync = engine == "pi"
        || non_empty_json_str(obj.get("defaultProvider"))
        || non_empty_json_str(obj.get("defaultModel"));
    if !should_sync {
        return Ok(());
    }
    obj.insert("defaultProvider".into(), json!(default_provider));
    obj.insert("defaultModel".into(), json!(default_model));
    let body = format!("{}\n", json_pretty(&root));
    atomic_write_with_backup(
        backup_root,
        BACKUP_KEY_DESKTOP_SETTINGS,
        desktop_settings_path,
        &body,
    )
}

fn setup_pi_at(
    ctx: &PlanCtx<'_>,
    agent_dir: &Path,
    desktop_dir: &Path,
    backup_root: &Path,
) -> Result<String, String> {
    let keys = managed_provider_keys_for(ctx);
    let previous = read_managed_provider_keys_in(backup_root, BACKUP_KEY_MODELS);

    let models_path = agent_dir.join("models.json");
    let existing = read_jsonc_strict(&models_path)?;
    let content = build_models_json_with_managed(ctx, existing, &previous);
    atomic_write_with_backup(backup_root, BACKUP_KEY_MODELS, &models_path, &content)?;
    record_managed_provider_keys_in(backup_root, BACKUP_KEY_MODELS, &keys);

    if let Some((def_provider, def_model)) = resolve_default_pair(ctx) {
        let pi_settings = agent_dir.join("settings.json");
        sync_pi_settings_with_backup(backup_root, &pi_settings, &def_provider, &def_model)?;

        let desktop_settings = desktop_dir.join("settings.json");
        sync_pi_desktop_settings_with_backup(
            backup_root,
            &desktop_settings,
            &def_provider,
            &def_model,
        )?;
    }

    Ok(format!("已写入 {}", models_path.display()))
}

fn restore_pi_files_at(
    agent_dir: &Path,
    desktop_dir: &Path,
    backup_root: &Path,
) -> Result<(), String> {
    let mut managed_keys = read_managed_provider_keys_in(backup_root, BACKUP_KEY_MODELS);
    if !managed_keys.iter().any(|k| k == "providerdock") {
        managed_keys.push("providerdock".to_string());
    }

    let desktop_settings = desktop_dir.join("settings.json");
    if !restore_backup_in(backup_root, BACKUP_KEY_DESKTOP_SETTINGS, &desktop_settings)?
        && desktop_settings.exists()
    {
        if let Ok(mut root) = read_jsonc_strict(&desktop_settings) {
            if let Some(obj) = root.as_object_mut() {
                if is_managed_provider_with(obj.get("defaultProvider"), &managed_keys) {
                    obj.insert("defaultProvider".into(), Value::Null);
                    obj.insert("defaultModel".into(), Value::Null);
                    let _ = atomic_replace(&desktop_settings, &format!("{}\n", json_pretty(&root)));
                }
            }
        }
    }

    let pi_settings = agent_dir.join("settings.json");
    if !restore_backup_in(backup_root, BACKUP_KEY_PI_SETTINGS, &pi_settings)?
        && pi_settings.exists()
    {
        if let Ok(mut root) = read_jsonc_strict(&pi_settings) {
            if let Some(obj) = root.as_object_mut() {
                if is_managed_provider_with(obj.get("defaultProvider"), &managed_keys) {
                    obj.remove("defaultProvider");
                    obj.remove("defaultModel");
                    let _ = atomic_replace(&pi_settings, &format!("{}\n", json_pretty(&root)));
                }
            }
        }
    }

    let agents_md = agent_dir.join("AGENTS.md");
    let _ = restore_backup_in(backup_root, BACKUP_KEY_PROMPT, &agents_md)?;

    let models_path = agent_dir.join("models.json");
    if !restore_backup_in(backup_root, BACKUP_KEY_MODELS, &models_path)? && models_path.exists() {
        if let Ok(mut root) = read_jsonc_strict(&models_path) {
            if let Some(provs) = root
                .as_object_mut()
                .and_then(|o| o.get_mut("providers"))
                .and_then(|v| v.as_object_mut())
            {
                let mut removed = false;
                for key in &managed_keys {
                    removed |= provs.remove(key).is_some();
                }
                if removed {
                    let _ = atomic_replace(&models_path, &format!("{}\n", json_pretty(&root)));
                }
            }
        }
    }

    clear_managed_provider_keys_in(backup_root, BACKUP_KEY_MODELS);
    Ok(())
}

fn scan_mcp_in(agent_dir: &Path) -> Vec<Value> {
    let mcp_path = agent_dir.join("mcp.json");
    let from_mcp = read_json_mcp(&mcp_path.to_string_lossy(), "mcpServers");
    if !from_mcp.is_empty() {
        return from_mcp;
    }
    let settings_path = agent_dir.join("settings.json");
    let settings_str = settings_path.to_string_lossy();
    let from_settings = read_json_mcp(&settings_str, "mcpServers");
    if !from_settings.is_empty() {
        return from_settings;
    }
    read_json_mcp(&settings_str, "mcp.servers")
}

pub(crate) fn reset_pi_in(
    agent_dir: &Path,
    desktop_dir: &Path,
    backup_root: &Path,
) -> Result<String, String> {
    let models_path = agent_dir.join("models.json");
    if models_path.is_file() {
        atomic_replace(&models_path, "{\n  \"providers\": {}\n}\n")?;
    }
    let settings_path = agent_dir.join("settings.json");
    if settings_path.is_file() {
        atomic_replace(&settings_path, "{}\n")?;
    }
    let mcp_path = agent_dir.join("mcp.json");
    if mcp_path.is_file() {
        atomic_replace(&mcp_path, "{\n  \"mcpServers\": {}\n}\n")?;
    }
    let desktop_settings = desktop_dir.join("settings.json");
    if desktop_settings.is_file() {
        if let Ok(mut root) = read_jsonc_strict(&desktop_settings) {
            if let Some(obj) = root.as_object_mut() {
                let engine = obj
                    .get("piEngine")
                    .and_then(|v| v.as_str())
                    .unwrap_or("auto");
                if engine != "omp" {
                    let has_default = obj
                        .get("defaultProvider")
                        .map(|v| !v.is_null())
                        .unwrap_or(false)
                        || obj
                            .get("defaultModel")
                            .map(|v| !v.is_null())
                            .unwrap_or(false);
                    if has_default {
                        obj.insert("defaultProvider".into(), Value::Null);
                        obj.insert("defaultModel".into(), Value::Null);
                        atomic_replace(&desktop_settings, &format!("{}\n", json_pretty(&root)))?;
                    }
                }
            }
        }
    }
    clear_agent_backups_in(
        backup_root,
        &[
            BACKUP_KEY_MODELS,
            BACKUP_KEY_PI_SETTINGS,
            BACKUP_KEY_DESKTOP_SETTINGS,
            BACKUP_KEY_PROMPT,
        ],
    );
    Ok("已重置 Pi 为官方默认配置".into())
}

impl Agent for PiAgent {
    fn id(&self) -> &str {
        "pi"
    }

    fn icon_file(&self) -> &str {
        "pi.svg"
    }

    fn is_installed(&self) -> bool {
        command_exists("pi")
            || application_exists(&["Pi Desktop", "pi-desktop"])
            || pi_agent_dir().is_dir()
            || config_dir_exists("~/.pi")
            || pi_desktop_dir().is_dir()
    }

    fn descriptor(&self) -> AgentDescriptor {
        let (primary_config_path, skills_dir) = match pi_agent_dir_override() {
            Some(dir) => (
                dir.join("models.json").to_string_lossy().into_owned(),
                dir.join("skills").to_string_lossy().into_owned(),
            ),
            None => (
                "~/.pi/agent/models.json".into(),
                "~/.pi/agent/skills".into(),
            ),
        };
        AgentDescriptor {
            id: "pi".into(),
            display_name: "Pi".into(),
            icon_glyph: "π".into(),
            supports_multi_provider: true,
            primary_config_path,
            skills_dir,
        }
    }

    // ---- Thinking tiers ----

    fn thinking_tiers(&self) -> Vec<crate::agents::HarnessThinkingTier> {
        // 该 harness 的目录不包含 minimal 档；关闭 + low/medium/high/xhigh/max。
        crate::agents::canonical_thinking_tiers()
            .into_iter()
            .filter(|t| t.id != "minimal")
            .collect()
    }

    fn thinking_forward_mode(&self) -> ThinkingForwardMode {
        ThinkingForwardMode::CanonicalPassthrough
    }

    fn default_ingress_protocol(&self) -> WireProtocol {
        WireProtocol::OpenAiChat
    }

    fn preview_config(&self, ctx: &PlanCtx<'_>) -> String {
        let existing = read_jsonc(&pi_agent_dir().join("models.json"));
        build_models_json(ctx, existing)
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let agent_dir = pi_agent_dir();
        let desktop_dir = pi_desktop_dir();
        let backup_root = backups_dir();
        setup_pi_at(ctx, &agent_dir, &desktop_dir, &backup_root)
    }

    fn restore(&self) -> Result<(), String> {
        let agent_dir = pi_agent_dir();
        let desktop_dir = pi_desktop_dir();
        let backup_root = backups_dir();
        restore_pi_files_at(&agent_dir, &desktop_dir, &backup_root)
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        let mcp_path = pi_agent_dir().join("mcp.json");
        merge_json_mcp_and_write_preserving(
            "pi",
            &mcp_path.to_string_lossy(),
            "mcpServers",
            servers,
            JsonMcpFormat::Standard,
            None,
        )
    }

    fn scan_mcp(&self) -> Vec<Value> {
        scan_mcp_in(&pi_agent_dir())
    }

    fn reset_to_factory_default(&self) -> Result<String, String> {
        reset_pi_in(&pi_agent_dir(), &pi_desktop_dir(), &backups_dir())
    }
}


#[cfg(test)]
mod tests;
