use super::*;
use crate::model::{AgentBinding, AgentConfigPlan, ModelSpec, SubscriptionAccount};
use chrono::Local;
use serde_json::json;
use std::collections::BTreeMap;
use yaml_edit::Document;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "providerdock-dsh-agent-test-{}-{}-{}",
        name,
        std::process::id(),
        Local::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let _ = fs::create_dir_all(&dir);
    dir
}

fn sample_subs() -> Vec<SubscriptionAccount> {
    let mut spec_chat = ModelSpec::new(
        "deepseek-chat",
        128,
        8,
        &["text", "image", "pdf"],
        &["none", "low", "high"],
    );
    spec_chat.display_name = "DeepSeek Chat".into();

    let spec_resp = ModelSpec::new("gpt-5", 400, 128, &["text"], &["medium", "high"]);
    let spec_anth = ModelSpec::new(
        "claude-sonnet-4-5",
        200,
        16,
        &["text", "image"],
        &["high"],
    );
    let spec_none_only = ModelSpec::new("plain-model", 64, 4, &["text"], &["none"]);

    vec![
        SubscriptionAccount {
            id: "sub_chat".into(),
            provider_id: "custom".into(),
            name: "OpenAI Compatible".into(),
            endpoint: "https://api.chat.example/v1".into(),
            api_key: "sk-chat-secret".into(),
            protocol: "openai-completions".into(),
            models: vec![spec_chat, spec_none_only],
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
            api_key: String::new(),
            protocol: "anthropic".into(),
            models: vec![spec_anth],
            ..Default::default()
        },
    ]
}

fn sample_plan(route_mode: &str) -> AgentConfigPlan {
    AgentConfigPlan {
        agent_id: "dsh".into(),
        enabled: true,
        route_mode: route_mode.into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding {
                sub_id: "sub_chat".into(),
                model_id: "deepseek-chat".into(),
            },
            AgentBinding {
                sub_id: "sub_chat".into(),
                model_id: "plain-model".into(),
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
            model_id: "deepseek-chat".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    }
}

#[test]
fn proxy_mode_splits_protocols_and_respects_pi_ai_schema() {
    let subs = sample_subs();
    let plan = sample_plan("proxy");
    let ctx = PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };
    let built = build_models_plan(&ctx);
    assert_eq!(
        built.managed_creds.get(GATEWAY_API_KEY_ENV).map(String::as_str),
        Some("local-gateway-token")
    );
    assert_eq!(
        built.default_pair,
        Some(("providerdock".into(), "deepseek-chat".into()))
    );
    assert!(built.block_yaml.contains("'off': null"), "yaml:\n{}", built.block_yaml);

    let parsed: Document = built.block_yaml.parse().unwrap();
    let rows = parsed
        .as_sequence()
        .unwrap()
        .get(0)
        .unwrap()
        .as_mapping()
        .unwrap()
        .get_sequence("insert")
        .unwrap();
    assert_eq!(rows.len(), 3);

    // 1. openai-completions
    let chat_cfg = rows.get(0).unwrap().as_mapping().unwrap().get_mapping("config").unwrap();
    assert_eq!(
        chat_cfg.get("provider").unwrap().as_scalar().unwrap().as_string(),
        "providerdock"
    );
    assert_eq!(
        chat_cfg.get("api").unwrap().as_scalar().unwrap().as_string(),
        "openai-completions"
    );
    assert_eq!(
        chat_cfg.get("baseURL").unwrap().as_scalar().unwrap().as_string(),
        "http://127.0.0.1:18080/route/dsh/v1"
    );
    assert_eq!(
        chat_cfg.get("apiKeyEnv").unwrap().as_scalar().unwrap().as_string(),
        GATEWAY_API_KEY_ENV
    );
    let chat_models = chat_cfg.get_sequence("models").unwrap();
    let m0 = chat_models.get(0).unwrap().as_mapping().unwrap().clone();
    assert_eq!(m0.get("id").unwrap().as_scalar().unwrap().as_string(), "deepseek-chat");
    assert_eq!(m0.get("contextWindow").unwrap().to_i64(), Some(128_000));
    assert_eq!(m0.get("maxTokens").unwrap().to_i64(), Some(8_000));
    let inputs: Vec<String> = m0
        .get_sequence("input")
        .unwrap()
        .values()
        .map(|v| v.as_scalar().unwrap().as_string())
        .collect();
    assert_eq!(inputs, vec!["text", "image"]);
    assert!(m0.get_mapping("reasoningEfforts").unwrap().contains_key("off"));
    assert_eq!(
        m0.get_mapping("compat")
            .unwrap()
            .get("supportsReasoningEffort")
            .unwrap()
            .to_bool(),
        Some(true)
    );
    assert_eq!(
        m0.get_mapping("compat")
            .unwrap()
            .get("thinkingFormat")
            .unwrap()
            .as_scalar()
            .unwrap()
            .as_string(),
        "openai"
    );
    let m1 = chat_models.get(1).unwrap().as_mapping().unwrap().clone();
    assert!(m1.get("reasoningEfforts").is_none());
    assert!(m1.get("compat").is_none());

    // 2. openai-responses（不得输出 openai-completions 专属 compat.supportsReasoningEffort）
    let resp_cfg = rows.get(1).unwrap().as_mapping().unwrap().get_mapping("config").unwrap();
    assert_eq!(
        resp_cfg.get("provider").unwrap().as_scalar().unwrap().as_string(),
        "providerdock-responses"
    );
    assert_eq!(
        resp_cfg.get("api").unwrap().as_scalar().unwrap().as_string(),
        "openai-responses"
    );
    assert_eq!(
        resp_cfg.get("baseURL").unwrap().as_scalar().unwrap().as_string(),
        "http://127.0.0.1:18080/route/dsh/v1"
    );
    assert!(resp_cfg
        .get_sequence("models")
        .unwrap()
        .get(0)
        .unwrap()
        .as_mapping()
        .unwrap()
        .get("compat")
        .is_none());

    // 3. anthropic-messages（baseURL 不带 /v1，且无 compat）
    let anth_cfg = rows.get(2).unwrap().as_mapping().unwrap().get_mapping("config").unwrap();
    assert_eq!(
        anth_cfg.get("provider").unwrap().as_scalar().unwrap().as_string(),
        "providerdock-anthropic"
    );
    assert_eq!(
        anth_cfg.get("api").unwrap().as_scalar().unwrap().as_string(),
        "anthropic-messages"
    );
    assert_eq!(
        anth_cfg.get("baseURL").unwrap().as_scalar().unwrap().as_string(),
        "http://127.0.0.1:18080/route/dsh"
    );
    assert!(anth_cfg
        .get_sequence("models")
        .unwrap()
        .get(0)
        .unwrap()
        .as_mapping()
        .unwrap()
        .get("compat")
        .is_none());
}

#[test]
fn direct_mode_writes_per_sub_routes_and_omits_empty_credentials() {
    let subs = sample_subs();
    let plan = sample_plan("direct");
    let ctx = PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };
    let built = build_models_plan(&ctx);
    assert_eq!(
        built
            .managed_creds
            .get("PROVIDERDOCK_SUB_CHAT_API_KEY")
            .map(String::as_str),
        Some("sk-chat-secret")
    );
    assert_eq!(
        built
            .managed_creds
            .get("PROVIDERDOCK_SUB_RESP_API_KEY")
            .map(String::as_str),
        Some("sk-resp-secret")
    );
    assert!(!built.managed_creds.contains_key("PROVIDERDOCK_SUB_ANTH_API_KEY"));

    let parsed: Document = built.block_yaml.parse().unwrap();
    let rows = parsed
        .as_sequence()
        .unwrap()
        .get(0)
        .unwrap()
        .as_mapping()
        .unwrap()
        .get_sequence("insert")
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows.get(0)
            .unwrap()
            .as_mapping()
            .unwrap()
            .get_mapping("config")
            .unwrap()
            .get("provider")
            .unwrap()
            .as_scalar()
            .unwrap()
            .as_string(),
        "providerdock-sub-chat"
    );
    assert_eq!(
        rows.get(0)
            .unwrap()
            .as_mapping()
            .unwrap()
            .get_mapping("config")
            .unwrap()
            .get("baseURL")
            .unwrap()
            .as_scalar()
            .unwrap()
            .as_string(),
        "https://api.chat.example/v1"
    );
    let anth_cfg = rows.get(2).unwrap().as_mapping().unwrap().get_mapping("config").unwrap();
    assert_eq!(
        anth_cfg.get("baseURL").unwrap().as_scalar().unwrap().as_string(),
        "https://api.anth.example"
    );
    assert!(anth_cfg.get("apiKeyEnv").is_none());
}

#[test]
fn empty_bindings_produce_empty_models_block() {
    let subs = sample_subs();
    let mut plan = sample_plan("proxy");
    plan.bindings.clear();
    plan.default_binding = AgentBinding::default();
    let ctx = PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };
    let built = build_models_plan(&ctx);
    assert!(built.block_yaml.is_empty());
    assert!(built.managed_creds.is_empty());
    assert!(built.default_pair.is_none());
}

#[test]
fn credentials_update_preserves_comments_user_refs_records_and_migrates_flat_layout() {
    // 1. 版本化文档保留用户注释、凭据、records 和外来顶级键
    let existing = concat!(
        "version: 1\n",
        "# user credentials section\n",
        "refs:\n",
        "  # keep this comment\n",
        "  USER_CUSTOM_KEY: sk-user\n",
        "  PROVIDERDOCK_OLD_KEY: stale\n",
        "records:\n",
        "  llm-pi-ai/openai-codex:\n",
        "    kind: grant\n",
        "    payload:\n",
        "      type: oauth\n",
        "      access: tok\n",
        "foreignKey: keep-me\n",
    );
    let mut managed = BTreeMap::new();
    managed.insert("PROVIDERDOCK_GATEWAY_API_KEY".into(), "local-gateway-token".into());
    let updated = update_credentials_yaml(existing, &managed).unwrap().unwrap();
    assert!(updated.contains("# user credentials section"), "got:\n{}", updated);
    assert!(updated.contains("# keep this comment"), "got:\n{}", updated);

    let doc: Document = updated.parse().unwrap();
    assert_eq!(doc.get("version").unwrap().to_i64(), Some(1));
    let refs = doc.get_mapping("refs").unwrap();
    assert_eq!(
        refs.get("USER_CUSTOM_KEY").unwrap().as_scalar().unwrap().as_string(),
        "sk-user"
    );
    assert_eq!(
        refs.get("PROVIDERDOCK_GATEWAY_API_KEY")
            .unwrap()
            .as_scalar()
            .unwrap()
            .as_string(),
        "local-gateway-token"
    );
    assert!(refs.get("PROVIDERDOCK_OLD_KEY").is_none());
    assert_eq!(
        doc.get_mapping("records")
            .unwrap()
            .get_mapping("llm-pi-ai/openai-codex")
            .unwrap()
            .get("kind")
            .unwrap()
            .as_scalar()
            .unwrap()
            .as_string(),
        "grant"
    );
    assert_eq!(doc.get_string("foreignKey").as_deref(), Some("keep-me"));

    // 2. 早期平铺格式自动迁移为 version: 1 + refs:
    let flat = "DEEPSEEK_API_KEY: sk-flat\n";
    let migrated = update_credentials_yaml(flat, &managed).unwrap().unwrap();
    let m_doc: Document = migrated.parse().unwrap();
    assert_eq!(m_doc.get("version").unwrap().to_i64(), Some(1));
    assert_eq!(
        m_doc
            .get_mapping("refs")
            .unwrap()
            .get("DEEPSEEK_API_KEY")
            .unwrap()
            .as_scalar()
            .unwrap()
            .as_string(),
        "sk-flat"
    );
    assert_eq!(
        m_doc
            .get_mapping("refs")
            .unwrap()
            .get("PROVIDERDOCK_GATEWAY_API_KEY")
            .unwrap()
            .as_scalar()
            .unwrap()
            .as_string(),
        "local-gateway-token"
    );

    // 3. 剥离后若无剩余键返回 None
    let empty_after = update_credentials_yaml(
        "version: 1\nrefs:\n  PROVIDERDOCK_GATEWAY_API_KEY: x\n",
        &BTreeMap::new(),
    )
    .unwrap();
    assert!(empty_after.is_none());

    // 4. 非法 YAML 报错拒绝覆盖
    assert!(update_credentials_yaml("[not-a-mapping]", &managed).is_err());

    // 5. 空流式映射 refs: {} 也能正确写入托管凭据
    let flow_empty_refs = concat!(
        "version: 1\n",
        "records:\n",
        "  client-connection/browser-session:\n",
        "    kind: grant\n",
        "refs: {}\n",
    );
    let updated_flow = update_credentials_yaml(flow_empty_refs, &managed)
        .unwrap()
        .unwrap();
    let flow_doc: Document = updated_flow.parse().unwrap();
    assert_eq!(
        flow_doc
            .get_mapping("refs")
            .unwrap()
            .get("PROVIDERDOCK_GATEWAY_API_KEY")
            .unwrap()
            .as_scalar()
            .unwrap()
            .as_string(),
        "local-gateway-token"
    );
}

#[test]
fn proxy_mode_disambiguates_duplicate_model_ids_across_subscriptions() {
    let mut subs = sample_subs();
    subs.push(SubscriptionAccount {
        id: "sub_chat_2".into(),
        provider_id: "custom".into(),
        name: "OpenAI Compatible 2".into(),
        endpoint: "https://api.chat2.example/v1".into(),
        api_key: "sk-chat-2".into(),
        protocol: "openai-completions".into(),
        models: vec![
            ModelSpec::new("glm-5.3", 1000, 131, &["text"], &["low", "high"]),
            ModelSpec::new("glm-5.4", 1000, 131, &["text", "image"], &["low", "high"]),
        ],
        ..Default::default()
    });
    subs[0]
        .models
        .push(ModelSpec::new("glm-5.3", 1000, 131, &["text"], &["low", "high"]));

    let mut plan = sample_plan("proxy");
    plan.bindings = vec![
        AgentBinding {
            sub_id: "sub_chat".into(),
            model_id: "glm-5.3".into(),
        },
        AgentBinding {
            sub_id: "sub_chat_2".into(),
            model_id: "glm-5.3".into(),
        },
        AgentBinding {
            sub_id: "sub_chat_2".into(),
            model_id: "glm-5.4".into(),
        },
    ];
    plan.default_binding = AgentBinding {
        sub_id: "sub_chat_2".into(),
        model_id: "glm-5.3".into(),
    };
    let ctx = PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };
    let built = build_models_plan(&ctx);
    assert_eq!(
        built.default_pair,
        Some((
            "providerdock".to_string(),
            "glm-5.3@openai-compatible-2".to_string()
        ))
    );
    let parsed: Document = built.block_yaml.parse().unwrap();
    let rows = parsed
        .as_sequence()
        .unwrap()
        .get(0)
        .unwrap()
        .as_mapping()
        .unwrap()
        .get_sequence("insert")
        .unwrap();
    assert_eq!(rows.len(), 1);
    let models = rows
        .get(0)
        .unwrap()
        .as_mapping()
        .unwrap()
        .get_mapping("config")
        .unwrap()
        .get_sequence("models")
        .unwrap();
    let ids: Vec<String> = models
        .values()
        .filter_map(|v| {
            v.as_mapping()
                .and_then(|m| m.get("id"))
                .and_then(|id| id.as_scalar().map(|s| s.as_string()))
        })
        .collect();
    assert_eq!(
        ids,
        vec![
            "glm-5.3@openai-compatible",
            "glm-5.3@openai-compatible-2",
            "glm-5.4"
        ]
    );
    let names: Vec<String> = models
        .values()
        .filter_map(|v| {
            v.as_mapping()
                .and_then(|m| m.get("name"))
                .and_then(|n| n.as_scalar().map(|s| s.as_string()))
        })
        .collect();
    assert_eq!(
        names,
        vec![
            "glm-5.3 (OpenAI Compatible)",
            "glm-5.3 (OpenAI Compatible 2)",
            "glm-5.4 (OpenAI Compatible 2)"
        ]
    );
}

#[test]
fn setup_sync_mcp_restore_and_reset_preserve_foreign_js_and_enforce_permissions() {
    let root = temp_dir("lifecycle");
    let home = root.join("dsh");
    let backups = root.join("backups");
    fs::create_dir_all(home.join("profiles/web")).unwrap();
    fs::create_dir_all(home.join("profiles/desktop")).unwrap();

    // 含 !!js 的全局 cordis.patch.yml
    let user_patch = concat!(
        "# user comment\n",
        "- id: session-query-sqlite\n",
        "  config:\n",
        "    openAt: first-search\n",
        "- id: custom-js\n",
        "  disabled: !!js \"!ctx.get('profileContext')\"\n",
    );
    fs::write(home.join("cordis.patch.yml"), user_patch).unwrap();

    // 普通 profile patch（带用户注释）与含 !!js 的 profile patch
    fs::write(
        home.join("profiles/web/cordis.patch.yml"),
        "# keep profile comment\n- id: agent-default-model\n  config:\n    provider: deepseek-official\n    model: deepseek-flash\n",
    )
    .unwrap();
    fs::write(
        home.join("profiles/desktop/cordis.patch.yml"),
        "- id: custom\n  disabled: !!js \"false\"\n",
    )
    .unwrap();

    let subs = sample_subs();
    let plan = sample_plan("proxy");
    let ctx = PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };

    setup_dsh_at(&ctx, &home, &backups).unwrap();

    // 校验 .credentials.yaml 权限为 0600
    let creds_path = home.join(".credentials.yaml");
    assert!(creds_path.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&creds_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "credentials mode must be 0600");
    }

    // 校验 !!js 与注释原样保留，且未在 home patch 写入 agent-default-model
    let patch_after = fs::read_to_string(home.join("cordis.patch.yml")).unwrap();
    assert!(patch_after.contains("!!js \"!ctx.get('profileContext')\""));
    assert!(patch_after.contains("# user comment"));
    assert!(!patch_after.contains("agent-default-model"));
    assert!(patch_after.contains(MODELS_START));

    // 校验 web profile 默认模型已更新且注释保留，含 !!js 的 desktop profile 未被改写
    let web_raw = fs::read_to_string(home.join("profiles/web/cordis.patch.yml")).unwrap();
    assert!(web_raw.contains("# keep profile comment"), "got:\n{}", web_raw);
    let web_after: Document = web_raw.parse().unwrap();
    let web_cfg = web_after
        .as_sequence()
        .unwrap()
        .get(0)
        .unwrap()
        .as_mapping()
        .unwrap()
        .get_mapping("config")
        .unwrap();
    assert_eq!(
        web_cfg.get("provider").unwrap().as_scalar().unwrap().as_string(),
        "providerdock"
    );
    assert_eq!(
        web_cfg.get("model").unwrap().as_scalar().unwrap().as_string(),
        "deepseek-chat"
    );
    let desktop_after =
        fs::read_to_string(home.join("profiles/desktop/cordis.patch.yml")).unwrap();
    assert!(desktop_after.contains("!!js \"false\""));

    // 同步 MCP（stdio + streamable-http）并扫描
    let mcp_servers = vec![
        json!({
            "name": "github",
            "transport": "npx -y @modelcontextprotocol/server-github",
            "env": { "GITHUB_TOKEN": "ghp_xxx" }
        }),
        json!({
            "name": "context7 remote",
            "transport": "https://mcp.context7.com/mcp",
            "headers": { "Authorization": "Bearer abc" }
        }),
    ];
    sync_mcp_at(&mcp_servers, &home, &backups).unwrap();
    let patch_with_mcp = fs::read_to_string(home.join("cordis.patch.yml")).unwrap();
    assert!(patch_with_mcp.contains(MCP_START));
    assert!(patch_with_mcp.contains("@deepseek-ai/dsh-mcp-client"));

    let scanned = scan_mcp_in(&home);
    assert_eq!(scanned.len(), 2, "scanned={:?}", scanned);
    assert_eq!(scanned[0]["name"], "github");
    assert_eq!(scanned[0]["transport"], "npx -y @modelcontextprotocol/server-github");
    assert_eq!(scanned[0]["env"]["GITHUB_TOKEN"], "ghp_xxx");
    assert_eq!(scanned[1]["name"], "context7_remote");
    assert_eq!(scanned[1]["transport"], "https://mcp.context7.com/mcp");
    assert_eq!(scanned[1]["headers"]["Authorization"], "Bearer abc");

    // restore 还原模型与 profile
    restore_dsh_at(&home, &backups).unwrap();
    let web_restored: Document =
        fs::read_to_string(home.join("profiles/web/cordis.patch.yml"))
            .unwrap()
            .parse()
            .unwrap();
    assert_eq!(
        web_restored
            .as_sequence()
            .unwrap()
            .get(0)
            .unwrap()
            .as_mapping()
            .unwrap()
            .get_mapping("config")
            .unwrap()
            .get("provider")
            .unwrap()
            .as_scalar()
            .unwrap()
            .as_string(),
        "deepseek-official"
    );
    assert!(!creds_path.exists());
    assert_eq!(fs::read_to_string(home.join("cordis.patch.yml")).unwrap(), user_patch);

    // reset_dsh_in 清理并保留用户手写凭据
    fs::write(
        &creds_path,
        "version: 1\nrefs:\n  USER_KEY: keep\n  PROVIDERDOCK_GATEWAY_API_KEY: token\n",
    )
    .unwrap();
    setup_dsh_at(&ctx, &home, &backups).unwrap();
    reset_dsh_in(&home, &backups).unwrap();
    assert_eq!(fs::read_to_string(home.join("cordis.patch.yml")).unwrap(), "[]\n");
    let creds_reset: Document = fs::read_to_string(&creds_path).unwrap().parse().unwrap();
    let refs_reset = creds_reset.get_mapping("refs").unwrap();
    assert_eq!(
        refs_reset.get("USER_KEY").unwrap().as_scalar().unwrap().as_string(),
        "keep"
    );
    assert!(refs_reset.get("PROVIDERDOCK_GATEWAY_API_KEY").is_none());
    assert!(!backups.join(BACKUP_KEY_PATCH).exists());
    assert!(!backups.join(BACKUP_KEY_CREDS).exists());
    assert!(!backups.join(BACKUP_KEY_PROFILES).exists());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn scan_mcp_reads_both_insert_rows_and_mcp_manager_servers() {
    let root = temp_dir("scan_manager");
    let home = root.join("dsh");
    fs::create_dir_all(home.join("profiles/web")).unwrap();
    fs::write(
        home.join("profiles/web/cordis.patch.yml"),
        concat!(
            "- id: mcp-manager\n",
            "  config:\n",
            "    servers:\n",
            "      fetch:\n",
            "        transport: streamable-http\n",
            "        url: https://fetch.example/mcp\n",
            "        enabled: false\n",
            "- insert:\n",
            "  - id: disabled-row\n",
            "    name: '@deepseek-ai/dsh-mcp-client'\n",
            "    disabled: true\n",
            "    config:\n",
            "      serverName: skipped\n",
            "      transport: stdio\n",
            "      command: echo\n",
            "  - id: mgr-row\n",
            "    name: '@deepseek-ai/dsh-mcp-manager/server'\n",
            "    config:\n",
            "      serverName: local_tool\n",
            "      transport: stdio\n",
            "      command: uvx\n",
            "      args:\n",
            "        - mcp-server\n",
        ),
    )
    .unwrap();

    let scanned = scan_mcp_in(&home);
    assert_eq!(scanned.len(), 2);
    assert_eq!(scanned[0]["name"], "fetch");
    assert_eq!(scanned[0]["transport"], "https://fetch.example/mcp");
    assert_eq!(scanned[0]["enabled"], false);
    assert_eq!(scanned[1]["name"], "local_tool");
    assert_eq!(scanned[1]["transport"], "uvx mcp-server");

    let _ = fs::remove_dir_all(&root);
}
