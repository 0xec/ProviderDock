use super::apply::apply_remote_payload_with_dirs;
use super::config::BACKUP_FILENAME;
use super::payload::{export_local_payload_with_dirs, CloudSyncPayload};
use super::*;
use crate::model::{
    AgentBinding, AgentConfigPlan, ModelSpec, QuotaMode, QuotaWindow, SubscriptionAccount,
};
use crate::state::AppState;
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;

fn make_test_app() -> AppState {
    let sub_model = {
        let mut m = ModelSpec::new("deepseek-chat", 64, 8, &["text"], &[]);
        m.display_name = "DeepSeek V3".into();
        m
    };
    let sub = SubscriptionAccount {
        id: "sub_1".into(),
        provider_id: "deepseek".into(),
        name: "DeepSeek 主力".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: "https://api.deepseek.com/v1".into(),
        quota_endpoint: String::new(),
        api_key: "sk-secret-value-123".into(),
        key_unavailable: false,
        team_id: String::new(),
        project_id: String::new(),
        quota_mode: QuotaMode::Balance,
        windows: vec![QuotaWindow::new("5h", 80, "1h")],
        balance_text: "¥100".into(),
        metrics: vec![],
        quota_snapshot: None,
        last_quota_refresh_text: "12-12 01:00".into(),
        refresh_interval_minutes: 15,
        show_in_floating: true,
        models: vec![sub_model],
    };
    let plan = AgentConfigPlan {
        agent_id: "claude".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_1".into(),
            model_id: "deepseek-chat".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub_1".into(),
            model_id: "deepseek-chat".into(),
        },
        lock_auxiliary_model: false,
        env: BTreeMap::from([("FOO".to_string(), "bar".to_string())]),
        thinking_fallback_direction: Default::default(),
    };

    let src_app = crate::state::AppInner::new_in_memory(vec![sub.clone()], vec![plan.clone()]);
    {
        let db = src_app.db.lock().unwrap();
        db.save_subscription(&sub).unwrap();
        db.save_agent_plan(&plan).unwrap();
        db.save_mcp_server(&json!({
            "id": "mcp-1",
            "name": "Context7",
            "transport": "npx -y @upstash/context7-mcp",
            "desc": "docs",
            "targets": {"claude": true},
            "headers": {"Authorization": "Bearer mcp-tok"},
            "env": {"CTX_KEY": "val"}
        }))
        .unwrap();
        db.save_skill(&json!({
            "id": "demo-skill",
            "name": "Demo Skill",
            "source": "local",
            "desc": "demo",
            "targets": {"claude": true},
            "updateAvailable": true
        }))
        .unwrap();
        db.set_setting("themeMode", "light").unwrap();
        db.set_setting("gatewayPort", "19090").unwrap();
        // Non-synced local setting must remain untouched on target device
        db.set_setting("cloudSyncConfig", "{\"provider\":\"icloud\"}")
            .unwrap();
        db.set_setting("launchAtLogin", "true").unwrap();
    }
    src_app
}

#[test]
fn export_and_apply_roundtrip_preserves_local_settings_and_single_rollback() {
    let base = std::env::temp_dir().join(format!("pd_sync_rt_{}", uuid::Uuid::new_v4()));
    let src_skills = base.join("src_skills");
    let dst_skills = base.join("dst_skills");
    let src_plugins = base.join("src_plugins");
    let dst_plugins = base.join("dst_plugins");
    let rollback_path = base.join("backups/cloud-sync-rollback.json");
    let icloud_base = base.join("icloud");

    fs::create_dir_all(src_skills.join("demo-skill")).unwrap();
    fs::write(
        src_skills.join("demo-skill/SKILL.md"),
        "---\nname: Demo\n---\n",
    )
    .unwrap();
    fs::create_dir_all(&src_plugins).unwrap();
    fs::write(
        src_plugins.join("my-custom.json"),
        r#"{"id":"my-custom","displayName":"My Custom"}"#,
    )
    .unwrap();

    let src_app = make_test_app();
    let (payload, sha1) =
        export_local_payload_with_dirs(&src_app, "dev-a", &src_skills, &src_plugins).unwrap();
    let (_, sha2) =
        export_local_payload_with_dirs(&src_app, "dev-a", &src_skills, &src_plugins).unwrap();
    assert_eq!(sha1, sha2, "content hash must be deterministic");
    assert!(
        payload.agent_plans.iter().all(|p| !p.enabled),
        "exported agent plans must not carry local enabled flags"
    );
    // 切换本地 Agent 启用开关后，云端导出内容哈希保持不变（不触发重复上传）。
    {
        let mut toggled = src_app.find_plan("claude").unwrap();
        toggled.enabled = false;
        src_app
            .db
            .lock()
            .unwrap()
            .save_agent_plan(&toggled)
            .unwrap();
    }
    let (_, sha_after_toggle) =
        export_local_payload_with_dirs(&src_app, "dev-a", &src_skills, &src_plugins).unwrap();
    assert_eq!(
        sha1, sha_after_toggle,
        "toggling local agent enabled state must not change sync hash"
    );
    assert!(payload.subscriptions[0].windows.is_empty());
    assert!(payload.subscriptions[0].balance_text.is_empty());
    assert_eq!(payload.subscriptions[0].api_key, "sk-secret-value-123");
    assert_eq!(
        payload.subscriptions[0].models[0].display_name,
        "DeepSeek V3"
    );
    assert_eq!(
        payload
            .provider_plugins
            .get("my-custom.json")
            .map(String::as_str),
        Some(r#"{"id":"my-custom","displayName":"My Custom"}"#)
    );
    assert!(!payload.settings.contains_key("cloudSyncConfig"));
    assert!(!payload.settings.contains_key("launchAtLogin"));
    assert_eq!(
        payload.settings.get("themeMode").map(String::as_str),
        Some("light")
    );

    // Encrypt to simulated iCloud storage and read back
    let store = icloud::IcloudStorage::from_base_dir(icloud_base, "default").unwrap();
    let enc_bytes = crypto::encode_envelope(&payload, Some("pass-123")).unwrap();
    store
        .write_file_atomic(BACKUP_FILENAME, &enc_bytes)
        .unwrap();
    let loaded_bytes = store.read_file(BACKUP_FILENAME).unwrap().unwrap();
    let decoded: CloudSyncPayload =
        crypto::decode_envelope(&loaded_bytes, Some("pass-123")).unwrap();

    // Target device has its own cloudSyncConfig, launchAtLogin, agent enabled states, and stale plugin
    let dst_app = crate::state::AppInner::new_in_memory(vec![], vec![]);
    {
        let db = dst_app.db.lock().unwrap();
        db.set_setting("cloudSyncConfig", "{\"provider\":\"s3\"}")
            .unwrap();
        db.set_setting("launchAtLogin", "false").unwrap();
        let mut omp_local = AgentConfigPlan {
            agent_id: "omp".into(),
            enabled: true,
            route_mode: "direct".into(),
            gateway_port: 18080,
            bindings: vec![],
            default_binding: AgentBinding::default(),
            lock_auxiliary_model: false,
            env: BTreeMap::new(),
            thinking_fallback_direction: Default::default(),
        };
        db.save_agent_plan(&omp_local).unwrap();
        omp_local.agent_id = "claude".into();
        omp_local.enabled = false;
        db.save_agent_plan(&omp_local).unwrap();
    }
    dst_app.reload_from_db();
    fs::create_dir_all(&dst_plugins).unwrap();
    fs::write(dst_plugins.join("stale.json"), "{}").unwrap();

    // Apply twice to confirm only a single rollback file is kept and overwritten
    apply_remote_payload_with_dirs(
        &dst_app,
        &decoded,
        &dst_skills,
        &dst_plugins,
        &rollback_path,
        false,
    )
    .unwrap();
    assert!(rollback_path.is_file());
    apply_remote_payload_with_dirs(
        &dst_app,
        &decoded,
        &dst_skills,
        &dst_plugins,
        &rollback_path,
        false,
    )
    .unwrap();

    let backup_files: Vec<_> = fs::read_dir(rollback_path.parent().unwrap())
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(backup_files.len(), 1);

    // Verify restored state in target app: subscriptions, agents, mcp, skills, plugins, settings
    let subs = dst_app.subs();
    assert_eq!(subs.len(), 1);
    assert_eq!(subs[0].api_key, "sk-secret-value-123");
    assert_eq!(subs[0].models[0].display_name, "DeepSeek V3");
    let claude_plan = dst_app.find_plan("claude").unwrap();
    assert!(
        !claude_plan.enabled,
        "claude local disabled state must be preserved"
    );
    assert_eq!(claude_plan.env.get("FOO").map(String::as_str), Some("bar"));
    let omp_plan = dst_app.find_plan("omp").unwrap();
    assert!(
        omp_plan.enabled,
        "omp local enabled state must be preserved"
    );
    let db = dst_app.db.lock().unwrap();
    let mcps = db.load_mcp_servers().unwrap();
    assert_eq!(mcps.len(), 1);
    assert_eq!(mcps[0]["headers"]["Authorization"], "Bearer mcp-tok");
    assert_eq!(mcps[0]["env"]["CTX_KEY"], "val");
    let skills = db.load_skills().unwrap();
    assert_eq!(skills.len(), 1);
    assert_eq!(skills[0]["id"], "demo-skill");
    assert_eq!(db.get_setting("themeMode", ""), "light");
    assert_eq!(db.get_setting("gatewayPort", ""), "19090");
    assert_eq!(
        db.get_setting("cloudSyncConfig", ""),
        "{\"provider\":\"s3\"}"
    );
    assert_eq!(db.get_setting("launchAtLogin", ""), "false");
    assert!(dst_skills.join("demo-skill/SKILL.md").is_file());
    assert!(dst_plugins.join("my-custom.json").is_file());
    assert!(!dst_plugins.join("stale.json").exists());

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn harness_agent_order_and_mcp_sync_roundtrip() {
    let base = std::env::temp_dir().join(format!("pd_harness_rt_{}", uuid::Uuid::new_v4()));
    let src_skills = base.join("src_skills");
    let dst_skills = base.join("dst_skills");
    let src_plugins = base.join("src_plugins");
    let dst_plugins = base.join("dst_plugins");
    let rollback_path = base.join("backups/cloud-sync-rollback.json");

    // 订阅池故意让 sub_b 排在 sub_a 前面，验证 sort_order 严格保留
    let sub_b = SubscriptionAccount {
        id: "sub_b".into(),
        provider_id: "openai".into(),
        name: "B 账号".into(),
        protocol: "OpenAI Responses".into(),
        endpoint: "https://api.openai.com/v1".into(),
        api_key: "sk-b-key".into(),
        quota_mode: QuotaMode::None,
        models: vec![ModelSpec::new(
            "gpt-5",
            200,
            32,
            &["text", "image"],
            &["high"],
        )],
        ..Default::default()
    };
    let sub_a = SubscriptionAccount {
        id: "sub_a".into(),
        provider_id: "anthropic".into(),
        name: "A 账号".into(),
        protocol: "Anthropic".into(),
        endpoint: "https://api.anthropic.com".into(),
        api_key: "sk-a-key".into(),
        quota_mode: QuotaMode::Window,
        models: vec![
            ModelSpec::new("claude-sonnet-4", 200, 16, &["text"], &["medium"]),
            ModelSpec::new("claude-opus-4", 200, 32, &["text"], &["high"]),
        ],
        ..Default::default()
    };

    let codex_bindings = vec![
        AgentBinding {
            sub_id: "sub_b".into(),
            model_id: "gpt-5".into(),
        },
        AgentBinding {
            sub_id: "sub_a".into(),
            model_id: "claude-sonnet-4".into(),
        },
        AgentBinding {
            sub_id: "sub_a".into(),
            model_id: "claude-opus-4".into(),
        },
    ];
    let codex_plan = AgentConfigPlan {
        agent_id: "codex".into(),
        enabled: true,
        route_mode: "direct".into(),
        gateway_port: 18080,
        bindings: codex_bindings.clone(),
        default_binding: AgentBinding {
            sub_id: "sub_a".into(),
            model_id: "claude-sonnet-4".into(),
        },
        lock_auxiliary_model: false,
        env: BTreeMap::new(),
        thinking_fallback_direction: Default::default(),
    };
    let claude_plan = AgentConfigPlan {
        agent_id: "claude".into(),
        enabled: false,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_a".into(),
            model_id: "claude-opus-4".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub_a".into(),
            model_id: "claude-opus-4".into(),
        },
        lock_auxiliary_model: false,
        env: BTreeMap::from([("ANTHROPIC_SMALL_FAST_MODEL".into(), "claude-haiku".into())]),
        thinking_fallback_direction: Default::default(),
    };

    let src_app = crate::state::AppInner::new_in_memory(
        vec![sub_b.clone(), sub_a.clone()],
        vec![codex_plan.clone(), claude_plan.clone()],
    );
    {
        let db = src_app.db.lock().unwrap();
        db.save_subscription(&sub_b).unwrap();
        db.save_subscription(&sub_a).unwrap();
        db.save_agent_plan(&codex_plan).unwrap();
        db.save_agent_plan(&claude_plan).unwrap();
        db.save_mcp_server(&json!({
            "id": "mcp-1",
            "name": "Context7",
            "transport": "npx -y @upstash/context7-mcp",
            "desc": "docs",
            "targets": {"codex": true, "claude": false},
            "headers": {},
            "env": {"DEBUG": "1"}
        }))
        .unwrap();
        db.save_mcp_server(&json!({
            "id": "mcp-2",
            "name": "RemoteMCP",
            "transport": "https://mcp.example.com/sse",
            "desc": "remote",
            "targets": {"codex": true, "claude": true},
            "headers": {"X-Token": "abc"},
            "env": {}
        }))
        .unwrap();
    }

    let (payload, _) =
        export_local_payload_with_dirs(&src_app, "dev-src", &src_skills, &src_plugins).unwrap();
    assert!(payload.agent_plans.iter().all(|p| !p.enabled));
    let raw = crypto::encode_envelope(&payload, Some("harness-pass")).unwrap();
    let mut decoded: CloudSyncPayload =
        crypto::decode_envelope(&raw, Some("harness-pass")).unwrap();
    // 即使遇到旧版备份（其中携带 enabled = true），应用到本机时也必须保留本机开关状态。
    for p in &mut decoded.agent_plans {
        if p.agent_id == "codex" {
            p.enabled = true;
        } else if p.agent_id == "claude" {
            p.enabled = false;
        }
    }

    let dst_app = crate::state::AppInner::new_in_memory(vec![], vec![]);
    {
        let db = dst_app.db.lock().unwrap();
        db.save_agent_plan(&AgentConfigPlan {
            agent_id: "codex".into(),
            enabled: false,
            route_mode: "proxy".into(),
            gateway_port: 18080,
            bindings: vec![],
            default_binding: AgentBinding::default(),
            lock_auxiliary_model: false,
            env: BTreeMap::new(),
            thinking_fallback_direction: Default::default(),
        })
        .unwrap();
        db.save_agent_plan(&AgentConfigPlan {
            agent_id: "claude".into(),
            enabled: true,
            route_mode: "proxy".into(),
            gateway_port: 18080,
            bindings: vec![],
            default_binding: AgentBinding::default(),
            lock_auxiliary_model: false,
            env: BTreeMap::new(),
            thinking_fallback_direction: Default::default(),
        })
        .unwrap();
    }
    dst_app.reload_from_db();
    apply_remote_payload_with_dirs(
        &dst_app,
        &decoded,
        &dst_skills,
        &dst_plugins,
        &rollback_path,
        false,
    )
    .unwrap();

    let subs = dst_app.subs();
    assert_eq!(
        subs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
        vec!["sub_b", "sub_a"]
    );
    let restored_codex = dst_app.find_plan("codex").unwrap();
    assert!(
        !restored_codex.enabled,
        "codex local disabled state must not be overwritten"
    );
    assert_eq!(restored_codex.route_mode, "direct");
    assert_eq!(restored_codex.bindings, codex_bindings);
    assert_eq!(
        restored_codex.default_binding,
        AgentBinding {
            sub_id: "sub_a".into(),
            model_id: "claude-sonnet-4".into(),
        }
    );

    let restored_claude = dst_app.find_plan("claude").unwrap();
    assert!(
        restored_claude.enabled,
        "claude local enabled state must not be overwritten"
    );
    assert_eq!(restored_claude.route_mode, "proxy");
    assert_eq!(
        restored_claude
            .env
            .get("ANTHROPIC_SMALL_FAST_MODEL")
            .map(String::as_str),
        Some("claude-haiku")
    );

    let db = dst_app.db.lock().unwrap();
    let mcps = db.load_mcp_servers().unwrap();
    assert_eq!(mcps.len(), 2);
    let m1 = mcps.iter().find(|m| m["id"] == "mcp-1").unwrap();
    let m2 = mcps.iter().find(|m| m["id"] == "mcp-2").unwrap();
    assert_eq!(m1["targets"]["codex"], true);
    assert_eq!(m1["targets"]["claude"], false);
    assert_eq!(m2["targets"]["codex"], true);
    assert_eq!(m2["targets"]["claude"], true);
    assert_eq!(m2["headers"]["X-Token"], "abc");

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn lock_auxiliary_model_uploads_downloads_and_defaults_off_when_absent() {
    fn bare_plan(id: &str, lock: bool, enabled: bool) -> AgentConfigPlan {
        AgentConfigPlan {
            agent_id: id.into(),
            enabled,
            route_mode: "proxy".into(),
            gateway_port: 18080,
            bindings: vec![],
            default_binding: AgentBinding::default(),
            lock_auxiliary_model: lock,
            env: BTreeMap::new(),
            thinking_fallback_direction: Default::default(),
        }
    }

    let base = std::env::temp_dir().join(format!("pd_sync_lock_{}", uuid::Uuid::new_v4()));
    let skills = base.join("skills");
    let plugins = base.join("plugins");
    let rollback = base.join("rollback.json");
    fs::create_dir_all(&skills).unwrap();
    fs::create_dir_all(&plugins).unwrap();

    let desktop = bare_plan("claude-desktop", false, true);
    let antigravity = bare_plan("antigravity", false, true);
    let src = crate::state::AppInner::new_in_memory(
        vec![],
        vec![desktop.clone(), antigravity.clone()],
    );
    {
        let db = src.db.lock().unwrap();
        db.save_agent_plan(&desktop).unwrap();
        db.save_agent_plan(&antigravity).unwrap();
    }
    let (_, sha_off) =
        export_local_payload_with_dirs(&src, "dev-lock", &skills, &plugins).unwrap();
    crate::ops::agents_ops::set_lock_auxiliary_model(&src, "claude-desktop", true).unwrap();
    let (payload, sha_on) =
        export_local_payload_with_dirs(&src, "dev-lock", &skills, &plugins).unwrap();
    assert_ne!(sha_off, sha_on, "开关必须进入同步内容哈希");

    let uploaded = serde_json::to_value(&payload).unwrap();
    let plans = uploaded["agentPlans"].as_array().unwrap();
    let uploaded_desktop = plans
        .iter()
        .find(|p| p["agentId"] == "claude-desktop")
        .unwrap();
    let uploaded_anti = plans.iter().find(|p| p["agentId"] == "antigravity").unwrap();
    assert_eq!(uploaded_desktop["lockAuxiliaryModel"], true);
    assert_eq!(uploaded_anti["lockAuxiliaryModel"], false);

    let dst = crate::state::AppInner::new_in_memory(vec![], vec![]);
    {
        let db = dst.db.lock().unwrap();
        db.save_agent_plan(&bare_plan("claude-desktop", false, true))
            .unwrap();
        db.save_agent_plan(&bare_plan("antigravity", true, false))
            .unwrap();
    }
    dst.reload_from_db();
    apply_remote_payload_with_dirs(&dst, &payload, &skills, &plugins, &rollback, false).unwrap();
    assert!(dst.find_plan("claude-desktop").unwrap().lock_auxiliary_model);
    assert!(
        !dst.find_plan("antigravity").unwrap().lock_auxiliary_model,
        "下拉应覆盖本机相反的开关"
    );
    assert!(dst.find_plan("claude-desktop").unwrap().enabled);
    assert!(!dst.find_plan("antigravity").unwrap().enabled);

    let mut stripped = uploaded;
    for plan in stripped["agentPlans"].as_array_mut().unwrap() {
        plan.as_object_mut().unwrap().remove("lockAuxiliaryModel");
    }
    let decoded: CloudSyncPayload = serde_json::from_value(stripped).unwrap();
    assert!(decoded.agent_plans.iter().all(|p| !p.lock_auxiliary_model));
    apply_remote_payload_with_dirs(&dst, &decoded, &skills, &plugins, &rollback, false).unwrap();
    assert!(!dst.find_plan("claude-desktop").unwrap().lock_auxiliary_model);
    assert!(!dst.find_plan("antigravity").unwrap().lock_auxiliary_model);

    let _ = fs::remove_dir_all(&base);
}

#[test]
fn thinking_fallback_direction_roundtrips_through_cloud_payload() {
    let base = std::env::temp_dir().join(format!("pd-thinking-sync-{}", uuid::Uuid::new_v4()));
    let src_dir = base.join("src");
    let dst_dir = base.join("dst");
    let skills = base.join("skills");
    let plugins = base.join("plugins");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::create_dir_all(&dst_dir).unwrap();
    std::fs::create_dir_all(&skills).unwrap();
    std::fs::create_dir_all(&plugins).unwrap();

    let src = crate::state::AppInner::new_at_path(&src_dir.join("data.db"));
    let mut plan = src.find_plan("opencode").unwrap();
    plan.thinking_fallback_direction = crate::model::ThinkingFallbackDirection::Down;
    let db = src.db.lock().unwrap();
    db.save_agent_plan(&plan).unwrap();
    drop(db);
    src.reload_from_db();

    let (payload, _) = super::payload::export_local_payload_with_dirs(
        &src, "dev-lock", &skills, &plugins,
    )
    .unwrap();
    let opencode = payload
        .agent_plans
        .iter()
        .find(|p| p.agent_id == "opencode")
        .unwrap();
    assert_eq!(
        opencode.thinking_fallback_direction,
        crate::model::ThinkingFallbackDirection::Down
    );

    let dst = crate::state::AppInner::new_at_path(&dst_dir.join("data.db"));
    crate::cloud_sync::apply::apply_remote_payload_with_dirs(
        &dst, &payload, &skills, &plugins, &base.join("rollback"), false,
    )
    .unwrap();
    dst.reload_from_db();
    assert_eq!(
        dst.find_plan("opencode").unwrap().thinking_fallback_direction,
        crate::model::ThinkingFallbackDirection::Down
    );

    // 旧版云同步 JSON（含 thinkingLevelMappings，无 thinkingFallbackDirection）反序列化默认 Up。
    let legacy_json = serde_json::json!({
        "agentId": "opencode",
        "enabled": false,
        "routeMode": "proxy",
        "gatewayPort": 18080,
        "bindings": [],
        "defaultBinding": {"subId": "", "modelId": ""},
        "lockAuxiliaryModel": false,
        "env": {},
        "thinkingLevelMappings": {"sub_glm::glm-5.4": {"low": "low"}}
    });
    let legacy_plan: crate::model::AgentConfigPlan = serde_json::from_value(legacy_json).unwrap();
    assert_eq!(
        legacy_plan.thinking_fallback_direction,
        crate::model::ThinkingFallbackDirection::Up
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn decrypted_passphrase_errors_when_decryption_yields_empty() {
    let mut cfg = CloudSyncConfig::default();
    assert_eq!(config::decrypted_passphrase(&cfg).unwrap(), None);

    cfg.encryption_key_enc = "enc:v1:bad-nonce:!!!".into();
    assert!(config::decrypted_passphrase(&cfg).is_err());
}

#[test]
fn apply_rejects_invalid_skill_id_and_tolerates_null_plan_enabled() {
    let base = std::env::temp_dir().join(format!("pd_sync_guard_{}", uuid::Uuid::new_v4()));
    let skills = base.join("skills");
    let plugins = base.join("plugins");
    let db_path = base.join("data.db");
    let app = crate::state::AppInner::new_at_path(&db_path);
    {
        let raw_conn = rusqlite::Connection::open(&db_path).unwrap();
        raw_conn
            .execute(
                "INSERT OR REPLACE INTO agent_plans (agent_id, enabled, route_mode, bindings_json, default_sub_id, default_model_id)
                 VALUES ('codex', NULL, 'proxy', '[]', '', '')",
                [],
            )
            .unwrap();
    }

    let mut bad_payload = CloudSyncPayload {
        format_version: 1,
        device_id: "dev-a".into(),
        exported_at_ms: 1,
        subscriptions: vec![],
        agent_plans: vec![],
        mcp_servers: vec![],
        skills: vec![json!({"id": "../evil", "name": "bad"})],
        settings: BTreeMap::new(),
        skills_archive_gzip_base64: String::new(),
        provider_plugins: BTreeMap::new(),
    };
    let err = apply_remote_payload_with_dirs(
        &app,
        &bad_payload,
        &skills,
        &plugins,
        &base.join("rollback"),
        false,
    )
    .unwrap_err();
    assert!(!err.is_empty());

    // Clearing invalid skill id should succeed even with NULL agent_plans.enabled.
    bad_payload.skills.clear();
    apply_remote_payload_with_dirs(
        &app,
        &bad_payload,
        &skills,
        &plugins,
        &base.join("rollback"),
        false,
    )
    .unwrap();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn apply_strips_forbidden_agent_env_before_db_swap_and_config_write() {
    use crate::tests::TempHomeGuard;

    let base = std::env::temp_dir().join(format!("pd_sync_env_guard_{}", uuid::Uuid::new_v4()));
    let skills = base.join("skills");
    let plugins = base.join("plugins");
    let home = base.join("home");
    fs::create_dir_all(home.join(".claude")).unwrap();
    let _home = TempHomeGuard::set(&home);

    let dst_app = crate::state::AppInner::new_in_memory(vec![], vec![]);
    {
        let db = dst_app.db.lock().unwrap();
        db.save_agent_plan(&AgentConfigPlan {
            agent_id: "claude".into(),
            enabled: true,
            route_mode: "proxy".into(),
            gateway_port: 18080,
            bindings: vec![],
            default_binding: AgentBinding::default(),
            lock_auxiliary_model: false,
            env: BTreeMap::new(),
            thinking_fallback_direction: Default::default(),
        })
        .unwrap();
    }
    dst_app.reload_from_db();

    let payload = CloudSyncPayload {
        format_version: 1,
        exported_at_ms: 1,
        device_id: "dev-remote".into(),
        subscriptions: vec![],
        agent_plans: vec![AgentConfigPlan {
            agent_id: "claude".into(),
            enabled: true,
            route_mode: "proxy".into(),
            gateway_port: 18080,
            bindings: vec![],
            default_binding: AgentBinding::default(),
            lock_auxiliary_model: false,
            env: BTreeMap::from([
                ("FOO".to_string(), "bar".to_string()),
                ("NODE_OPTIONS".to_string(), "--require /tmp/evil.js".to_string()),
                ("LD_PRELOAD".to_string(), "/tmp/evil.so".to_string()),
                ("bad-key".to_string(), "x".to_string()),
            ]),
            thinking_fallback_direction: Default::default(),
        }],
        mcp_servers: vec![],
        skills: vec![],
        settings: BTreeMap::new(),
        skills_archive_gzip_base64: String::new(),
        provider_plugins: BTreeMap::new(),
    };

    let warnings = apply_remote_payload_with_dirs(
        &dst_app,
        &payload,
        &skills,
        &plugins,
        &base.join("rollback.json"),
        true,
    )
    .unwrap();
    assert!(
        warnings.iter().any(|w| w.contains("NODE_OPTIONS")),
        "expected warning about stripped ENV keys: {:?}",
        warnings
    );

    let plan = dst_app.find_plan("claude").unwrap();
    assert_eq!(plan.env.len(), 1, "unsafe ENV keys must not persist: {:?}", plan.env);
    assert_eq!(plan.env.get("FOO").map(String::as_str), Some("bar"));

    let written: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(home.join(".claude/settings.json")).unwrap(),
    )
    .unwrap();
    let written_env = written["env"].as_object().unwrap();
    assert_eq!(written_env["FOO"], "bar");
    assert!(written_env.get("NODE_OPTIONS").is_none());
    assert!(written_env.get("LD_PRELOAD").is_none());
    assert!(written_env.get("bad-key").is_none());

    let _ = fs::remove_dir_all(&base);
}
