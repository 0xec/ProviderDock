//! Qwen Code：`~/.qwen/settings.json`。
//!
//! `security.auth.selectedType` 是鉴权协议（`openai` / `anthropic`），不是自定义 provider id。
//! 密钥只放在 `env`，键名与模型条目的 `envKey` 一致。官方文档把 `settings.json` 的 `env`
//! 列为最低优先级回退（低于 shell 与 `.env`）。

use crate::agents::config_io::*;
use crate::agents::{
    anthropic_endpoint_for_sub, command_exists, config_dir_exists, endpoint_for_sub,
    protocol_for_sub, sanitize_ascii_slug, Agent, AgentDescriptor, PlanCtx,
};
use crate::model::{AgentBinding, WireProtocol};
use crate::paths::{backups_dir, expand_home};
use jsonc_parser::cst::{CstObject, CstRootNode};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

pub struct QwenAgent;

const SETTINGS: &str = "~/.qwen/settings.json";
const GATEWAY_ENV: &str = "PROVIDERDOCK_GATEWAY_API_KEY";

const OWNED: &[(&str, &str)] = &[
    ("providerdock", "openai"),
    ("providerdock-responses", "openai"),
    ("providerdock-anthropic", "anthropic"),
];

struct RenderPlan {
    entries: HashMap<&'static str, Vec<Value>>,
    env: Vec<(String, String)>,
    selected_type: &'static str,
    model_name: String,
}

fn provider_id(proto: WireProtocol) -> &'static str {
    match proto {
        WireProtocol::OpenAiChat => "providerdock",
        WireProtocol::OpenAiResponses => "providerdock-responses",
        WireProtocol::Anthropic => "providerdock-anthropic",
    }
}

fn auth_type(proto: WireProtocol) -> &'static str {
    if proto == WireProtocol::Anthropic {
        "anthropic"
    } else {
        "openai"
    }
}

fn proxy_base(port: u16, proto: WireProtocol) -> String {
    if proto == WireProtocol::Anthropic {
        format!("http://127.0.0.1:{port}/route/qwen")
    } else {
        format!("http://127.0.0.1:{port}/route/qwen/v1")
    }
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

fn qwen_env_key(sub_id: &str, used: &mut HashMap<String, String>) -> String {
    if let Some(existing) = used.get(sub_id) {
        return existing.clone();
    }
    let slug = sanitize_ascii_slug(sub_id)
        .unwrap_or_else(|| "sub".to_string())
        .replace('-', "_")
        .to_ascii_uppercase();
    let mut key = format!("PROVIDERDOCK_QWEN_{slug}_API_KEY");
    let mut n = 2u32;
    while used.values().any(|v| v == &key) {
        key = format!("PROVIDERDOCK_QWEN_{slug}_{n}_API_KEY");
        n += 1;
    }
    used.insert(sub_id.to_string(), key.clone());
    key
}

fn prepare(ctx: &PlanCtx<'_>) -> Result<RenderPlan, String> {
    let ordered = active_bindings(ctx);
    if ordered.is_empty() {
        return Err("没有可写入 Qwen Code 的模型绑定".into());
    }
    let exposed = ctx.exposed_model_map();
    let proxy = ctx.plan.route_mode == "proxy";
    let mut entries: HashMap<&'static str, Vec<Value>> = HashMap::new();
    let mut env: Vec<(String, String)> = Vec::new();
    let mut seen_env = HashSet::new();
    let mut direct_keys: HashMap<String, String> = HashMap::new();

    for binding in &ordered {
        let sub = ctx
            .find_sub(&binding.sub_id)
            .ok_or_else(|| format!("找不到订阅 {}", binding.sub_id))?;
        let proto = protocol_for_sub(Some(sub));
        let (exposed_id, display) = exposed
            .get(&(binding.sub_id.clone(), binding.model_id.clone()))
            .map(|info| (info.exposed_id.clone(), info.display_name.clone()))
            .unwrap_or_else(|| {
                (
                    binding.model_id.clone(),
                    ctx.model_display_name(&binding.sub_id, &binding.model_id)
                        .to_string(),
                )
            });
        let base = if proxy {
            proxy_base(ctx.plan.gateway_port, proto)
        } else if proto == WireProtocol::Anthropic {
            anthropic_endpoint_for_sub(Some(sub))
        } else {
            endpoint_for_sub(sub, proto)
        };
        let (env_key, env_val) = if proxy {
            (GATEWAY_ENV.to_string(), crate::gateway_auth::agent_gateway_token())
        } else {
            (
                qwen_env_key(&binding.sub_id, &mut direct_keys),
                sub.api_key.clone(),
            )
        };
        if seen_env.insert(env_key.clone()) {
            env.push((env_key.clone(), env_val));
        }
        let mut entry = json!({
            "id": exposed_id,
            "name": display,
            "envKey": env_key,
            "baseUrl": base,
        });
        if proto == WireProtocol::OpenAiResponses {
            entry["wireApi"] = json!("responses");
        }
        entries.entry(provider_id(proto)).or_default().push(entry);
    }

    let default_binding = choose_default(ctx, &ordered);
    let default_sub = ctx
        .find_sub(&default_binding.sub_id)
        .ok_or_else(|| format!("找不到订阅 {}", default_binding.sub_id))?;
    let default_proto = protocol_for_sub(Some(default_sub));
    let model_name = exposed
        .get(&(
            default_binding.sub_id.clone(),
            default_binding.model_id.clone(),
        ))
        .map(|info| info.exposed_id.clone())
        .unwrap_or_else(|| default_binding.model_id.clone());

    Ok(RenderPlan {
        entries,
        env,
        selected_type: auth_type(default_proto),
        model_name,
    })
}

fn strip_prefix(obj: &CstObject, prefix: &str) {
    let names: Vec<String> = obj
        .properties()
        .iter()
        .filter_map(|prop| prop.decoded_name())
        .filter(|name| name.starts_with(prefix))
        .collect();
    for name in names {
        cst_remove_prop(obj, &name);
    }
}

fn apply(root: &CstRootNode, plan: &RenderPlan) {
    let obj = root.object_value_or_set();
    let providers = obj.object_value_or_set("modelProviders");
    let protocols = obj.object_value_or_set("providerProtocol");
    for (id, proto_name) in OWNED {
        match plan.entries.get(id).filter(|list| !list.is_empty()) {
            Some(list) => {
                cst_set_prop(&providers, id, &Value::Array(list.clone()));
                cst_set_prop(&protocols, id, &json!(proto_name));
            }
            None => {
                cst_remove_prop(&providers, id);
                cst_remove_prop(&protocols, id);
            }
        }
    }
    let env = obj.object_value_or_set("env");
    strip_prefix(&env, "PROVIDERDOCK_");
    for (key, value) in &plan.env {
        // Keys generated by ProviderDock itself (gateway token / subscription API
        // keys under PROVIDERDOCK_QWEN_*_API_KEY) are trusted; user-supplied ENV
        // never goes through this path.
        let generated = key == GATEWAY_ENV
            || (key.starts_with("PROVIDERDOCK_QWEN_") && key.ends_with("_API_KEY"));
        if generated {
            cst_set_prop(&env, key.as_str(), &json!(value));
        }
    }
    let auth = obj
        .object_value_or_set("security")
        .object_value_or_set("auth");
    cst_set_prop(&auth, "selectedType", &json!(plan.selected_type));
    let model = obj.object_value_or_set("model");
    cst_set_prop(&model, "name", &json!(plan.model_name));
}

fn render(ctx: &PlanCtx<'_>) -> Result<String, String> {
    let plan = prepare(ctx)?;
    let root = read_jsonc_cst_strict(&expand_home(SETTINGS))?;
    apply(&root, &plan);
    Ok(cst_to_string_trailing_nl(&root))
}

fn owned_model_ids(providers: &CstObject) -> Vec<String> {
    let mut ids = Vec::new();
    for (key, _) in OWNED {
        let Some(prop) = providers.get(key) else {
            continue;
        };
        let Some(value) = prop.value().and_then(|node| node.to_serde_value()) else {
            continue;
        };
        let Some(items) = value.as_array() else {
            continue;
        };
        for item in items {
            if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                ids.push(id.to_string());
            }
        }
    }
    ids
}

fn strip_managed() -> Result<(), String> {
    let real = expand_home(SETTINGS);
    if !real.exists() {
        return Ok(());
    }
    let root = read_jsonc_cst_strict(&real)?;
    let Some(obj) = root.object_value() else {
        return Ok(());
    };
    let mut owned_ids = Vec::new();
    if let Some(providers) = obj.object_value("modelProviders") {
        owned_ids = owned_model_ids(&providers);
        for (key, _) in OWNED {
            cst_remove_prop(&providers, key);
        }
    }
    if let Some(protocols) = obj.object_value("providerProtocol") {
        for (key, _) in OWNED {
            cst_remove_prop(&protocols, key);
        }
    }
    if let Some(env) = obj.object_value("env") {
        strip_prefix(&env, "PROVIDERDOCK_");
    }
    if let Some(model) = obj.object_value("model") {
        let name = model
            .get("name")
            .and_then(|prop| prop.value())
            .and_then(|node| node.to_serde_value())
            .and_then(|value| value.as_str().map(str::to_string));
        if let Some(name) = name {
            if owned_ids.iter().any(|id| id == &name) {
                cst_remove_prop(&model, "name");
            }
        }
    }
    atomic_replace_private(SETTINGS, &cst_to_string_trailing_nl(&root))
}

impl Agent for QwenAgent {
    fn id(&self) -> &str {
        "qwen"
    }

    fn icon_file(&self) -> &str {
        "qwen.svg"
    }

    fn is_installed(&self) -> bool {
        command_exists("qwen") || config_dir_exists("~/.qwen")
    }

    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            id: "qwen".into(),
            display_name: "Qwen Code".into(),
            icon_glyph: "✦".into(),
            supports_multi_provider: true,
            primary_config_path: SETTINGS.into(),
            skills_dir: "~/.qwen/skills".into(),
        }
    }

    fn preview_config(&self, ctx: &PlanCtx<'_>) -> String {
        render(ctx).unwrap_or_else(|err| err)
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let text = render(ctx)?;
        atomic_write_private("qwen", SETTINGS, &text)?;
        Ok("已写入 Qwen Code 配置".into())
    }

    fn restore(&self) -> Result<(), String> {
        let real = expand_home(SETTINGS);
        if backup_file_path("qwen", &real).exists() {
            restore_backup("qwen", SETTINGS)
        } else {
            strip_managed()
        }
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        merge_json_mcp_and_write_preserving(
            "qwen",
            SETTINGS,
            "mcpServers",
            servers,
            JsonMcpFormat::Qwen,
            None,
        )
    }

    fn scan_mcp(&self) -> Vec<Value> {
        read_json_mcp(SETTINGS, "mcpServers")
    }

    fn reset_to_factory_default(&self) -> Result<String, String> {
        remove_owned_mcp_entries("qwen", SETTINGS, "mcpServers")?;
        strip_managed()?;
        clear_agent_backups_in(&backups_dir(), &["qwen"]);
        Ok("已重置 Qwen Code 的 ProviderDock 配置".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentConfigPlan, ModelSpec, SubscriptionAccount};
    use crate::tests::TempHomeGuard;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    fn temp_home(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "providerdock-qwen-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sub(
        id: &str,
        protocol: &str,
        endpoint: &str,
        key: &str,
        model: &str,
    ) -> SubscriptionAccount {
        SubscriptionAccount {
            id: id.into(),
            provider_id: "custom".into(),
            name: id.into(),
            protocol: protocol.into(),
            endpoint: endpoint.into(),
            api_key: key.into(),
            models: vec![ModelSpec::new(model, 128, 8, &["text"], &["none"])],
            ..Default::default()
        }
    }

    fn plan(mode: &str, bindings: Vec<AgentBinding>, default: AgentBinding) -> AgentConfigPlan {
        AgentConfigPlan {
            agent_id: "qwen".into(),
            enabled: true,
            route_mode: mode.into(),
            gateway_port: 18080,
            bindings,
            default_binding: default,
            lock_auxiliary_model: false,
            env: Default::default(),
            thinking_fallback_direction: Default::default(),
        }
    }

    #[test]
    fn harness_qwen_proxy_uses_auth_protocol_and_gateway_env() {
        let dir = temp_home("proxy");
        let _guard = TempHomeGuard::set(&dir);
        let subs = vec![
            sub(
                "chat",
                "openai-completions",
                "https://chat.example/v1",
                "sk-chat",
                "gpt-a",
            ),
            sub(
                "resp",
                "openai-responses",
                "https://resp.example/v1",
                "sk-resp",
                "gpt-b",
            ),
            sub(
                "anth",
                "anthropic",
                "https://anth.example",
                "sk-anth",
                "claude-a",
            ),
        ];
        let bindings = vec![
            AgentBinding {
                sub_id: "chat".into(),
                model_id: "gpt-a".into(),
            },
            AgentBinding {
                sub_id: "resp".into(),
                model_id: "gpt-b".into(),
            },
            AgentBinding {
                sub_id: "anth".into(),
                model_id: "claude-a".into(),
            },
        ];
        let default = bindings[2].clone();
        let plan = plan("proxy", bindings, default);
        let ctx = PlanCtx {
            plan: &plan,
            subscriptions: &subs,
        };
        QwenAgent.setup(&ctx).unwrap();

        let path = dir.join(".qwen/settings.json");
        #[cfg(unix)]
        {
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(value["security"]["auth"]["selectedType"], "anthropic");
        assert_ne!(value["security"]["auth"]["selectedType"], "providerdock");
        assert_eq!(value["model"]["name"], "claude-a");
        let env = value["env"].as_object().unwrap();
        assert_eq!(env.len(), 1);
        assert_eq!(env["PROVIDERDOCK_GATEWAY_API_KEY"], "local-gateway-token");
        let chat = &value["modelProviders"]["providerdock"][0];
        assert_eq!(chat["baseUrl"], "http://127.0.0.1:18080/route/qwen/v1");
        assert!(chat.get("wireApi").is_none());
        assert!(chat.get("apiKey").is_none());
        assert_eq!(
            value["modelProviders"]["providerdock-responses"][0]["wireApi"],
            "responses"
        );
        let anth = &value["modelProviders"]["providerdock-anthropic"][0]["baseUrl"]
            .as_str()
            .unwrap();
        assert_eq!(*anth, "http://127.0.0.1:18080/route/qwen");
        assert!(!anth.ends_with("/v1"));
        assert_eq!(QwenAgent.descriptor().skills_dir, "~/.qwen/skills");
    }

    #[test]
    fn harness_qwen_direct_keeps_each_subscription_and_user_providers() {
        let dir = temp_home("direct");
        let _guard = TempHomeGuard::set(&dir);
        let settings = dir.join(".qwen/settings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        let original = r#"{
  "modelProviders": {"openai": [{"id": "user-gpt", "name": "User"}]},
  "env": {"OPENAI_API_KEY": "user-key"}
}
"#;
        std::fs::write(&settings, original).unwrap();
        let subs = vec![
            sub(
                "one",
                "openai-completions",
                "https://one.example/v1",
                "sk-one",
                "m-one",
            ),
            sub(
                "two",
                "openai-completions",
                "https://two.example/v1",
                "sk-two",
                "m-two",
            ),
        ];
        let bindings = vec![
            AgentBinding {
                sub_id: "one".into(),
                model_id: "m-one".into(),
            },
            AgentBinding {
                sub_id: "two".into(),
                model_id: "m-two".into(),
            },
        ];
        let plan = plan("direct", bindings.clone(), bindings[0].clone());
        let ctx = PlanCtx {
            plan: &plan,
            subscriptions: &subs,
        };
        QwenAgent.setup(&ctx).unwrap();
        let value: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(value["modelProviders"]["openai"][0]["id"], "user-gpt");
        assert_eq!(value["env"]["OPENAI_API_KEY"], "user-key");
        assert_eq!(value["security"]["auth"]["selectedType"], "openai");
        let models = value["modelProviders"]["providerdock"].as_array().unwrap();
        assert_eq!(models.len(), 2);
        assert_ne!(models[0]["baseUrl"], models[1]["baseUrl"]);
        assert_ne!(models[0]["envKey"], models[1]["envKey"]);
        assert_eq!(models[0]["baseUrl"], "https://one.example/v1");
        assert_eq!(models[1]["baseUrl"], "https://two.example/v1");
        assert_eq!(
            value["env"][models[0]["envKey"].as_str().unwrap()],
            "sk-one"
        );
        assert_eq!(
            value["env"][models[1]["envKey"].as_str().unwrap()],
            "sk-two"
        );

        QwenAgent.restore().unwrap();
        let restored = std::fs::read_to_string(&settings).unwrap();
        assert_eq!(restored, original);
    }

    #[test]
    fn harness_qwen_mcp_rewrites_http_url_and_keeps_foreign_servers() {
        let dir = temp_home("mcp");
        let _guard = TempHomeGuard::set(&dir);
        let settings = dir.join(".qwen/settings.json");
        std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
        std::fs::write(
            &settings,
            r#"{"mcpServers":{"mine":{"command":"user-mcp","args":[]}}}"#,
        )
        .unwrap();
        QwenAgent
            .sync_mcp(&[
                json!({"name": "remote", "transport": "https://mcp.example/rpc", "headers": {"Authorization": "Bearer t"}}),
                json!({"name": "events", "transport": "sse: https://mcp.example/sse"}),
                json!({"name": "local", "transport": "uvx tool", "env": {"FOO": "bar"}}),
            ])
            .unwrap();
        let value: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(value["mcpServers"]["mine"]["command"], "user-mcp");
        assert_eq!(
            value["mcpServers"]["remote"]["httpUrl"],
            "https://mcp.example/rpc"
        );
        assert!(value["mcpServers"]["remote"].get("url").is_none());
        assert_eq!(
            value["mcpServers"]["events"]["url"],
            "https://mcp.example/sse"
        );
        assert_eq!(value["mcpServers"]["local"]["command"], "uvx");
        QwenAgent.sync_mcp(&[]).unwrap();
        let value: Value =
            serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
        assert!(value["mcpServers"].get("remote").is_none());
        assert_eq!(value["mcpServers"]["mine"]["command"], "user-mcp");
    }
}
