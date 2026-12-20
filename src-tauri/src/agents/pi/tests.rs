use super::*;
use crate::model::AgentConfigPlan;
use chrono::Local;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "providerdock-pi-agent-test-{}-{}-{}",
        name,
        std::process::id(),
        Local::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let _ = fs::create_dir_all(&dir);
    dir
}

fn sample_subs() -> Vec<SubscriptionAccount> {
    let mut spec_chat = ModelSpec::new(
        "qwen3.8-27b",
        235,
        10,
        &["text", "image", "audio", "pdf", "IMAGE"],
        &["low", "high"],
    );
    spec_chat.display_name = "Qwen 3.8".into();
    spec_chat.has_pricing = true;
    spec_chat.input_cost_per_m = 0.4;
    spec_chat.output_cost_per_m = 1.2;
    spec_chat.cache_read_cost_per_m = 0.1;
    spec_chat.cache_write_cost_per_m = 0.0;

    let spec_resp = ModelSpec::new("gpt-5", 400, 128, &["text"], &["medium", "high"]);
    let spec_anth = ModelSpec::new("claude-sonnet-4-5", 200, 16, &["text", "image"], &["high"]);

    vec![
        SubscriptionAccount {
            id: "sub_chat".into(),
            provider_id: "custom".into(),
            name: "OpenAI Compatible".into(),
            endpoint: "https://api.chat.example/v1".into(),
            api_key: "sk-chat-secret".into(),
            protocol: "openai-completions".into(),
            models: vec![spec_chat],
            ..Default::default()
        },
        SubscriptionAccount {
            id: "sub_resp".into(),
            provider_id: "custom".into(),
            name: "Responses Sub".into(),
            endpoint: "https://api.resp.example/v1".into(),
            api_key: "sk-resp-secret".into(),
            protocol: "openai-responses".into(),
            models: vec![spec_resp],
            ..Default::default()
        },
        SubscriptionAccount {
            id: "sub_anth".into(),
            provider_id: "custom".into(),
            name: "Anthropic Sub".into(),
            endpoint: "https://api.anth.example/v1".into(),
            api_key: "sk-anth-secret".into(),
            protocol: "anthropic".into(),
            models: vec![spec_anth],
            ..Default::default()
        },
    ]
}

fn sample_plan(route_mode: &str) -> AgentConfigPlan {
    AgentConfigPlan {
        agent_id: "pi".into(),
        enabled: true,
        route_mode: route_mode.into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding {
                sub_id: "sub_chat".into(),
                model_id: "qwen3.8-27b".into(),
            },
            AgentBinding {
                sub_id: "sub_resp".into(),
                model_id: "gpt-5".into(),
            },
            AgentBinding {
                sub_id: "sub_anth".into(),
                model_id: "claude-sonnet-4-5".into(),
            },
        ],
        default_binding: AgentBinding {
            sub_id: "sub_chat".into(),
            model_id: "qwen3.8-27b".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    }
}

#[test]
fn build_models_json_preserves_foreign_providers_and_protocol_rules() {
    let subs = sample_subs();
    let existing = json!({
        "$schema": "https://pi.dev/schemas/models.schema.json",
        "providers": {
            "funde": {
                "baseUrl": "https://user-kept.example/v1",
                "api": "openai-completions",
                "apiKey": "sk-user",
                "models": [{ "id": "user-model" }]
            }
        }
    });

    // 1. Proxy mode
    let proxy_plan = sample_plan("proxy");
    let proxy_ctx = PlanCtx {
        plan: &proxy_plan,
        subscriptions: &subs,
    };
    let proxy_text = build_models_json(&proxy_ctx, existing.clone());
    let proxy_val: Value = serde_json::from_str(&proxy_text).unwrap();

    assert_eq!(
        proxy_val["$schema"],
        "https://pi.dev/schemas/models.schema.json"
    );
    assert!(proxy_val["providers"].get("funde").is_some());
    let pd = &proxy_val["providers"]["providerdock"];
    assert_eq!(pd["baseUrl"], "http://127.0.0.1:18080/route/pi/v1");
    assert_eq!(pd["api"], "openai-completions");
    assert_eq!(pd["apiKey"], "local-gateway-token");
    assert!(!proxy_text.contains("sk-chat-secret"));

    let models = pd["models"].as_array().unwrap();
    assert_eq!(models.len(), 3);

    // Chat model: filtered input modalities, cost, compat.supportsReasoningEffort
    assert_eq!(models[0]["id"], "qwen3.8-27b");
    assert_eq!(models[0]["name"], "Qwen 3.8 (OpenAI Compatible)");
    assert!(models[0].get("api").is_none());
    assert_eq!(models[0]["input"], json!(["text", "image"]));
    assert_eq!(models[0]["contextWindow"], 235_000);
    assert_eq!(models[0]["maxTokens"], 10_000);
    assert_eq!(models[0]["cost"]["input"], 0.4);
    assert_eq!(models[0]["compat"]["supportsReasoningEffort"], true);
    assert_eq!(models[0]["compat"]["thinkingFormat"], "openai");

    // Responses model: per-model api=openai-responses and NO compat
    assert_eq!(models[1]["id"], "gpt-5");
    assert_eq!(models[1]["api"], "openai-responses");
    assert!(models[1].get("compat").is_none());

    // 2. Direct mode
    let direct_plan = sample_plan("direct");
    let direct_ctx = PlanCtx {
        plan: &direct_plan,
        subscriptions: &subs,
    };
    let direct_text =
        build_models_json(&direct_ctx, serde_json::from_str(&proxy_text).unwrap());
    let direct_val: Value = serde_json::from_str(&direct_text).unwrap();

    assert!(direct_val["providers"].get("funde").is_some());
    assert!(direct_val["providers"].get("providerdock").is_none());
    assert_eq!(
        direct_val["providers"]["sub_chat"]["api"],
        "openai-completions"
    );
    assert_eq!(
        direct_val["providers"]["sub_chat"]["baseUrl"],
        "https://api.chat.example/v1"
    );
    assert_eq!(
        direct_val["providers"]["sub_resp"]["api"],
        "openai-responses"
    );
    assert!(direct_val["providers"]["sub_resp"]["models"][0]
        .get("compat")
        .is_none());
    assert_eq!(
        direct_val["providers"]["sub_anth"]["api"],
        "anthropic-messages"
    );
    // Anthropic baseUrl strips trailing /v1
    assert_eq!(
        direct_val["providers"]["sub_anth"]["baseUrl"],
        "https://api.anth.example"
    );
    assert!(direct_val["providers"]["sub_anth"]["models"][0]
        .get("compat")
        .is_none());
}

#[test]
fn setup_and_restore_sync_pi_settings_and_desktop_branches() {
    let root = temp_dir("lifecycle");
    let agent_dir = root.join("agent");
    let desktop_dir = root.join("desktop");
    let backups = root.join("backups");
    fs::create_dir_all(&agent_dir).unwrap();
    fs::create_dir_all(&desktop_dir).unwrap();

    let subs = sample_subs();
    let plan = sample_plan("proxy");
    let ctx = PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };

    // Original ~/.pi/agent/settings.json
    fs::write(
        agent_dir.join("settings.json"),
        json_pretty(&json!({
            "theme": "dark",
            "defaultProvider": "funde",
            "defaultModel": "old-model",
            "packages": ["npm:demo"]
        })),
    )
    .unwrap();

    // Case A: desktop settings missing -> should NOT be created
    let _ = setup_pi_at(&ctx, &agent_dir, &desktop_dir, &backups).unwrap();
    assert!(!desktop_dir.join("settings.json").exists());
    let pi_set: Value =
        serde_json::from_str(&fs::read_to_string(agent_dir.join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(pi_set["defaultProvider"], "providerdock");
    assert_eq!(pi_set["defaultModel"], "qwen3.8-27b");
    assert_eq!(pi_set["theme"], "dark");
    assert_eq!(pi_set["packages"], json!(["npm:demo"]));

    // Restore brings back original ~/.pi/agent/settings.json
    restore_pi_files_at(&agent_dir, &desktop_dir, &backups).unwrap();
    let restored_set: Value =
        serde_json::from_str(&fs::read_to_string(agent_dir.join("settings.json")).unwrap())
            .unwrap();
    assert_eq!(restored_set["defaultProvider"], "funde");
    assert_eq!(restored_set["defaultModel"], "old-model");

    // Case B: desktop piEngine = "omp" -> untouched
    let desktop_settings_path = desktop_dir.join("settings.json");
    fs::write(
        &desktop_settings_path,
        json_pretty(&json!({
            "piEngine": "omp",
            "defaultProvider": "omp-sub",
            "defaultModel": "omp-m"
        })),
    )
    .unwrap();
    sync_pi_desktop_settings_with_backup(
        &backups,
        &desktop_settings_path,
        "providerdock",
        "qwen3.8-27b",
    )
    .unwrap();
    let omp_desk: Value =
        serde_json::from_str(&fs::read_to_string(&desktop_settings_path).unwrap()).unwrap();
    assert_eq!(omp_desk["defaultProvider"], "omp-sub");

    // Case C: desktop piEngine = "auto" with null defaults -> untouched
    fs::write(
        &desktop_settings_path,
        json_pretty(&json!({
            "piEngine": "auto",
            "defaultProvider": null,
            "defaultModel": null
        })),
    )
    .unwrap();
    sync_pi_desktop_settings_with_backup(
        &backups,
        &desktop_settings_path,
        "providerdock",
        "qwen3.8-27b",
    )
    .unwrap();
    let auto_null_desk: Value =
        serde_json::from_str(&fs::read_to_string(&desktop_settings_path).unwrap()).unwrap();
    assert!(auto_null_desk["defaultProvider"].is_null());

    // Case D: desktop piEngine = "auto" with non-empty defaults -> synced and backed up
    let fresh_backups = root.join("backups2");
    fs::write(
        &desktop_settings_path,
        json_pretty(&json!({
            "piEngine": "auto",
            "defaultProvider": "old-p",
            "defaultModel": "old-m"
        })),
    )
    .unwrap();
    sync_pi_desktop_settings_with_backup(
        &fresh_backups,
        &desktop_settings_path,
        "providerdock",
        "qwen3.8-27b",
    )
    .unwrap();
    let synced_desk: Value =
        serde_json::from_str(&fs::read_to_string(&desktop_settings_path).unwrap()).unwrap();
    assert_eq!(synced_desk["defaultProvider"], "providerdock");
    assert_eq!(synced_desk["defaultModel"], "qwen3.8-27b");

    // Restore without backups falls back to clearing managed defaults & providerdock
    let empty_backups = root.join("empty_backups");
    fs::write(
        agent_dir.join("settings.json"),
        json_pretty(&json!({
            "theme": "dark",
            "defaultProvider": "providerdock",
            "defaultModel": "qwen3.8-27b"
        })),
    )
    .unwrap();
    fs::write(
        agent_dir.join("models.json"),
        json_pretty(&json!({
            "providers": {
                "funde": { "baseUrl": "https://keep.me/v1", "models": [] },
                "providerdock": { "baseUrl": "http://127.0.0.1:18080/route/pi/v1", "models": [] }
            }
        })),
    )
    .unwrap();
    restore_pi_files_at(&agent_dir, &desktop_dir, &empty_backups).unwrap();
    let desk_after: Value =
        serde_json::from_str(&fs::read_to_string(&desktop_settings_path).unwrap()).unwrap();
    assert!(desk_after["defaultProvider"].is_null());
    assert!(desk_after["defaultModel"].is_null());
    let set_after: Value =
        serde_json::from_str(&fs::read_to_string(agent_dir.join("settings.json")).unwrap())
            .unwrap();
    assert!(set_after.get("defaultProvider").is_none());
    assert!(set_after.get("defaultModel").is_none());
    assert_eq!(set_after["theme"], "dark");
    let models_after: Value =
        serde_json::from_str(&fs::read_to_string(agent_dir.join("models.json")).unwrap())
            .unwrap();
    assert!(models_after["providers"].get("funde").is_some());
    assert!(models_after["providers"].get("providerdock").is_none());

    // Case E: desktop piEngine = "pi" with null defaults -> synced
    fs::write(
        &desktop_settings_path,
        json_pretty(&json!({
            "piEngine": "pi",
            "defaultProvider": null,
            "defaultModel": null
        })),
    )
    .unwrap();
    sync_pi_desktop_settings_with_backup(
        &root.join("backups3"),
        &desktop_settings_path,
        "providerdock",
        "qwen3.8-27b",
    )
    .unwrap();
    let pi_desk: Value =
        serde_json::from_str(&fs::read_to_string(&desktop_settings_path).unwrap()).unwrap();
    assert_eq!(pi_desk["defaultProvider"], "providerdock");
    assert_eq!(pi_desk["defaultModel"], "qwen3.8-27b");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn scan_mcp_prefers_mcp_json_and_falls_back_to_settings() {
    let root = temp_dir("mcp_scan");
    let settings_path = root.join("settings.json");
    fs::write(
        &settings_path,
        json_pretty(&json!({
            "mcpServers": {
                "from-settings": { "command": "npx", "args": ["-y", "demo"] }
            }
        })),
    )
    .unwrap();

    let fallback = scan_mcp_in(&root);
    assert_eq!(fallback.len(), 1);
    assert_eq!(fallback[0]["name"], "from-settings");

    fs::write(
        root.join("mcp.json"),
        json_pretty(&json!({
            "mcpServers": {
                "from-mcp-json": { "url": "https://mcp.example/sse" }
            }
        })),
    )
    .unwrap();
    let preferred = scan_mcp_in(&root);
    assert_eq!(preferred.len(), 1);
    assert_eq!(preferred[0]["name"], "from-mcp-json");

    let _ = fs::remove_dir_all(&root);
}
