//! MiMo Code：用 JSONC CST 写 `provider.providerdock`，npm 固定为 OpenAI 兼容适配器。
//!
//! 非 Chat 协议直接返回错误，不把 Anthropic / Responses 折进这个适配器。
//! 直写出现第二组 baseURL 或 apiKey 时也返回错误，避免多订阅串到同一个上游。

use crate::agents::config_io::*;
use crate::agents::{
    command_exists, config_dir_exists, endpoint_for_sub, protocol_for_sub, Agent, AgentDescriptor,
    PlanCtx,
};
use crate::model::{AgentBinding, WireProtocol};
use crate::paths::{backups_dir, expand_home};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::path::PathBuf;

pub struct MimoCodeAgent;

const GATEWAY_TOKEN: &str = "local-gateway-token";
const NON_CHAT_ERR: &str = "MiMo Code 适配器只写 @ai-sdk/openai-compatible，Anthropic / Responses 订阅请改用支持该协议的 harness";
const MULTI_UPSTREAM_ERR: &str = "MiMo Code 这一版只有一个 provider 的 baseURL 与 apiKey，多个订阅会串到同一上游，请改用本地路由或只保留一个订阅";
const MCP_ERR: &str = "MiMo Code 的 MCP 配置路径未在官方文档确认";

fn mimo_home() -> PathBuf {
    match std::env::var("MIMOCODE_HOME") {
        Ok(value) if !value.trim().is_empty() => PathBuf::from(value.trim()),
        _ => expand_home("~/.config/mimocode"),
    }
}

fn config_template() -> String {
    match std::env::var("MIMOCODE_HOME") {
        Ok(value) if !value.trim().is_empty() => {
            let dir = PathBuf::from(value.trim());
            let jsonc = dir.join("mimocode.jsonc");
            let json = dir.join("mimocode.json");
            if jsonc.is_file() || !json.is_file() {
                jsonc.to_string_lossy().into_owned()
            } else {
                json.to_string_lossy().into_owned()
            }
        }
        _ => {
            let jsonc = "~/.config/mimocode/mimocode.jsonc";
            let json = "~/.config/mimocode/mimocode.json";
            if expand_home(jsonc).is_file() || !expand_home(json).is_file() {
                jsonc.to_string()
            } else {
                json.to_string()
            }
        }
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

struct Prepared {
    base_url: String,
    api_key: String,
    models: Map<String, Value>,
    default_model: String,
}

fn prepare(ctx: &PlanCtx<'_>) -> Result<Prepared, String> {
    let ordered = active_bindings(ctx);
    if ordered.is_empty() {
        return Err("没有可写入 MiMo Code 的模型绑定".into());
    }
    let proxy = ctx.plan.route_mode == "proxy";
    let mut pairs = HashSet::new();
    for binding in &ordered {
        let sub = ctx
            .find_sub(&binding.sub_id)
            .ok_or_else(|| format!("找不到订阅 {}", binding.sub_id))?;
        let proto = protocol_for_sub(Some(sub));
        if proto != WireProtocol::OpenAiChat {
            return Err(NON_CHAT_ERR.into());
        }
        if !proxy {
            pairs.insert((
                endpoint_for_sub(sub, WireProtocol::OpenAiChat),
                sub.api_key.clone(),
            ));
        }
    }
    if pairs.len() > 1 {
        return Err(MULTI_UPSTREAM_ERR.into());
    }

    let exposed = ctx.exposed_model_map();
    let default_binding = choose_default(ctx, &ordered);
    let mut models = Map::new();
    let mut default_model = String::new();
    for binding in &ordered {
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
        models.insert(exposed_id.clone(), json!({ "name": display }));
        if binding.sub_id == default_binding.sub_id && binding.model_id == default_binding.model_id
        {
            default_model = format!("providerdock/{exposed_id}");
        }
    }
    let (base_url, api_key) = if proxy {
        (
            format!(
                "http://127.0.0.1:{}/route/mimocode/v1",
                ctx.plan.gateway_port
            ),
            GATEWAY_TOKEN.to_string(),
        )
    } else {
        let (endpoint, key) = pairs.into_iter().next().ok_or("没有可写入的上游")?;
        (endpoint, key)
    };
    Ok(Prepared {
        base_url,
        api_key,
        models,
        default_model,
    })
}

fn render(ctx: &PlanCtx<'_>) -> Result<String, String> {
    let prepared = prepare(ctx)?;
    let template = config_template();
    let root = read_jsonc_cst_strict(&expand_home(&template))?;
    let obj = root.object_value_or_set();
    let providers = obj.object_value_or_set("provider");
    cst_set_prop(
        &providers,
        "providerdock",
        &json!({
            "name": "ProviderDock",
            "npm": "@ai-sdk/openai-compatible",
            "only_configured_models": true,
            "options": {
                "baseURL": prepared.base_url,
                "apiKey": prepared.api_key,
            },
            "models": prepared.models,
        }),
    );
    cst_set_prop(&obj, "model", &json!(prepared.default_model));
    Ok(cst_to_string_trailing_nl(&root))
}

fn strip_managed() -> Result<(), String> {
    let template = config_template();
    let real = expand_home(&template);
    if !real.is_file() {
        return Ok(());
    }
    let root = read_jsonc_cst_strict(&real)?;
    let Some(obj) = root.object_value() else {
        return Ok(());
    };
    if let Some(providers) = obj.object_value("provider") {
        cst_remove_prop(&providers, "providerdock");
    }
    let model = obj
        .get("model")
        .and_then(|prop| prop.value())
        .and_then(|node| node.to_serde_value())
        .and_then(|value| value.as_str().map(str::to_string));
    if model
        .as_deref()
        .is_some_and(|name| name.starts_with("providerdock/"))
    {
        cst_remove_prop(&obj, "model");
    }
    atomic_write_private("mimocode", &template, &cst_to_string_trailing_nl(&root))
}

impl Agent for MimoCodeAgent {
    fn id(&self) -> &str {
        "mimocode"
    }

    fn icon_file(&self) -> &str {
        "mimo.svg"
    }

    fn is_installed(&self) -> bool {
        command_exists("mimo") || mimo_home().is_dir() || config_dir_exists("~/.config/mimocode")
    }

    fn descriptor(&self) -> AgentDescriptor {
        AgentDescriptor {
            id: "mimocode".into(),
            display_name: "MiMo Code".into(),
            icon_glyph: "◇".into(),
            supports_multi_provider: true,
            primary_config_path: config_template(),
            skills_dir: String::new(),
        }
    }

    fn preview_config(&self, ctx: &PlanCtx<'_>) -> String {
        render(ctx).unwrap_or_else(|err| err)
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        let text = render(ctx)?;
        atomic_write_private("mimocode", &config_template(), &text)?;
        Ok("已写入 MiMo Code 配置".into())
    }

    fn restore(&self) -> Result<(), String> {
        strip_managed()
    }

    fn sync_mcp(&self, _servers: &[Value]) -> Result<(), String> {
        Err(MCP_ERR.into())
    }

    fn scan_mcp(&self) -> Vec<Value> {
        Vec::new()
    }

    fn reset_to_factory_default(&self) -> Result<String, String> {
        strip_managed()?;
        clear_agent_backups_in(&backups_dir(), &["mimocode"]);
        Ok("已重置 MiMo Code 的 ProviderDock 配置".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentConfigPlan, ModelSpec, SubscriptionAccount};
    use crate::tests::TempHomeGuard;

    fn temp_home(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "providerdock-mimocode-{name}-{}-{}",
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
            models: vec![ModelSpec::new(model, 32, 4, &["text"], &["none"])],
            ..Default::default()
        }
    }

    fn make_plan(mode: &str, bindings: Vec<AgentBinding>, default: AgentBinding) -> AgentConfigPlan {
        AgentConfigPlan {
            agent_id: "mimocode".into(),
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
    fn harness_mimocode_proxy_preserves_schema_and_foreign_provider() {
        let dir = temp_home("proxy");
        let _guard = TempHomeGuard::set(&dir);
        let path = dir.join(".config/mimocode/mimocode.jsonc");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            "{\n  // keep\n  \"$schema\": \"https://example.invalid/mimocode.json\",\n  \"provider\": { \"xiaomi\": { \"name\": \"Xiaomi\" } }\n}\n",
        )
        .unwrap();
        let subs = vec![sub(
            "chat",
            "openai-completions",
            "https://chat.example/v1",
            "sk-chat",
            "mimo-model",
        )];
        let binding = AgentBinding {
            sub_id: "chat".into(),
            model_id: "mimo-model".into(),
        };
        let plan = make_plan("proxy", vec![binding.clone()], binding);
        let ctx = PlanCtx {
            plan: &plan,
            subscriptions: &subs,
        };
        MimoCodeAgent.setup(&ctx).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("// keep"));
        assert!(text.contains("https://example.invalid/mimocode.json"));
        let value = crate::agents::config_io::read_jsonc_strict(&path).unwrap();
        assert_eq!(
            value["provider"]["providerdock"]["npm"],
            "@ai-sdk/openai-compatible"
        );
        assert_eq!(
            value["provider"]["providerdock"]["options"]["baseURL"],
            "http://127.0.0.1:18080/route/mimocode/v1"
        );
        assert_eq!(
            value["provider"]["providerdock"]["options"]["apiKey"],
            "local-gateway-token"
        );
        assert_eq!(value["provider"]["xiaomi"]["name"], "Xiaomi");
        assert_eq!(value["model"], "providerdock/mimo-model");
        MimoCodeAgent.restore().unwrap();
        let restored = crate::agents::config_io::read_jsonc_strict(&path).unwrap();
        assert!(restored["provider"].get("providerdock").is_none());
        assert_eq!(restored["provider"]["xiaomi"]["name"], "Xiaomi");
        assert!(restored.get("model").is_none());
    }

    #[test]
    fn harness_mimocode_rejects_non_chat_and_split_upstreams() {
        let dir = temp_home("reject");
        let _guard = TempHomeGuard::set(&dir);
        let anth = sub(
            "anth",
            "anthropic",
            "https://anth.example",
            "sk-anth",
            "claude-a",
        );
        let binding = AgentBinding {
            sub_id: "anth".into(),
            model_id: "claude-a".into(),
        };
        let plan = make_plan("direct", vec![binding.clone()], binding);
        let ctx = PlanCtx {
            plan: &plan,
            subscriptions: std::slice::from_ref(&anth),
        };
        let err = MimoCodeAgent.setup(&ctx).unwrap_err();
        assert!(err.contains("@ai-sdk/openai-compatible"));
        assert!(!dir.join(".config/mimocode/mimocode.jsonc").exists());

        let path = dir.join(".config/mimocode/mimocode.jsonc");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let original = br#"{"provider":{"xiaomi":{"name":"Xiaomi"}}}"#;
        std::fs::write(&path, original).unwrap();
        let subs = vec![
            sub(
                "a",
                "openai-completions",
                "https://a.example/v1",
                "sk-a",
                "m-a",
            ),
            sub(
                "b",
                "openai-completions",
                "https://b.example/v1",
                "sk-b",
                "m-b",
            ),
        ];
        let bindings = vec![
            AgentBinding {
                sub_id: "a".into(),
                model_id: "m-a".into(),
            },
            AgentBinding {
                sub_id: "b".into(),
                model_id: "m-b".into(),
            },
        ];
        let split = make_plan("direct", bindings.clone(), bindings[0].clone());
        let ctx = PlanCtx {
            plan: &split,
            subscriptions: &subs,
        };
        let err = MimoCodeAgent.setup(&ctx).unwrap_err();
        assert!(err.contains("串到同一上游"));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let err = MimoCodeAgent.sync_mcp(&[]).unwrap_err();
        assert!(err.contains("MCP"));
        assert!(MimoCodeAgent.scan_mcp().is_empty());
    }
}
