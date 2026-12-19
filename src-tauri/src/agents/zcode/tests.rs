use super::*;
use crate::model::{AgentBinding, AgentConfigPlan, ModelSpec, SubscriptionAccount};
use crate::tests::TempHomeGuard;
use serde_json::json;

fn temp_home(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "providerdock-zcode-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn sub(id: &str, protocol: &str, endpoint: &str, key: &str, model: &str) -> SubscriptionAccount {
    SubscriptionAccount {
        id: id.into(),
        provider_id: "custom".into(),
        name: id.into(),
        protocol: protocol.into(),
        endpoint: endpoint.into(),
        api_key: key.into(),
        models: vec![ModelSpec::new(model, 16, 4, &["text"], &["none"])],
        ..Default::default()
    }
}

fn make_plan(mode: &str, bindings: Vec<AgentBinding>, default: AgentBinding) -> AgentConfigPlan {
    AgentConfigPlan {
        agent_id: "zcode".into(),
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

fn rule<'a>(root: &'a Value, id: &str) -> &'a Value {
    root["config"]["providerConfigRules"]["providerRules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|rule| rule["providerId"] == id)
        .unwrap_or_else(|| panic!("missing {id}"))
}

#[test]
fn harness_zcode_proxy_keeps_account_providers_and_credentials() {
    let dir = temp_home("proxy");
    let _guard = TempHomeGuard::set(&dir);
    let provider = dir.join(".zcode/v2/provider_config.json");
    let creds = dir.join(".zcode/v2/credentials.json");
    std::fs::create_dir_all(provider.parent().unwrap()).unwrap();
    let bigmodel = json!({
        "providerId": "bigmodel",
        "config": {
            "access": {"type": "oauth", "apiKey": "account-token"},
            "api": {"type": "anthropic-messages", "baseUrl": "https://bigmodel.example"}
        }
    });
    let original = json!({
        "schemaVersion": 1,
        "config": {
            "providerConfigRules": {"providerRules": [bigmodel.clone()]},
            "defaultModelSelection": {"providerId": "bigmodel", "modelId": "glm-4"}
        }
    });
    std::fs::write(&provider, serde_json::to_string_pretty(&original).unwrap()).unwrap();
    let cred_bytes = b"credentials-do-not-touch";
    std::fs::write(&creds, cred_bytes).unwrap();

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
    let plan = make_plan("proxy", bindings.clone(), bindings[2].clone());
    let ctx = PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };
    let preview = ZcodeAgent.preview_config(&ctx);
    assert_eq!(
        preview,
        ZcodeAgent.preview_config_with_mcp(&ctx, &[json!({"name": "nope"})])
    );
    ZcodeAgent.setup(&ctx).unwrap();

    assert_eq!(std::fs::read(&creds).unwrap(), cred_bytes);
    let value: Value = serde_json::from_str(&std::fs::read_to_string(&provider).unwrap()).unwrap();
    assert!(value.get("mcp").is_none());
    assert_eq!(value["schemaVersion"], 1);
    assert_eq!(rule(&value, "bigmodel"), &bigmodel);
    assert_eq!(
        rule(&value, "providerdock")["config"]["api"]["type"],
        "openai-chat-completions"
    );
    assert!(rule(&value, "providerdock")["config"]["api"]
        .get("baseURL")
        .is_none());
    assert!(rule(&value, "providerdock")["config"]["api"]["baseUrl"]
        .as_str()
        .unwrap()
        .ends_with("/route/zcode/v1"));
    assert_eq!(
        rule(&value, "providerdock-responses")["config"]["api"]["type"],
        "openai-responses"
    );
    let anth = rule(&value, "providerdock-anthropic")["config"]["api"]["baseUrl"]
        .as_str()
        .unwrap();
    assert_eq!(anth, "http://127.0.0.1:18080/route/zcode");
    assert!(!anth.ends_with("/v1"));
    assert_eq!(
        value["config"]["defaultModelSelection"]["providerId"],
        "providerdock-anthropic"
    );

    let provider_bytes = std::fs::read(&provider).unwrap();
    let config = dir.join(".zcode/cli/config.json");
    let setting = dir.join(".zcode/cli/setting.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, r#"{"mcp":{"servers":{"mine":{"type":"stdio","command":"user","args":[],"enabled":true}}}}"#).unwrap();
    std::fs::write(&setting, r#"{"mcp":{"servers":{"other":{"type":"stdio","command":"else","args":[],"enabled":true}}}}"#).unwrap();
    ZcodeAgent
        .sync_mcp(&[json!({"name": "dock", "transport": "https://mcp.example/rpc"})])
        .unwrap();
    assert_eq!(std::fs::read(&provider).unwrap(), provider_bytes);
    assert_eq!(std::fs::read(&creds).unwrap(), cred_bytes);
    let config_v: Value = serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    let setting_v: Value =
        serde_json::from_str(&std::fs::read_to_string(&setting).unwrap()).unwrap();
    assert_eq!(config_v["mcp"]["servers"]["mine"]["command"], "user");
    assert_eq!(setting_v["mcp"]["servers"]["other"]["command"], "else");
    assert_eq!(config_v["mcp"]["servers"]["dock"]["type"], "http");
    assert_eq!(
        config_v["mcp"]["servers"]["dock"]["url"],
        "https://mcp.example/rpc"
    );
    assert_eq!(
        setting_v["mcp"]["servers"]["dock"]["url"],
        "https://mcp.example/rpc"
    );
    assert!(value_from_disk_has_no_mcp_in_provider(&provider));

    ZcodeAgent.restore().unwrap();
    let restored: Value =
        serde_json::from_str(&std::fs::read_to_string(&provider).unwrap()).unwrap();
    assert!(restored["config"]["providerConfigRules"]["providerRules"]
        .as_array()
        .unwrap()
        .iter()
        .all(|rule| !rule["providerId"]
            .as_str()
            .unwrap_or("")
            .starts_with("providerdock")));
    assert_eq!(rule(&restored, "bigmodel"), &bigmodel);
    assert_eq!(
        restored["config"]["defaultModelSelection"]["providerId"],
        "bigmodel"
    );
}

fn value_from_disk_has_no_mcp_in_provider(path: &std::path::Path) -> bool {
    let value: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    value.get("mcp").is_none()
}

#[test]
fn harness_zcode_refuses_non_api_key_and_keeps_later_providers() {
    let dir = temp_home("guard");
    let _guard = TempHomeGuard::set(&dir);
    let provider = dir.join(".zcode/v2/provider_config.json");
    std::fs::create_dir_all(provider.parent().unwrap()).unwrap();
    let original = r#"{"schemaVersion":1,"config":{"providerConfigRules":{"providerRules":[{"providerId":"providerdock","config":{"access":{"type":"oauth"}}}]}}}"#;
    std::fs::write(&provider, original).unwrap();
    let subs = vec![sub(
        "chat",
        "openai-completions",
        "https://chat.example/v1",
        "sk-chat",
        "gpt-a",
    )];
    let binding = AgentBinding {
        sub_id: "chat".into(),
        model_id: "gpt-a".into(),
    };
    let plan = make_plan("proxy", vec![binding.clone()], binding);
    let ctx = PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };
    let err = ZcodeAgent.setup(&ctx).unwrap_err();
    assert!(err.contains("oauth"));
    assert_eq!(std::fs::read_to_string(&provider).unwrap(), original);

    std::fs::write(
        &provider,
        r#"{"schemaVersion":1,"config":{"providerConfigRules":{"providerRules":[]}}}"#,
    )
    .unwrap();
    ZcodeAgent.setup(&ctx).unwrap();
    let mut value: Value =
        serde_json::from_str(&std::fs::read_to_string(&provider).unwrap()).unwrap();
    value["config"]["providerConfigRules"]["providerRules"]
        .as_array_mut()
        .unwrap()
        .push(json!({"providerId": "example", "config": {"access": {"type": "api-key", "apiKey": "user"}}}));
    std::fs::write(&provider, serde_json::to_string(&value).unwrap()).unwrap();
    let subs = vec![
        sub(
            "chat",
            "openai-completions",
            "https://chat.example/v1",
            "sk-chat",
            "gpt-a",
        ),
        sub(
            "extra",
            "openai-completions",
            "https://chat.example/v1",
            "sk-chat",
            "gpt-c",
        ),
    ];
    let bindings = vec![
        AgentBinding {
            sub_id: "chat".into(),
            model_id: "gpt-a".into(),
        },
        AgentBinding {
            sub_id: "extra".into(),
            model_id: "gpt-c".into(),
        },
    ];
    let again = make_plan("proxy", bindings.clone(), bindings[0].clone());
    let ctx = PlanCtx {
        plan: &again,
        subscriptions: &subs,
    };
    ZcodeAgent.setup(&ctx).unwrap();
    let value: Value = serde_json::from_str(&std::fs::read_to_string(&provider).unwrap()).unwrap();
    assert!(rule(&value, "example")["config"]["access"]["apiKey"] == "user");
    let ids = rule(&value, "providerdock")["config"]["personalModelIds"]
        .as_array()
        .unwrap();
    assert!(ids.iter().any(|id| id == "gpt-a"));
    assert!(ids.iter().any(|id| id == "gpt-c"));
}

#[test]
fn harness_zcode_scan_prefers_config_json() {
    let dir = temp_home("scan");
    let _guard = TempHomeGuard::set(&dir);
    let config = dir.join(".zcode/cli/config.json");
    let setting = dir.join(".zcode/cli/setting.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(
        &config,
        r#"{"mcp":{"servers":{"shared":{"type":"http","url":"https://from-config","enabled":true}}}}"#,
    )
    .unwrap();
    std::fs::write(
        &setting,
        r#"{"mcp":{"servers":{"shared":{"type":"http","url":"https://from-setting","enabled":true},"only-setting":{"type":"http","url":"https://setting-only","enabled":true}}}}"#,
    )
    .unwrap();
    let scanned = ZcodeAgent.scan_mcp();
    assert_eq!(scanned.len(), 2);
    let shared = scanned
        .iter()
        .find(|item| item["name"] == "shared")
        .unwrap();
    assert_eq!(shared["transport"], "https://from-config");
}
