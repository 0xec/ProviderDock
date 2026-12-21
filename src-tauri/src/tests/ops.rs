use crate::model::*;
use crate::agents;
use serde_json::{json, Value};
use super::TempHomeGuard;

#[test]
fn model_edits_refresh_only_enabled_agent_configs() {
    let plan = |agent_id: &str, enabled: bool| AgentConfigPlan {
        agent_id: agent_id.into(),
        enabled,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![],
        default_binding: AgentBinding::default(),
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(
        vec![],
        vec![plan("fake-enabled", true), plan("fake-disabled", false)],
    );

    let errors = crate::ops::common::refresh_enabled_agent_configs(&app);

    // Unknown ids make setup fail, which surfaces exactly the plans that were attempted.
    assert_eq!(
        errors.len(),
        1,
        "only enabled agents are refreshed: {:?}",
        errors
    );
    assert!(
        errors[0].starts_with("fake-enabled:"),
        "unexpected error: {:?}",
        errors
    );
}

#[test]
fn agent_env_is_persisted_and_normalized() {
    let mut plan = AgentConfigPlan {
        agent_id: "claude".into(),
        enabled: false,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![],
        default_binding: AgentBinding::default(),
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    plan.env.insert("FOO".into(), "bar".into());
    let db = crate::storage::Db::open_in_memory().unwrap();
    db.save_agent_plan(&plan).unwrap();
    let loaded = db.load_agent_plans().unwrap();
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].env.get("FOO").map(String::as_str), Some("bar"));

    let app = crate::state::AppInner::new_in_memory(vec![], vec![plan]);
    let mut env = std::collections::BTreeMap::new();
    env.insert("  API_MODE  ".into(), "strict".into());
    env.insert("EMPTY_VALUE".into(), String::new());
    crate::ops::agents_ops::save_agent_env(&app, "claude", env).unwrap();
    let saved = app.find_plan("claude").unwrap();
    assert_eq!(
        saved.env.get("API_MODE").map(String::as_str),
        Some("strict")
    );
    assert_eq!(saved.env.get("EMPTY_VALUE").map(String::as_str), Some(""));
    assert!(!saved.env.contains_key("FOO"));

    let mut duplicate = std::collections::BTreeMap::new();
    duplicate.insert("FOO".into(), "a".into());
    duplicate.insert(" FOO ".into(), "b".into());
    assert!(crate::ops::agents_ops::save_agent_env(&app, "claude", duplicate).is_err());
    assert!(crate::ops::agents_ops::save_agent_env(&app, "codex", Default::default()).is_err());

    // Snapshot masks env values; sending the placeholder back preserves the stored secret.
    let model = crate::snapshot::agents_model(&app);
    let claude = model.iter().find(|a| a["id"] == "claude").unwrap();
    assert_eq!(
        claude["env"]["API_MODE"],
        json!(crate::util::MASKED_SECRET_VALUE)
    );
    let mut roundtrip = std::collections::BTreeMap::new();
    roundtrip.insert("API_MODE".into(), crate::util::MASKED_SECRET_VALUE.into());
    roundtrip.insert("NEW_KEY".into(), "fresh".into());
    crate::ops::agents_ops::save_agent_env(&app, "claude", roundtrip).unwrap();
    let saved = app.find_plan("claude").unwrap();
    assert_eq!(
        saved.env.get("API_MODE").map(String::as_str),
        Some("strict")
    );
    assert_eq!(saved.env.get("NEW_KEY").map(String::as_str), Some("fresh"));
}

#[test]
fn mcp_masked_secrets_roundtrip_preserves_stored_values() {
    let app = crate::state::AppInner::new_in_memory(vec![], vec![]);
    let mut headers = std::collections::HashMap::new();
    headers.insert("Authorization".to_string(), "Bearer secret".to_string());
    let msg = crate::ops::mcp::save_mcp_server(
        &app,
        "",
        "remote",
        "https://mcp.example.com/mcp",
        "",
        Some(&headers),
        None,
    );
    assert!(msg.starts_with('✓'), "msg={}", msg);
    let list = crate::ops::mcp::mcp_servers(&app);
    let masked = &list[0]["headers"]["Authorization"];
    assert_eq!(masked, &json!(crate::util::MASKED_SECRET_VALUE));
    let id = list[0]["id"].as_str().unwrap().to_string();
    let mut roundtrip = std::collections::HashMap::new();
    roundtrip.insert(
        "Authorization".to_string(),
        crate::util::MASKED_SECRET_VALUE.to_string(),
    );
    let msg = crate::ops::mcp::save_mcp_server(
        &app,
        &id,
        "remote",
        "https://mcp.example.com/mcp",
        "",
        Some(&roundtrip),
        None,
    );
    assert!(msg.starts_with('✓'), "msg={}", msg);
    let raw = crate::ops::mcp::mcp_list(&app);
    assert_eq!(raw[0]["headers"]["Authorization"], json!("Bearer secret"));
}


#[test]
fn disabled_agent_allows_model_binding_edits_without_writing_config() {
    let dir = std::env::temp_dir().join(format!("providerdock-disabled-models-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let sub = SubscriptionAccount {
        id: "sub-1".into(),
        provider_id: "deepseek".into(),
        name: "DeepSeek".into(),
        endpoint: "https://api.deepseek.com/v1".into(),
        api_key: "sk-test".into(),
        models: vec![
            ModelSpec::new("deepseek-chat", 128, 8, &["text"], &[]),
            ModelSpec::new("deepseek-reasoner", 128, 16, &["text"], &["high"]),
        ],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "opencode".into(),
        enabled: false,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![],
        default_binding: AgentBinding::default(),
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);
    let cfg_path = dir.join(".config/opencode/opencode.json");

    // 1. 未启用态单选添加模型：入库且不写磁盘配置文件
    let msg = crate::ops::agents_ops::toggle_model_binding(&app, "opencode", "sub-1", "deepseek-chat")
        .unwrap();
    assert!(msg.contains("启用 Agent 后写入配置"), "msg={}", msg);
    assert!(!cfg_path.exists());
    let p = app.find_plan("opencode").unwrap();
    assert_eq!(p.bindings.len(), 1);
    assert_eq!(p.default_binding.model_id, "deepseek-chat");

    // 2. 未启用态全选订阅模型
    let msg_all = crate::ops::agents_ops::toggle_all_models_for_sub(&app, "opencode", "sub-1").unwrap();
    assert!(msg_all.contains("启用 Agent 后写入配置"), "msg={}", msg_all);
    assert!(!cfg_path.exists());
    assert_eq!(app.find_plan("opencode").unwrap().bindings.len(), 2);

    // 3. 未启用态调整模型顺序
    let msg_move = crate::ops::agents_ops::move_model_binding(&app, "opencode", 0, 1).unwrap();
    assert!(msg_move.contains("启用 Agent 后写入配置"), "msg={}", msg_move);
    assert_eq!(
        app.find_plan("opencode").unwrap().bindings[0].model_id,
        "deepseek-reasoner"
    );

    // 4. 未启用态设置默认主模型
    let msg_def =
        crate::ops::agents_ops::set_default_model(&app, "opencode", "sub-1", "deepseek-reasoner")
            .unwrap();
    assert!(msg_def.contains("启用 Agent 后写入配置"), "msg={}", msg_def);
    assert_eq!(
        app.find_plan("opencode").unwrap().default_binding.model_id,
        "deepseek-reasoner"
    );

    // 5. 未启用态移除单个模型，并核实持久化到 DB
    let msg_rm =
        crate::ops::agents_ops::toggle_model_binding(&app, "opencode", "sub-1", "deepseek-chat")
            .unwrap();
    assert!(msg_rm.contains("启用 Agent 后生效"), "msg={}", msg_rm);
    assert!(!cfg_path.exists());
    let persisted = app.db.lock().unwrap().load_agent_plans().unwrap();
    let opencode_db = persisted.iter().find(|x| x.agent_id == "opencode").unwrap();
    assert_eq!(opencode_db.bindings.len(), 1);
    assert_eq!(opencode_db.bindings[0].model_id, "deepseek-reasoner");
    assert_eq!(opencode_db.default_binding.model_id, "deepseek-reasoner");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mcp_selection_syncs_even_when_agent_disabled() {
    let dir = std::env::temp_dir().join(format!("providerdock-disabled-mcp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let sub = SubscriptionAccount {
        id: "sub-1".into(),
        provider_id: "deepseek".into(),
        name: "DeepSeek".into(),
        endpoint: "https://api.deepseek.com/v1".into(),
        api_key: "sk-test".into(),
        models: vec![ModelSpec::new("deepseek-chat", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "opencode".into(),
        enabled: false,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub-1".into(),
            model_id: "deepseek-chat".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub-1".into(),
            model_id: "deepseek-chat".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);
    {
        let db = app.db.lock().unwrap();
        db.save_mcp_server(&json!({
            "id": "mcp-1",
            "name": "context7",
            "transport": "npx -y @upstash/context7-mcp",
            "desc": "docs",
            "targets": {},
            "headers": {}
        }))
        .unwrap();
    }

    let cfg_path = dir.join(".config/opencode/opencode.json");

    // 1. 未启用态勾选 MCP：MCP 独立于代理开关，应立即写入磁盘配置
    let mcp_msg = crate::ops::mcp::toggle_mcp_target(&app, "mcp-1", "opencode");
    assert!(mcp_msg.contains("已启用 MCP"), "msg={}", mcp_msg);
    let raw = std::fs::read_to_string(&cfg_path).unwrap();
    let cfg: Value = serde_json::from_str(&raw).unwrap();
    assert!(cfg["mcp"]["servers"]["context7"].is_object(), "cfg={}", raw);

    // 2. 启用 Agent：写入模型配置，且保留已勾选的 MCP
    let en_msg = crate::ops::agents_ops::toggle_agent_enabled(&app, "opencode").unwrap();
    assert!(en_msg.contains("已启用"), "msg={}", en_msg);
    let raw = std::fs::read_to_string(&cfg_path).unwrap();
    let cfg: Value = serde_json::from_str(&raw).unwrap();
    assert!(cfg["mcp"]["servers"]["context7"].is_object(), "cfg={}", raw);
    assert!(cfg["providers"].is_object(), "cfg={}", raw);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn disabled_agent_route_mode_persists_and_applies_on_enable() {
    let dir = std::env::temp_dir().join(format!("providerdock-disabled-route-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let sub = SubscriptionAccount {
        id: "sub-1".into(),
        provider_id: "deepseek".into(),
        name: "DeepSeek".into(),
        endpoint: "https://api.deepseek.com/v1".into(),
        api_key: "sk-direct-secret".into(),
        models: vec![ModelSpec::new("deepseek-chat", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "opencode".into(),
        enabled: false,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub-1".into(),
            model_id: "deepseek-chat".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub-1".into(),
            model_id: "deepseek-chat".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);
    let cfg_path = dir.join(".config/opencode/opencode.json");

    // 1. 未启用态切换为直写配置：只落库，不写磁盘
    let msg = crate::ops::agents_ops::set_agent_route_mode(&app, "opencode", "direct").unwrap();
    assert!(msg.contains("启用 Agent 后写入配置"), "msg={}", msg);
    assert!(!cfg_path.exists());
    assert_eq!(app.find_plan("opencode").unwrap().route_mode, "direct");
    let persisted = app.db.lock().unwrap().load_agent_plans().unwrap();
    assert_eq!(
        persisted.iter().find(|x| x.agent_id == "opencode").unwrap().route_mode,
        "direct"
    );

    // 2. 启用后直接按直写配置写入真实上游端点（而非 127.0.0.1 网关）
    let en_msg = crate::ops::agents_ops::toggle_agent_enabled(&app, "opencode").unwrap();
    assert!(en_msg.contains("已启用"), "msg={}", en_msg);
    let raw = std::fs::read_to_string(&cfg_path).unwrap();
    assert!(raw.contains("https://api.deepseek.com"), "raw={}", raw);
    assert!(!raw.contains("127.0.0.1:18080"), "raw={}", raw);

    let _ = std::fs::remove_dir_all(&dir);
}


#[test]
fn ops_reset_agent_to_default_disables_plan_and_reads_current_file() {
    let dir = std::env::temp_dir().join(format!("providerdock-ops-reset-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let sub = SubscriptionAccount {
        id: "sub-1".into(),
        provider_id: "deepseek".into(),
        name: "DeepSeek".into(),
        endpoint: "https://api.deepseek.com/v1".into(),
        api_key: "sk-secret".into(),
        models: vec![ModelSpec::new("deepseek-chat", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "opencode".into(),
        enabled: false,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub-1".into(),
            model_id: "deepseek-chat".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub-1".into(),
            model_id: "deepseek-chat".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    // 未创建文件时读取当前配置应返回 exists=false
    let before_view = crate::ops::agents_ops::read_agent_config_file("opencode").unwrap();
    assert!(!before_view.exists);
    assert!(before_view.content.is_empty());

    // 启用后文件落地，read_agent_config_file 读到完整托管内容
    crate::ops::agents_ops::toggle_agent_enabled(&app, "opencode").unwrap();
    let enabled_view = crate::ops::agents_ops::read_agent_config_file("opencode").unwrap();
    assert!(enabled_view.exists);
    assert!(enabled_view.content.contains("providerdock"));

    // 重置为官方默认：文件恢复为官方 schema、自动停用托管、保留预选模型绑定
    let msg = crate::ops::agents_ops::reset_agent_to_default(&app, "opencode").unwrap();
    assert!(msg.contains("已重置 OpenCode"), "msg={}", msg);
    let after_plan = app.find_plan("opencode").unwrap();
    assert!(!after_plan.enabled);
    assert_eq!(after_plan.route_mode, "proxy");
    assert_eq!(after_plan.bindings.len(), 1);

    let reset_view = crate::ops::agents_ops::read_agent_config_file("opencode").unwrap();
    assert!(reset_view.exists);
    let reset_val: Value = serde_json::from_str(&reset_view.content).unwrap();
    assert_eq!(reset_val, json!({ "$schema": "https://opencode.ai/config.json" }));

    let persisted = app.db.lock().unwrap().load_agent_plans().unwrap();
    assert!(
        !persisted.iter().find(|p| p.agent_id == "opencode").unwrap().enabled,
        "数据库中的 enabled 状态也应持久化为 false"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn preview_agent_config_matches_written_file_with_mcp() {
    let dir = std::env::temp_dir().join(format!("providerdock-preview-exact-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let mut deepseek = ModelSpec::new("deepseek-chat", 128, 8, &["text"], &[]);
    deepseek.display_name = "DeepSeek Chat".into();
    let mut gpt5 = ModelSpec::new("gpt-5", 400, 128, &["text", "image"], &["low", "medium", "high"]);
    gpt5.display_name = "GPT-5".into();

    let sub_chat = SubscriptionAccount {
        id: "sub-chat".into(),
        provider_id: "deepseek".into(),
        name: "DeepSeek".into(),
        endpoint: "https://api.deepseek.com/v1".into(),
        api_key: "sk-chat".into(),
        models: vec![deepseek],
        ..Default::default()
    };
    let sub_codex = SubscriptionAccount {
        id: "sub-codex".into(),
        provider_id: "openai".into(),
        name: "OpenAI".into(),
        endpoint: "https://api.openai.com/v1".into(),
        api_key: "sk-codex".into(),
        models: vec![gpt5],
        ..Default::default()
    };

    let oc_plan = AgentConfigPlan {
        agent_id: "opencode".into(),
        enabled: false,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub-chat".into(),
            model_id: "deepseek-chat".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub-chat".into(),
            model_id: "deepseek-chat".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let codex_plan = AgentConfigPlan {
        agent_id: "codex".into(),
        enabled: false,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub-codex".into(),
            model_id: "gpt-5".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub-codex".into(),
            model_id: "gpt-5".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };

    let app = crate::state::AppInner::new_in_memory(
        vec![sub_chat, sub_codex],
        vec![oc_plan, codex_plan],
    );
    {
        let db = app.db.lock().unwrap();
        db.save_mcp_server(&json!({
            "id": "mcp-1",
            "name": "context7",
            "transport": "npx -y @upstash/context7-mcp",
            "desc": "docs",
            "targets": { "opencode": true, "codex": true },
            "headers": {}
        }))
        .unwrap();
    }

    // OpenCode：未启用时预览必须与启用后写入 ~/.config/opencode/opencode.json 完全一致
    let oc_preview_before = crate::ops::agents_ops::preview_agent_config(&app, "opencode");
    let oc_preview_json: Value = serde_json::from_str(&oc_preview_before).unwrap();
    assert!(oc_preview_json["mcp"]["servers"]["context7"].is_object());
    crate::ops::agents_ops::toggle_agent_enabled(&app, "opencode").unwrap();
    let oc_disk = std::fs::read_to_string(dir.join(".config/opencode/opencode.json")).unwrap();
    assert_eq!(oc_preview_before, oc_disk);
    assert_eq!(
        crate::ops::agents_ops::preview_agent_config(&app, "opencode"),
        oc_disk
    );

    // Codex：未启用时预览必须包含 [mcp_servers.context7] 且与启用后写入 ~/.codex/config.toml 完全一致
    let codex_preview_before = crate::ops::agents_ops::preview_agent_config(&app, "codex");
    assert!(
        codex_preview_before.contains("[mcp_servers.context7]"),
        "codex preview missing mcp:\n{}",
        codex_preview_before
    );
    crate::ops::agents_ops::toggle_agent_enabled(&app, "codex").unwrap();
    let codex_disk = std::fs::read_to_string(dir.join(".codex/config.toml")).unwrap();
    assert_eq!(codex_preview_before, codex_disk);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn claude_desktop_no_remote_mcp_skips_bridge_and_path_refresh() {
    let dir = std::env::temp_dir().join(format!("providerdock-cd-no-remote-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let app = crate::state::AppInner::new_in_memory(vec![], vec![]);
    {
        let db = app.db.lock().unwrap();
        // Local-only MCP enabled for claude-desktop
        db.save_mcp_server(&json!({
            "id": "mcp-local",
            "name": "local-only",
            "transport": "npx -y @upstash/context7-mcp",
            "desc": "local",
            "targets": { "claude-desktop": true },
            "headers": {},
            "env": {}
        }))
        .unwrap();
        // Remote MCP enabled only for another agent, not claude-desktop
        db.save_mcp_server(&json!({
            "id": "mcp-other",
            "name": "remote-other",
            "transport": "https://mcp.example.com/mcp",
            "desc": "other",
            "targets": { "claude": true },
            "headers": {},
            "env": {}
        }))
        .unwrap();
    }

    // Even if target does not exist or contains invalid JSON, pre-gate must skip all config IO
    let missing_target = dir.join("missing_claude_desktop_config.json");
    let exe = dir.join("ProviderDock");
    let refreshed_missing =
        crate::ops::mcp::refresh_claude_desktop_bridge_at(&app, &missing_target, &exe).unwrap();
    assert!(!refreshed_missing);
    assert!(!missing_target.exists());

    let corrupt_target = dir.join("corrupt_claude_desktop_config.json");
    std::fs::write(&corrupt_target, "{ not valid json").unwrap();
    let refreshed_corrupt =
        crate::ops::mcp::refresh_claude_desktop_bridge_at(&app, &corrupt_target, &exe).unwrap();
    assert!(!refreshed_corrupt);
    assert_eq!(
        std::fs::read_to_string(&corrupt_target).unwrap(),
        "{ not valid json"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn claude_desktop_path_refresh_handles_alias_and_version() {
    let dir = std::env::temp_dir().join(format!("providerdock-cd-refresh-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let real_bin_dir = dir.join("real_bin");
    std::fs::create_dir_all(&real_bin_dir).unwrap();
    let real_exe = real_bin_dir.join("ProviderDock");
    std::fs::write(&real_exe, b"bin").unwrap();

    let cfg = dir.join("claude_desktop_config.json");
    let app = crate::state::AppInner::new_in_memory(vec![], vec![]);
    {
        let db = app.db.lock().unwrap();
        db.save_mcp_server(&json!({
            "id": "mcp-tavily",
            "name": "tavily",
            "transport": "https://mcp.tavily.com/mcp/",
            "desc": "tavily",
            "targets": { "claude-desktop": true },
            "headers": { "Authorization": "Bearer tvly-xyz" },
            "env": {}
        }))
        .unwrap();
    }

    let servers = crate::ops::mcp::enabled_mcp_for(&app, "claude-desktop");
    crate::agents::config_io::merge_json_mcp_and_write_preserving(
        "claude-desktop",
        &cfg.to_string_lossy(),
        "mcpServers",
        &servers,
        crate::agents::config_io::JsonMcpFormat::ClaudeDesktopStdio,
        Some(&real_exe),
    )
    .unwrap();

    // 1. Same canonical path (including symlink alias on Unix) must NOT rewrite
    #[cfg(unix)]
    let alias_exe = {
        let link_exe = dir.join("ProviderDock-link");
        std::os::unix::fs::symlink(&real_exe, &link_exe).unwrap();
        link_exe
    };
    #[cfg(not(unix))]
    let alias_exe = real_exe.clone();

    let before_text = std::fs::read_to_string(&cfg).unwrap();
    assert!(!crate::ops::mcp::refresh_claude_desktop_bridge_at(&app, &cfg, &alias_exe).unwrap());
    assert_eq!(std::fs::read_to_string(&cfg).unwrap(), before_text);

    // 2. Moved executable path triggers rewrite to new exe path
    let moved_exe = dir.join("MovedApp").join("ProviderDock");
    std::fs::create_dir_all(moved_exe.parent().unwrap()).unwrap();
    std::fs::write(&moved_exe, b"bin2").unwrap();
    assert!(crate::ops::mcp::refresh_claude_desktop_bridge_at(&app, &cfg, &moved_exe).unwrap());
    let updated: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
    assert_eq!(
        updated["mcpServers"]["tavily"]["command"],
        json!(moved_exe.to_string_lossy().to_string())
    );

    // 3. Stale bridge version triggers rewrite back to current bridge version (1)
    let mut stale = updated.clone();
    stale["mcpServers"]["tavily"]["args"][2] = json!("99");
    std::fs::write(&cfg, serde_json::to_string_pretty(&stale).unwrap()).unwrap();
    assert!(crate::ops::mcp::refresh_claude_desktop_bridge_at(&app, &cfg, &moved_exe).unwrap());
    let healed: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
    assert_eq!(healed["mcpServers"]["tavily"]["args"][2], json!("1"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn scan_mcp_populates_and_backfills_remote_headers() {
    let dir = std::env::temp_dir().join(format!("providerdock-scan-hdrs-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let claude_cfg = dir.join(".claude.json");
    std::fs::write(
        &claude_cfg,
        json!({
            "mcpServers": {
                "existing-empty": {
                    "type": "http",
                    "url": "https://a.example.com/mcp",
                    "headers": { "Authorization": "Bearer backfilled" }
                },
                "brand-new": {
                    "type": "http",
                    "url": "https://b.example.com/mcp",
                    "headers": { "X-Key": "new-secret" }
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    let app = crate::state::AppInner::new_in_memory(vec![], vec![]);
    {
        let db = app.db.lock().unwrap();
        db.save_mcp_server(&json!({
            "id": "mcp-existing",
            "name": "existing-empty",
            "transport": "https://a.example.com/mcp",
            "desc": "",
            "targets": {},
            "headers": {},
            "env": {}
        }))
        .unwrap();
    }

    let msg = crate::ops::mcp::scan_mcp(&app);
    assert!(msg.contains("扫描完成"), "msg={}", msg);

    let list = crate::ops::mcp::mcp_list(&app);
    let existing = list.iter().find(|m| m["name"] == "existing-empty").unwrap();
    assert_eq!(existing["headers"]["Authorization"], json!("Bearer backfilled"));

    let brand_new = list.iter().find(|m| m["name"] == "brand-new").unwrap();
    assert_eq!(brand_new["headers"]["X-Key"], json!("new-secret"));

    let ui_list = crate::ops::mcp::mcp_servers(&app);
    let ui_existing = ui_list
        .iter()
        .find(|m| m["name"] == "existing-empty")
        .unwrap();
    assert_eq!(
        ui_existing["headers"]["Authorization"],
        json!(crate::util::MASKED_SECRET_VALUE)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lock_auxiliary_model_persists_across_restart_and_legacy_rows_default_off() {
    let dir = std::env::temp_dir().join(format!(
        "pd-lock-restart-{}",
        uuid::Uuid::new_v4()
    ));
    let path = dir.join("data.db");
    let app = crate::state::AppInner::new_at_path(&path);
    assert!(
        !app.find_plan("claude-desktop").unwrap().lock_auxiliary_model,
        "新库默认关闭"
    );
    assert!(!app.find_plan("antigravity").unwrap().lock_auxiliary_model);

    crate::ops::agents_ops::set_lock_auxiliary_model(&app, "claude-desktop", true).unwrap();
    crate::ops::agents_ops::set_lock_auxiliary_model(&app, "antigravity", true).unwrap();
    assert!(app.find_plan("claude-desktop").unwrap().lock_auxiliary_model);
    let rejected = crate::ops::agents_ops::set_lock_auxiliary_model(&app, "claude", true)
        .unwrap_err();
    assert!(
        rejected.contains("不支持"),
        "其他 Agent 不能打开这个开关: {rejected}"
    );
    drop(app);

    let reopened = crate::state::AppInner::new_at_path(&path);
    assert!(
        reopened.find_plan("claude-desktop").unwrap().lock_auxiliary_model,
        "重启后应读回已打开的开关"
    );
    assert!(reopened.find_plan("antigravity").unwrap().lock_auxiliary_model);
    crate::ops::agents_ops::set_lock_auxiliary_model(&reopened, "antigravity", false).unwrap();
    drop(reopened);

    let after_off = crate::state::AppInner::new_at_path(&path);
    assert!(after_off.find_plan("claude-desktop").unwrap().lock_auxiliary_model);
    assert!(
        !after_off.find_plan("antigravity").unwrap().lock_auxiliary_model,
        "关闭后重启仍应是关"
    );
    drop(after_off);

    let legacy = dir.join("legacy.db");
    {
        let conn = rusqlite::Connection::open(&legacy).unwrap();
        conn.execute_batch(
            "CREATE TABLE agent_plans (
                agent_id TEXT PRIMARY KEY, enabled INTEGER, route_mode TEXT,
                bindings_json TEXT, default_sub_id TEXT, default_model_id TEXT
            );
            INSERT INTO agent_plans
                (agent_id, enabled, route_mode, bindings_json, default_sub_id, default_model_id)
            VALUES ('claude-desktop', 1, 'proxy', '[]', 'sub', 'model');",
        )
        .unwrap();
    }
    let migrated = crate::state::AppInner::new_at_path(&legacy);
    assert!(
        !migrated.find_plan("claude-desktop").unwrap().lock_auxiliary_model,
        "旧库没有 lock_auxiliary_model 列时按关闭读回"
    );
    drop(migrated);
    let _ = std::fs::remove_dir_all(&dir);
}


#[test]
fn thinking_fallback_direction_roundtrip_and_validation() {
    let sub = SubscriptionAccount {
        id: "sub_glm".into(),
        name: "GLM".into(),
        provider_id: "glm".into(),
        endpoint: "https://example.com/v1".into(),
        api_key: "sk-test".into(),
        models: vec![ModelSpec::new(
            "glm-5.4",
            128,
            16,
            &["text"],
            &["none", "low", "high", "max"],
        )],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "opencode".into(),
        enabled: false,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_glm".into(),
            model_id: "glm-5.4".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub_glm".into(),
            model_id: "glm-5.4".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let db = crate::storage::Db::open_in_memory().unwrap();
    db.save_agent_plan(&plan).unwrap();
    let loaded = db.load_agent_plans().unwrap();
    assert_eq!(
        loaded[0].thinking_fallback_direction,
        crate::model::ThinkingFallbackDirection::Up
    );

    db.save_agent_plan(&AgentConfigPlan {
        thinking_fallback_direction: crate::model::ThinkingFallbackDirection::Down,
        ..plan.clone()
    })
    .unwrap();
    let loaded = db.load_agent_plans().unwrap();
    assert_eq!(
        loaded[0].thinking_fallback_direction,
        crate::model::ThinkingFallbackDirection::Down
    );

    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);
    assert!(crate::ops::agents_ops::set_thinking_fallback_direction(&app, "opencode", "down").is_ok());
    assert_eq!(
        app.find_plan("opencode").unwrap().thinking_fallback_direction,
        crate::model::ThinkingFallbackDirection::Down
    );
    assert!(crate::ops::agents_ops::set_thinking_fallback_direction(&app, "opencode", "up").is_ok());
    assert_eq!(
        app.find_plan("opencode").unwrap().thinking_fallback_direction,
        crate::model::ThinkingFallbackDirection::Up
    );
    // 非法方向被拒绝
    assert!(crate::ops::agents_ops::set_thinking_fallback_direction(&app, "opencode", "sideways").is_err());

    // 不支持思考映射的 Agent 拒绝保存
    assert!(crate::ops::agents_ops::set_thinking_fallback_direction(&app, "antigravity", "down").is_err());
    assert!(crate::ops::agents_ops::set_thinking_fallback_direction(&app, "grok-build", "down").is_err());
}

#[test]
fn antigravity_config_omits_reasoning_fields() {
    let dir = std::env::temp_dir().join(format!("providerdock-agy-mapping-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join(".gemini/config")).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let sub = SubscriptionAccount {
        id: "sub_glm".into(),
        name: "GLM".into(),
        provider_id: "glm".into(),
        endpoint: "https://example.com/v1".into(),
        api_key: "sk-test".into(),
        models: vec![ModelSpec::new(
            "glm-5.4",
            128,
            16,
            &["text"],
            &["none", "low", "high", "max"],
        )],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "antigravity".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_glm".into(),
            model_id: "glm-5.4".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub_glm".into(),
            model_id: "glm-5.4".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let ctx = agents::PlanCtx {
        plan: &plan,
        subscriptions: &[sub],
    };
    let rendered = agents::registry()
        .get("antigravity")
        .unwrap()
        .preview_config(&ctx);
    let v: Value = serde_json::from_str(&rendered).unwrap();
    let model = &v["models"]["list"][0];
    assert!(model.get("supportsReasoning").is_none());
    assert!(model.get("reasoningLevels").is_none());
}

#[test]
fn all_supported_harnesses_declare_thinking_tiers() {
    let reg = agents::registry();
    for id in [
        "claude-desktop",
        "claude",
        "codex",
        "opencode",
        "omp",
        "pi",
        "dsh",
        "kimi",
    ] {
        let a = reg.get(id).unwrap();
        assert!(
            !a.thinking_tiers().is_empty(),
            "{} should declare thinking tiers",
            id
        );
    }
    for id in ["antigravity", "grok-build", "mimocode", "qwen", "zcode", "codebuddy"] {
        assert!(
            reg.get(id).unwrap().thinking_tiers().is_empty(),
            "{} should not",
            id
        );
    }
    assert!(reg.get("antigravity").unwrap().thinking_tiers().is_empty());
    assert_eq!(
        reg.get("claude-desktop").unwrap().thinking_forward_mode(),
        agents::ThinkingForwardMode::AliasInherited
    );
    assert_eq!(
        reg.get("antigravity").unwrap().thinking_forward_mode(),
        agents::ThinkingForwardMode::PassthroughIdentity
    );
}

#[test]
fn antigravity_variant_suffix_takes_precedence_over_effort_field() {
    let ag = agents::registry().get("antigravity").unwrap();
    let req = json!({
        "model": "gemini-4-neon-xhigh",
        "reasoning_effort": "low",
    });
    assert_eq!(
        ag.incoming_tier_of(&req, WireProtocol::OpenAiChat),
        agents::IncomingThinking::Tier("low".into())
    );
    assert_eq!(ag.normalize_incoming_model("gemini-4-neon-xhigh"), "gemini-4-neon-xhigh");
}

#[test]
fn thinking_fallback_direction_survives_legacy_db_migration() {
    let dir = std::env::temp_dir().join(format!("pd-thinking-migration-{}", uuid::Uuid::new_v4()));
    let path = dir.join("legacy.db");
    std::fs::create_dir_all(&dir).unwrap();
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE agent_plans (
                agent_id TEXT PRIMARY KEY, enabled INTEGER, route_mode TEXT,
                bindings_json TEXT, default_sub_id TEXT, default_model_id TEXT
            );
            INSERT INTO agent_plans
                (agent_id, enabled, route_mode, bindings_json, default_sub_id, default_model_id)
            VALUES ('opencode', 1, 'proxy', '[]', 'sub', 'model');",
        )
        .unwrap();
    }
    let app = crate::state::AppInner::new_at_path(&path);
    assert_eq!(
        app.find_plan("opencode").unwrap().thinking_fallback_direction,
        crate::model::ThinkingFallbackDirection::Up
    );
    crate::ops::agents_ops::set_thinking_fallback_direction(&app, "opencode", "down").unwrap();
    // 重新打开同一路径：若迁移未添加列或未持久化，读回会失败或回到默认 Up。
    drop(app);
    let reopened = crate::state::AppInner::new_at_path(&path);
    assert_eq!(
        reopened.find_plan("opencode").unwrap().thinking_fallback_direction,
        crate::model::ThinkingFallbackDirection::Down
    );
    drop(reopened);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn harness_thinking_tier_labels_match_native_ui() {
    let reg = agents::registry();
    let labels = |id: &str| -> Vec<String> {
        reg.get(id).unwrap().thinking_tiers().into_iter().map(|tier| tier.label).collect()
    };
    assert!(labels("antigravity").is_empty());
    assert_eq!(labels("claude-desktop"), vec!["Off", "Low", "Medium", "High", "Xhigh", "Max"]);
    assert_eq!(labels("claude"), vec!["Off", "Low", "Medium", "High", "Xhigh", "Max"]);
    assert_eq!(labels("opencode"), vec!["Off", "minimal", "low", "medium", "high", "xhigh", "max"]);
}

#[test]
fn switching_provider_clears_stale_key_endpoint_and_quota_endpoint() {
    let sub = SubscriptionAccount {
        id: "sub_switch".into(),
        provider_id: "deepseek".into(),
        name: "PM".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: "https://relay.example/v1".into(),
        quota_endpoint: "https://relay.example/quota".into(),
        api_key: "sk-old-relay-key".into(),
        quota_mode: QuotaMode::Window,
        balance_text: "¥99".into(),
        last_quota_refresh_text: "01-01 00:00".into(),
        ..Default::default()
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![]);

    // Same provider, blank key: stored secret and endpoint are preserved.
    let (id, _) = crate::ops::subscriptions::save_subscription(
        &app,
        "sub_switch",
        "deepseek",
        "PM",
        "https://relay.example/v1",
        "https://relay.example/quota",
        "",
        "",
        "",
        15,
        "window",
        "__default__",
        true,
    );
    assert_eq!(id.as_deref(), Some("sub_switch"));
    let kept = app.find_sub("sub_switch").unwrap();
    assert_eq!(kept.api_key, "sk-old-relay-key");
    assert_eq!(kept.endpoint, "https://relay.example/v1");

    // Switching provider with the old endpoint left in the form and a blank key:
    // reset to the new provider's official default, drop old key/quota endpoint/quota data.
    let (id, _) = crate::ops::subscriptions::save_subscription(
        &app,
        "sub_switch",
        "glm",
        "PM",
        "https://relay.example/v1",
        "https://relay.example/quota",
        "",
        "",
        "",
        15,
        "window",
        "__default__",
        true,
    );
    assert_eq!(id.as_deref(), Some("sub_switch"));
    let switched = app.find_sub("sub_switch").unwrap();
    assert_eq!(switched.provider_id, "glm");
    assert_eq!(switched.endpoint, "https://open.bigmodel.cn/api/coding/paas/v4");
    assert!(switched.quota_endpoint.is_empty());
    assert!(switched.api_key.is_empty(), "old provider key must be cleared");
    assert!(switched.balance_text.is_empty());
    assert!(switched.quota_snapshot.is_none());
    assert!(switched.last_quota_refresh_text.is_empty());
    assert!(!switched.protocol.to_lowercase().contains("openai chat"));
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
    use tokio::io::AsyncReadExt;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 2048];
    loop {
        let n = stream.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
    }
    String::from_utf8_lossy(&buf).to_string()
}

#[tokio::test]
async fn connection_test_reuses_stored_key_when_edit_form_leaves_token_blank() {
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let req = read_http_request(&mut sock).await;
        let authorized = req
            .to_ascii_lowercase()
            .contains("authorization: bearer stored-token");
        let (code, payload) = if authorized {
            (200, r#"{"data":[{"id":"demo-model"}]}"#)
        } else {
            (401, r#"{"error":"unauthorized"}"#)
        };
        let resp = format!(
            "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        );
        let _ = sock.write_all(resp.as_bytes()).await;
    });

    let sub = SubscriptionAccount {
        id: "sub_probe".into(),
        provider_id: "custom".into(),
        name: "Probe".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://{addr}/v1"),
        api_key: "stored-token".into(),
        quota_mode: QuotaMode::None,
        ..Default::default()
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![]);
    let result = crate::ops::subscriptions::test_subscription_connection(
        &app,
        "sub_probe",
        "custom",
        &format!("http://{addr}/v1"),
        "",
        "none",
        "openai-completions",
    )
    .await;
    server.await.unwrap();
    assert!(result.ok, "msg={}", result.message);
    assert!(result.message.contains("Token 有效"), "msg={}", result.message);
}

#[tokio::test]
async fn connection_test_rejects_invalid_endpoint_without_network() {
    let app = crate::state::AppInner::new_in_memory(vec![], vec![]);
    let result = crate::ops::subscriptions::test_subscription_connection(
        &app,
        "",
        "custom",
        "ftp://example.com/v1",
        "sk-test",
        "none",
        "openai-completions",
    )
    .await;
    assert!(!result.ok);
    assert!(
        result.message.contains("仅支持 http:// 或 https://"),
        "msg={}",
        result.message
    );
}

#[tokio::test]
async fn probe_subscription_signals_reports_each_saved_subscription() {
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut sock).await;
            let authorized = req
                .to_ascii_lowercase()
                .contains("authorization: bearer stored-token");
            let (code, payload) = if authorized {
                (200, r#"{"data":[{"id":"demo-model"}]}"#)
            } else {
                (401, r#"{"error":"unauthorized"}"#)
            };
            let resp = format!(
                "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    let ok_sub = SubscriptionAccount {
        id: "sub_ok".into(),
        provider_id: "custom".into(),
        name: "OK".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://{addr}/v1"),
        api_key: "stored-token".into(),
        quota_mode: QuotaMode::None,
        ..Default::default()
    };
    let bad_sub = SubscriptionAccount {
        id: "sub_bad".into(),
        provider_id: "custom".into(),
        name: "Bad".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://{addr}/v1"),
        api_key: "wrong-token".into(),
        quota_mode: QuotaMode::None,
        ..Default::default()
    };
    let app = crate::state::AppInner::new_in_memory(vec![ok_sub, bad_sub], vec![]);
    let mut signals = crate::ops::subscriptions::probe_subscription_signals(&app).await;
    server.await.unwrap();
    signals.sort_by(|a, b| a.sub_id.cmp(&b.sub_id));
    assert_eq!(signals.len(), 2);
    assert_eq!(signals[0].sub_id, "sub_bad");
    assert!(!signals[0].ok);
    assert_eq!(signals[1].sub_id, "sub_ok");
    assert!(signals[1].ok, "msg={}", signals[1].message);
}
