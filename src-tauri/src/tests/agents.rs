use crate::agents;
use crate::icons;
use crate::model::*;
use crate::providers;
use serde_json::{json, Value};
use std::collections::HashSet;
use super::{PlanCtxHelper, TempHomeGuard};

#[test]
fn agent_registry_has_unique_ids_valid_icons_and_quirks() {
    let reg = agents::registry();
    let all = reg.all();
    assert!(all.len() >= 6);
    let mut ids = HashSet::new();
    for a in all {
        assert!(
            ids.insert(a.id().to_string()),
            "duplicate agent id {}",
            a.id()
        );
        assert!(
            icons::load_icon(a.icon_file()).is_some(),
            "missing icon {} for agent {}",
            a.icon_file(),
            a.id()
        );
    }

    let cd = reg.get("claude-desktop").unwrap();
    assert_eq!(cd.default_ingress_protocol(), WireProtocol::Anthropic);
    assert_eq!(cd.public_model_id(0, "deepseek-chat"), "claude-sonnet-5-5");
    assert_eq!(cd.public_model_id(0, "claude-opus-4"), "claude-opus-4");
    assert_eq!(
        cd.normalize_incoming_model("claude-sonnet-5-5[1m]"),
        "claude-sonnet-5-5"
    );

    let codex = reg.get("codex").unwrap();
    assert_eq!(
        codex.default_ingress_protocol(),
        WireProtocol::OpenAiResponses
    );

    let oc = reg.get("opencode").unwrap();
    let headers = vec![
        ("x-session-id".into(), "generic_ses".into()),
        ("x-opencode-session".into(), "oc_ses_999".into()),
    ];
    assert_eq!(
        oc.extract_session_id(&headers, &json!({})),
        Some("oc_ses_999".into())
    );
}


#[test]
fn claude_desktop_preview_emits_effort_and_behaves_as() {
    // 静态 inferenceModels 条目需带 behavesAs（别名映射）与 maxEffort（档位数组），
    // 否则 Claude Desktop 选择器不显示 Effort 控件。
    let sub = SubscriptionAccount {
        id: "sub_ds".into(),
        provider_id: "deepseek".into(),
        name: "DS".into(),
        endpoint: "https://api.deepseek.com/v1".into(),
        models: vec![ModelSpec::new(
            "deepseek-chat",
            1000,
            8,
            &["text"],
            &["low", "high", "max"],
        )],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "claude-desktop".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_ds".into(),
            model_id: "deepseek-chat".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub_ds".into(),
            model_id: "deepseek-chat".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let cd = agents::registry().get("claude-desktop").unwrap();
    let ctx = agents::PlanCtx {
        plan: &plan,
        subscriptions: &[sub],
    };
    let text = cd.preview_config(&ctx);
    let v: Value = serde_json::from_str(&text).unwrap();
    let m = v["inferenceModels"][0].clone();
    assert_eq!(m["name"], "claude-sonnet-5-5");
    // 别名映射到目录里带 effort 档位的模型；使用 Auto 模式受支持且默认开启的型号，
    // 避免 claude-*-4-5 这类旧 ID 让 Desktop 判定 Auto 不可用。
    assert_eq!(m["behavesAs"], "claude-sonnet-5-5");
    // Desktop 的条目 schema 里 maxEffort 只接受单个枚举值，写数组会触发
    // "maxEffort dropped: not an accepted value" 警告；档位经 behavesAs 目录继承，
    // 全局默认档位写顶层 defaultModelEffort。
    assert!(m.get("maxEffort").is_none(), "entry maxEffort must stay absent: {:?}", m);
    // 上游窗口 1000K：声明 1M 让别名跑满；prefer1m 让单条目直接用它，
    // 否则桌面端只多出一个名字带 1M 的次级条目，得用户手动选。
    assert_eq!(m["supports1m"], json!(true));
    assert_eq!(m["prefer1m"], json!(true));
    assert_eq!(v["defaultModelEffort"], json!("max"));
}

#[test]
fn claude_desktop_preview_declares_1m_only_when_upstream_accepts_it() {
    // supports1m 是纯承诺：Desktop 照此发请求，上游接不住就会在长对话中途失败，
    // 所以只在订阅目录里的模型窗口够大时声明。
    let sub = SubscriptionAccount {
        id: "sub_ctx".into(),
        provider_id: "glm".into(),
        name: "GLM".into(),
        endpoint: "https://open.bigmodel.cn/api/anthropic".into(),
        models: vec![
            ModelSpec::new("big-model", 999, 32, &["text"], &[]),
            ModelSpec::new("small-model", 200, 32, &["text"], &[]),
        ],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "claude-desktop".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding {
                sub_id: "sub_ctx".into(),
                model_id: "big-model".into(),
            },
            AgentBinding {
                sub_id: "sub_ctx".into(),
                model_id: "small-model".into(),
            },
        ],
        default_binding: AgentBinding {
            sub_id: "sub_ctx".into(),
            model_id: "small-model".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let cd = agents::registry().get("claude-desktop").unwrap();
    let ctx = agents::PlanCtx {
        plan: &plan,
        subscriptions: &[sub],
    };
    let v: Value = serde_json::from_str(&cd.preview_config(&ctx)).unwrap();
    let entries = v["inferenceModels"].as_array().unwrap().clone();
    let big = entries
        .iter()
        .find(|m| m["name"] == "claude-sonnet-5-5")
        .expect("first binding");
    assert_eq!(big["supports1m"], json!(true));
    assert_eq!(big["prefer1m"], json!(true));
    let small = entries
        .iter()
        .find(|m| m["name"] == "claude-opus-5-5")
        .expect("second binding");
    assert!(small.get("supports1m").is_none(), "got: {:?}", small);
    assert!(small.get("prefer1m").is_none(), "got: {:?}", small);
}

#[test]
fn claude_desktop_config_backup_omits_owned_mcp_entries() {
    let dir = std::env::temp_dir().join(format!("providerdock-cd-mcp-backup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let cfg = dir.join("claude_desktop_config.json");
    std::fs::write(
        &cfg,
        r#"{"deploymentMode":"1p","mcpServers":{"user-own":{"command":"user-mcp"}}}"#,
    )
    .unwrap();
    // MCP syncs while the agent is disabled, which also records the ownership manifest.
    agents::config_io::merge_json_mcp_and_write_preserving(
        "claude-desktop",
        &cfg.to_string_lossy(),
        "mcpServers",
        &[json!({"name": "context7", "transport": "npx -y @upstash/context7-mcp", "env": {}})],
        agents::config_io::JsonMcpFormat::ClaudeDesktopStdio,
        None,
    )
    .unwrap();

    let bak = agents::config_io::backup_file_path("claude-desktop_main", &cfg);
    assert!(!bak.exists());
    agents::config_io::ensure_mcp_free_backup(
        "claude-desktop_main",
        &cfg,
        "claude-desktop",
        "mcpServers",
    );
    let backed: Value = serde_json::from_str(&std::fs::read_to_string(&bak).unwrap()).unwrap();
    assert!(
        backed["mcpServers"].get("context7").is_none(),
        "backup must not capture ProviderDock-owned MCP entries, got: {}",
        backed
    );
    assert!(
        backed["mcpServers"].get("user-own").is_some(),
        "foreign MCP entries must be kept, got: {}",
        backed
    );

    let _ = std::fs::remove_dir_all(&dir);
}


// =========================================================================
// Grok Build（grok-build）Agent 测试：TOML 生成、托管块剥离与 MCP 扫描
// =========================================================================

#[test]
fn grok_build_agent_extension() {
    let reg = agents::registry();
    let gb = reg.get("grok-build").expect("grok-build agent 已注册");

    // 1. 核心属性
    assert_eq!(gb.id(), "grok-build");
    assert_eq!(gb.icon_file(), "grok.svg");
    assert_eq!(
        gb.default_ingress_protocol(),
        WireProtocol::OpenAiChat,
        "Grok Build 默认走 OpenAI Chat Completions"
    );
    let desc = gb.descriptor();
    assert_eq!(desc.display_name, "Grok Build");
    assert!(desc.supports_multi_provider);
    assert_eq!(desc.primary_config_path, "~/.grok/config.toml");
    assert!(desc.skills_dir.is_empty(), "Grok Build 无集中 skills 目录");

    // 2. preview_config 生成（proxy 模式，无现有文件时不受磁盘影响）
    let plan = AgentConfigPlan {
        agent_id: "grok-build".into(),
        enabled: false,
        route_mode: "proxy".into(),
        gateway_port: 19090,
        bindings: vec![AgentBinding {
            sub_id: "s1".into(),
            model_id: "glm-4.7".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "s1".into(),
            model_id: "glm-4.7".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let subs = vec![SubscriptionAccount {
        id: "s1".into(),
        provider_id: "custom".into(),
        name: "Custom".into(),
        endpoint: "https://api.custom.com/v1".into(),
        api_key: "sk-secret".into(),
        models: vec![ModelSpec::new("glm-4.7", 128, 8, &["text"], &[])],
        ..Default::default()
    }];
    let ctx = agents::PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };
    let text = gb.preview_config(&ctx);

    assert!(text.contains("[model.providerdock-1-1]"), "got:\n{}", text);
    assert!(text.contains("model = \"glm-4.7\""), "got:\n{}", text);
    assert!(
        text.contains("base_url = \"http://127.0.0.1:19090/route/grok-build/v1\""),
        "proxy 模式应写入网关地址，got:\n{}",
        text
    );
    assert!(text.contains("api_key = \"local-gateway-token\""), "got:\n{}", text);
    assert!(text.contains("context_window = 128000"), "got:\n{}", text);
    assert!(text.contains("[models]"), "应生成默认模型表，got:\n{}", text);
    assert!(
        text.contains(r#"default = "providerdock-1-1""#),
        "默认模型应指向托管键，got:\n{}",
        text
    );
    assert!(!text.contains("sk-secret"), "proxy 模式不应泄漏订阅 API Key");
}

#[test]
fn grok_build_strip_managed_models() {
    let text = r#"# user comment
[models]
default = "providerdock-1-1"

[model.providerdock-1-1]
model = "glm-4.7"

[model.my-own]
model = "claude"

[mcp_servers.user]
url = "https://example.com/mcp"
"#;
    let stripped = crate::agents::grok_build::strip_grok_managed_models(text);
    assert!(!stripped.contains("providerdock-"), "应移除托管模型表：\n{}", stripped);
    assert!(stripped.contains("[model.my-own]"), "应保留用户模型表：\n{}", stripped);
    assert!(stripped.contains("[mcp_servers.user]"), "应保留用户 MCP：\n{}", stripped);
    assert!(stripped.contains("# user comment"), "应保留注释：\n{}", stripped);
}

#[test]
fn grok_build_scan_mcp_parses_sections() {
    // 通过 sync_mcp -> scan_mcp 闭环验证扫描逻辑（复用临时 HOME）。
    let dir = std::env::temp_dir().join(format!("grok-build-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let srv = vec![json!({
        "name": "github",
        "transport": "npx -y @modelcontextprotocol/server-github",
    })];
    let gb = agents::registry().get("grok-build").unwrap();
    // sync_mcp 写入临时 HOME 内的 .grok/config.toml，验证生成内容
    gb.sync_mcp(&srv).unwrap();
    let cfg = std::fs::read_to_string(dir.join(".grok/config.toml")).unwrap();
    assert!(cfg.contains("[mcp_servers.github]"), "got:\n{}", cfg);
    assert!(cfg.contains(r#"command = "npx""#), "got:\n{}", cfg);

    let scanned = gb.scan_mcp();
    assert_eq!(scanned.len(), 1, "got: {:?}", scanned);
    assert_eq!(scanned[0]["name"], json!("github"));
    assert_eq!(scanned[0]["transport"], json!("npx -y @modelcontextprotocol/server-github"));
    assert_eq!(scanned[0]["enabled"], json!(true));

    let _ = std::fs::remove_dir_all(&dir);
}

/// 临时切换 HOME，用于隔离测试对真实目录的读写（保存并恢复原值，互斥锁防并发竞态）。

#[test]
fn shell_args_preserve_windows_paths() {
    assert_eq!(
        crate::agents::config_io::parse_shell_args(r"C:\Users\xec\tools\node_repl.exe -y"),
        vec![r"C:\Users\xec\tools\node_repl.exe", "-y"]
    );
    assert_eq!(
        crate::agents::config_io::parse_shell_args(r#""C:\Program Files\App\app.exe" x"#),
        vec![r"C:\Program Files\App\app.exe", "x"]
    );
}

#[test]
fn codex_mcp_sync_skips_existing_sections() {
    let existing = "[mcp_servers.node_repl]\ncommand = \"node_repl.exe\"\n";
    let servers = vec![
        json!({"name": "node_repl", "transport": r"C:\Tools\node_repl.exe", "env": {"NODE_ENV": "1"}}),
        json!({"name": "qt", "transport": "https://qt-docs-mcp.qt.io/mcp"}),
        json!({"name": "fs", "transport": "npx -y fs", "env": {"API_KEY": "x"}}),
    ];
    let merged = crate::agents::config_io::merge_mcp_servers_into_toml(
        "test-codex-mcp",
        "~/.codex/test-config.toml",
        existing,
        &servers,
    )
    .unwrap();
    let merged = merged.text;
    assert_eq!(merged.matches("[mcp_servers.node_repl]").count(), 1);
    assert!(merged.contains("[mcp_servers.qt]"));
    assert!(merged.contains("[mcp_servers.fs.env]"), "本地命令应写入 env：\n{}", merged);
    assert!(merged.contains("API_KEY = \"x\""));
    // 同名外部条目只补 env，不覆盖 Codex 自己的启动命令
    assert!(merged.contains("command = \"node_repl.exe\""));
    assert!(merged.contains("[mcp_servers.node_repl.env]"));
    assert!(merged.contains("NODE_ENV = \"1\""));
}

#[test]
fn mcp_env_is_written_and_scanned() {
    let servers = vec![json!({
        "name": "local",
        "transport": "cmd --flag",
        "env": {"A": "1"}
    })];
    let claude = crate::agents::config_io::render_json_mcp_map(
        &servers,
        crate::agents::config_io::JsonMcpFormat::Standard,
        None,
    )
    .unwrap();
    assert_eq!(claude["local"]["env"]["A"], json!("1"));
    let opencode = crate::agents::config_io::render_json_mcp_map(
        &servers,
        crate::agents::config_io::JsonMcpFormat::OpenCode,
        None,
    )
    .unwrap();
    assert_eq!(opencode["local"]["environment"]["A"], json!("1"));

    let toml = "[mcp_servers.node_repl]\ncommand = \"node.exe\"\nargs = []\n\n[mcp_servers.node_repl.env]\nFOO = \"bar\"\n";
    let scanned = crate::agents::config_io::scan_toml_mcp(toml);
    assert_eq!(scanned.len(), 1);
    assert_eq!(scanned[0]["transport"], json!("node.exe"));
    assert_eq!(scanned[0]["env"]["FOO"], json!("bar"));
}

#[test]
fn codex_build_config_preserves_user_sections() {
    let existing = r#"model = "o3"
model_provider = "providerdock"
model_catalog_json = "C:\\old\\catalog.json"

# user comment
[projects."/tmp"]
trust_level = "trusted"

[mcp_servers.user]
url = "https://example.com/mcp"
"#;
    let plan = AgentConfigPlan {
        agent_id: "codex".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "s1".into(),
            model_id: "gpt-x".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "s1".into(),
            model_id: "gpt-x".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let subs = vec![SubscriptionAccount {
        id: "s1".into(),
        provider_id: "custom".into(),
        name: "Custom".into(),
        endpoint: "https://api.custom.com/v1".into(),
        api_key: "sk-secret".into(),
        models: vec![],
        ..Default::default()
    }];
    let ctx = agents::PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };

    let out = crate::agents::codex::build_codex_config_from(existing, &ctx).unwrap();
    let doc: toml_edit::DocumentMut = out.parse().expect("生成的配置必须是合法 TOML");
    assert_eq!(doc["model_provider"].as_str(), Some("providerdock"));
    assert_eq!(doc["model"].as_str(), Some("gpt-x"));
    assert_eq!(out.matches("[model_providers.providerdock]").count(), 1);
    assert!(out.contains("# user comment"));
    assert!(out.contains("[projects.\"/tmp\"]"));
    assert!(out.contains("[mcp_servers.user]"));
}


#[test]
fn pi_agent_extension() {
    let reg = agents::registry();
    let pi = reg.get("pi").expect("pi agent 已注册");

    assert_eq!(pi.id(), "pi");
    assert_eq!(pi.icon_file(), "pi.svg");
    assert!(
        crate::icons::load_icon("pi.svg").is_some(),
        "pi.svg 图标应已注册加载"
    );
    assert_eq!(pi.default_ingress_protocol(), WireProtocol::OpenAiChat);

    let desc = pi.descriptor();
    assert_eq!(desc.id, "pi");
    assert_eq!(desc.display_name, "Pi");
    assert!(desc.supports_multi_provider);
    assert!(desc.primary_config_path.ends_with("models.json"));
    assert!(desc.skills_dir.ends_with("skills"));

    let plan = AgentConfigPlan {
        agent_id: "pi".into(),
        enabled: false,
        route_mode: "proxy".into(),
        gateway_port: 19191,
        bindings: vec![
            AgentBinding {
                sub_id: "s1".into(),
                model_id: "qwen3.8-27b".into(),
            },
            AgentBinding {
                sub_id: "s2".into(),
                model_id: "gpt-5".into(),
            },
        ],
        default_binding: AgentBinding {
            sub_id: "s1".into(),
            model_id: "qwen3.8-27b".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let subs = vec![
        SubscriptionAccount {
            id: "s1".into(),
            provider_id: "custom".into(),
            name: "ChatSub".into(),
            endpoint: "https://api.chat.com/v1".into(),
            api_key: "sk-chat".into(),
            protocol: "openai-completions".into(),
            models: vec![ModelSpec::new(
                "qwen3.8-27b",
                235,
                10,
                &["text", "image"],
                &["high"],
            )],
            ..Default::default()
        },
        SubscriptionAccount {
            id: "s2".into(),
            provider_id: "custom".into(),
            name: "RespSub".into(),
            endpoint: "https://api.resp.com/v1".into(),
            api_key: "sk-resp".into(),
            protocol: "openai-responses".into(),
            models: vec![ModelSpec::new("gpt-5", 400, 128, &["text"], &[])],
            ..Default::default()
        },
    ];
    let ctx = agents::PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };

    let preview = pi.preview_config(&ctx);
    let parsed: Value = serde_json::from_str(&preview).expect("preview 必须是合法 JSON");
    let pd = &parsed["providers"]["providerdock"];
    assert_eq!(pd["baseUrl"], "http://127.0.0.1:19191/route/pi/v1");
    assert_eq!(pd["api"], "openai-completions");
    assert_eq!(pd["apiKey"], "local-gateway-token");
    assert!(!preview.contains("sk-chat"));
    assert!(!preview.contains("sk-resp"));
    assert_eq!(pd["models"][0]["id"], "qwen3.8-27b");
    assert_eq!(pd["models"][1]["api"], "openai-responses");

    let clean_direct = agents::pi::build_models_json(
        &AgentConfigPlan {
            route_mode: "direct".into(),
            ..plan.clone()
        }
        .pipe_ctx(&subs),
        json!({}),
    );
    let direct_val: Value = serde_json::from_str(&clean_direct).unwrap();
    assert!(direct_val["providers"].get("providerdock").is_none());
    assert_eq!(
        direct_val["providers"]["s1"]["baseUrl"],
        "https://api.chat.com/v1"
    );
    assert_eq!(
        direct_val["providers"]["s2"]["api"],
        "openai-responses"
    );
}


#[test]
fn all_agents_reset_to_factory_default_in_temp_dirs() {
    let root = std::env::temp_dir().join(format!(
        "providerdock-reset-factory-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();

    // 0. 空目录校验：所有 reset_*_in 都不应为不存在的配置凭空创建目录或文件
    let empty = root.join("empty");
    let empty_bak = root.join("empty_bak");
    std::fs::create_dir_all(&empty).unwrap();
    agents::opencode::reset_opencode_in(&empty.join("oc"), &empty_bak).unwrap();
    agents::claude_code::reset_claude_code_in(&empty.join("cc/settings.json"), &empty_bak).unwrap();
    agents::claude_desktop::reset_claude_desktop_in(&empty.join("cd1"), &empty.join("cd3"), &empty_bak).unwrap();
    agents::codex::reset_codex_in(&empty.join("codex"), &empty_bak).unwrap();
    agents::omp::reset_omp_in(&empty.join("omp"), &empty_bak).unwrap();
    agents::pi::reset_pi_in(&empty.join("pi"), &empty.join("pi_desk"), &empty_bak).unwrap();
    agents::antigravity::reset_antigravity_in(&empty.join("ag"), &empty_bak).unwrap();
    agents::grok_build::reset_grok_build_in(&empty.join("grok/config.toml"), &empty_bak).unwrap();
    assert_eq!(std::fs::read_dir(&empty).unwrap().count(), 0);

    let backups = root.join("backups");
    let mk_bak = |key: &str, file: &str| {
        let p = backups.join(key).join(file);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "backup").unwrap();
    };

    // 1. OpenCode
    let oc = root.join("oc");
    std::fs::create_dir_all(&oc).unwrap();
    std::fs::write(oc.join("opencode.jsonc"), "{ \"providers\": {} }").unwrap();
    std::fs::write(oc.join("opencode.json"), "{ \"providers\": { \"providerdock\": {} } }").unwrap();
    mk_bak("opencode", "opencode.json.orig");
    mk_bak("opencode_prompt", "AGENTS.md.orig");
    agents::opencode::reset_opencode_in(&oc, &backups).unwrap();
    assert!(!oc.join("opencode.jsonc").exists());
    let oc_val: Value = serde_json::from_str(&std::fs::read_to_string(oc.join("opencode.json")).unwrap()).unwrap();
    assert_eq!(oc_val, json!({ "$schema": "https://opencode.ai/config.json" }));
    assert!(!backups.join("opencode").exists());
    assert!(!backups.join("opencode_prompt").exists());

    // 2. Claude Code
    let cc_set = root.join("cc/settings.json");
    std::fs::create_dir_all(cc_set.parent().unwrap()).unwrap();
    std::fs::write(&cc_set, "{ \"env\": { \"ANTHROPIC_BASE_URL\": \"http://127.0.0.1\" } }").unwrap();
    mk_bak("claude", "settings.json.orig");
    agents::claude_code::reset_claude_code_in(&cc_set, &backups).unwrap();
    assert_eq!(std::fs::read_to_string(&cc_set).unwrap(), "{}\n");
    assert!(!backups.join("claude").exists());

    // 3. Claude Desktop
    let cd_main = root.join("cd_main");
    let cd_p3p = root.join("cd_p3p");
    std::fs::create_dir_all(cd_main.clone()).unwrap();
    std::fs::create_dir_all(cd_p3p.join("configLibrary")).unwrap();
    std::fs::write(cd_main.join("claude_desktop_config.json"), r#"{"deploymentMode":"3p"}"#).unwrap();
    std::fs::write(cd_p3p.join("claude_desktop_config.json"), r#"{"deploymentMode":"3p"}"#).unwrap();
    std::fs::write(cd_p3p.join("configLibrary/00000000-0000-4000-8000-000000157210.json"), "{}").unwrap();
    std::fs::write(
        cd_p3p.join("configLibrary/_meta.json"),
        r#"{"appliedId":"00000000-0000-4000-8000-000000157210","entries":[{"id":"00000000-0000-4000-8000-000000157210","name":"ProviderDock"},{"id":"user-1","name":"User"}]}"#,
    ).unwrap();
    mk_bak("claude-desktop", "profile.orig");
    mk_bak("claude-desktop_main", "main.orig");
    agents::claude_desktop::reset_claude_desktop_in(&cd_main, &cd_p3p, &backups).unwrap();
    assert_eq!(std::fs::read_to_string(cd_main.join("claude_desktop_config.json")).unwrap(), "{}\n");
    assert_eq!(std::fs::read_to_string(cd_p3p.join("claude_desktop_config.json")).unwrap(), "{}\n");
    assert!(!cd_p3p.join("configLibrary/00000000-0000-4000-8000-000000157210.json").exists());
    let meta: Value = serde_json::from_str(&std::fs::read_to_string(cd_p3p.join("configLibrary/_meta.json")).unwrap()).unwrap();
    assert_eq!(meta["appliedId"], "user-1");
    assert_eq!(meta["entries"].as_array().unwrap().len(), 1);
    assert!(!backups.join("claude-desktop").exists());

    // 4. Codex (保留 OAuth tokens，移除 OPENAI_API_KEY)
    let codex = root.join("codex");
    std::fs::create_dir_all(&codex).unwrap();
    std::fs::write(codex.join("config.toml"), "model = \"gpt-5\"\n").unwrap();
    std::fs::write(codex.join("providerdock-model-catalog.json"), "{}").unwrap();
    std::fs::write(
        codex.join("auth.json"),
        r#"{"auth_mode":"chatgpt","OPENAI_API_KEY":"sk-x","tokens":{"access_token":"keep-me"}}"#,
    ).unwrap();
    mk_bak("codex", "config.toml.orig");
    mk_bak("codex_auth", "auth.json.orig");
    agents::codex::reset_codex_in(&codex, &backups).unwrap();
    assert_eq!(std::fs::read_to_string(codex.join("config.toml")).unwrap(), "");
    assert!(!codex.join("providerdock-model-catalog.json").exists());
    let codex_auth: Value = serde_json::from_str(&std::fs::read_to_string(codex.join("auth.json")).unwrap()).unwrap();
    assert!(codex_auth.get("OPENAI_API_KEY").is_none());
    assert_eq!(codex_auth["tokens"]["access_token"], "keep-me");
    assert!(!backups.join("codex").exists());

    // 5. omp
    let omp = root.join("omp");
    std::fs::create_dir_all(&omp).unwrap();
    std::fs::write(omp.join("models.yaml"), "providers: {}").unwrap();
    std::fs::write(omp.join("config.yml"), "modelRoles:\n  default: a/b\n").unwrap();
    std::fs::write(omp.join("mcp.json"), r#"{"mcpServers":{"x":{}}}"#).unwrap();
    mk_bak("omp", "models.yml.orig");
    agents::omp::reset_omp_in(&omp, &backups).unwrap();
    assert!(!omp.join("models.yaml").exists());
    assert_eq!(std::fs::read_to_string(omp.join("models.yml")).unwrap(), "providers: {}\n");
    assert_eq!(
        std::fs::read_to_string(omp.join("config.yml")).unwrap(),
        "modelRoles:\n  default: a/b\n"
    );
    let omp_mcp: Value = serde_json::from_str(&std::fs::read_to_string(omp.join("mcp.json")).unwrap()).unwrap();
    assert_eq!(omp_mcp, json!({ "mcpServers": {} }));
    assert!(!backups.join("omp").exists());

    // 6. Pi & Pi Desktop
    let pi_dir = root.join("pi");
    let pi_desk = root.join("pi_desk");
    std::fs::create_dir_all(&pi_dir).unwrap();
    std::fs::create_dir_all(&pi_desk).unwrap();
    std::fs::write(pi_dir.join("models.json"), r#"{"providers":{"providerdock":{}}}"#).unwrap();
    std::fs::write(pi_dir.join("settings.json"), r#"{"defaultProvider":"providerdock","theme":"dark"}"#).unwrap();
    std::fs::write(pi_dir.join("mcp.json"), r#"{"mcpServers":{"s":{}}}"#).unwrap();
    std::fs::write(pi_dir.join("auth.json"), r#"{"deepseek":{"key":"keep"}}"#).unwrap();
    std::fs::write(
        pi_desk.join("settings.json"),
        r#"{"piEngine":"auto","defaultProvider":"providerdock","defaultModel":"qwen","theme":"dark"}"#,
    ).unwrap();
    mk_bak("pi", "models.json.orig");
    mk_bak("pi_settings", "settings.json.orig");
    mk_bak("pi_desktop_settings", "settings.json.orig");
    agents::pi::reset_pi_in(&pi_dir, &pi_desk, &backups).unwrap();
    let pi_models: Value = serde_json::from_str(&std::fs::read_to_string(pi_dir.join("models.json")).unwrap()).unwrap();
    assert_eq!(pi_models, json!({ "providers": {} }));
    assert_eq!(std::fs::read_to_string(pi_dir.join("settings.json")).unwrap(), "{}\n");
    let pi_mcp: Value = serde_json::from_str(&std::fs::read_to_string(pi_dir.join("mcp.json")).unwrap()).unwrap();
    assert_eq!(pi_mcp, json!({ "mcpServers": {} }));
    assert!(pi_dir.join("auth.json").exists(), "auth.json 不得被删除");
    let desk_after: Value = serde_json::from_str(&std::fs::read_to_string(pi_desk.join("settings.json")).unwrap()).unwrap();
    assert!(desk_after["defaultProvider"].is_null());
    assert!(desk_after["defaultModel"].is_null());
    assert_eq!(desk_after["theme"], "dark");
    assert!(!backups.join("pi").exists());
    assert!(!backups.join("pi_settings").exists());
    assert!(!backups.join("pi_desktop_settings").exists());

    // Pi Desktop 为 omp 引擎时不触碰其 defaultProvider
    std::fs::write(
        pi_desk.join("settings.json"),
        r#"{"piEngine":"omp","defaultProvider":"omp-sub","defaultModel":"m"}"#,
    ).unwrap();
    agents::pi::reset_pi_in(&pi_dir, &pi_desk, &backups).unwrap();
    let desk_omp: Value = serde_json::from_str(&std::fs::read_to_string(pi_desk.join("settings.json")).unwrap()).unwrap();
    assert_eq!(desk_omp["defaultProvider"], "omp-sub");

    // 7. Antigravity
    let ag = root.join("ag");
    std::fs::create_dir_all(&ag).unwrap();
    std::fs::write(ag.join("config.json"), r#"{"gateway":{},"models":{}}"#).unwrap();
    std::fs::write(ag.join("mcp_config.json"), r#"{"mcpServers":{"x":{}}}"#).unwrap();
    mk_bak("antigravity", "config.json.orig");
    agents::antigravity::reset_antigravity_in(&ag, &backups).unwrap();
    assert_eq!(std::fs::read_to_string(ag.join("config.json")).unwrap(), "{}\n");
    let ag_mcp: Value = serde_json::from_str(&std::fs::read_to_string(ag.join("mcp_config.json")).unwrap()).unwrap();
    assert_eq!(ag_mcp, json!({ "mcpServers": {} }));
    assert!(!backups.join("antigravity").exists());

    // 8. Grok Build
    let grok = root.join("grok/config.toml");
    std::fs::create_dir_all(grok.parent().unwrap()).unwrap();
    std::fs::write(&grok, "[models]\ndefault = \"x\"\n").unwrap();
    mk_bak("grok-build", "config.toml.orig");
    agents::grok_build::reset_grok_build_in(&grok, &backups).unwrap();
    assert_eq!(std::fs::read_to_string(&grok).unwrap(), "");
    assert!(!backups.join("grok-build").exists());

    let _ = std::fs::remove_dir_all(&root);
}


#[test]
fn opencode_model_capabilities_modalities_and_reasoning() {
    // 1. spec 为空时也必须显式输出 capabilities（避免 OpenCode V2 回退成 ["text", "image"]）
    let empty_spec = agents::config_io::model_spec_to_opencode(None, "custom-text");
    assert_eq!(empty_spec["capabilities"]["input"], json!(["text"]));
    assert_eq!(
        empty_spec["capabilities"]["reasoning"],
        json!({ "supported": false })
    );

    // 2. 纯推理档位：不输出 toggle，effort 按标准顺序规范化去重
    let mut r_spec = ModelSpec::new(
        "glm-4.7",
        200,
        16,
        &["pdf", "text", "text"],
        &["high", "low", "medium"],
    );
    r_spec.display_name = "GLM 4.7".into();
    let r_val = agents::config_io::model_spec_to_opencode(Some(&r_spec), r_spec.display_name_for_user());
    assert_eq!(r_val["name"], "GLM 4.7");
    assert_eq!(r_val["capabilities"]["input"], json!(["text", "pdf"]));
    assert_eq!(
        r_val["capabilities"]["reasoning"],
        json!({
            "supported": true,
            "effort": ["low", "medium", "high"]
        })
    );
    assert!(r_val["capabilities"]["reasoning"].get("toggle").is_none());

    // 3. 含 "none" 时才输出 toggle = true，并把 "none" 从 effort 中剔除
    let toggle_spec = ModelSpec::new("qwen3", 128, 8, &["text", "audio"], &["high", "none", "low"]);
    let t_val = agents::config_io::model_spec_to_opencode(Some(&toggle_spec), "qwen3");
    assert_eq!(t_val["capabilities"]["input"], json!(["text", "audio"]));
    assert_eq!(
        t_val["capabilities"]["reasoning"],
        json!({
            "supported": true,
            "toggle": true,
            "effort": ["low", "high"]
        })
    );

    // 4. 内置预设校验：glm 的 glm-4.7 仅保留 ["text"]，opencode V2 预设全部使用标准模态名（无 MIME '/'）
    let glm_prov = providers::registry().get("glm").unwrap();
    let glm47 = glm_prov
        .descriptor()
        .default_models
        .into_iter()
        .find(|m| m.id == "glm-4.7")
        .unwrap();
    assert_eq!(glm47.input_modalities, vec!["text"]);

    let oc_prov = providers::registry().get("opencode").unwrap();
    let oc_defaults = oc_prov.descriptor().default_models;
    assert!(!oc_defaults.is_empty());
    for m in &oc_defaults {
        assert!(!m.input_modalities.is_empty());
        for md in &m.input_modalities {
            assert!(!md.contains('/'), "unexpected MIME modality {} in {}", md, m.id);
            assert!(
                matches!(md.as_str(), "text" | "image" | "audio" | "video" | "pdf"),
                "unexpected modality {} in {}",
                md,
                m.id
            );
        }
    }

    // 5. OpenCode 直连模式 provider package 与 endpoint 选择
    let mut gpt_spec = ModelSpec::new("gpt-5", 400, 128, &["text", "image"], &["low", "high"]);
    gpt_spec.display_name = "GPT 5".into();
    let subs = vec![
        SubscriptionAccount {
            id: "openai-official".into(),
            provider_id: "openai".into(),
            name: "OpenAI".into(),
            endpoint: "https://api.openai.com/v1".into(),
            api_key: "sk-1".into(),
            protocol: "openai-responses".into(),
            models: vec![gpt_spec.clone()],
            ..Default::default()
        },
        SubscriptionAccount {
            id: "openai-relay".into(),
            provider_id: "custom".into(),
            name: "Relay".into(),
            endpoint: "https://relay.example.com/v1".into(),
            api_key: "sk-2".into(),
            protocol: "openai-responses".into(),
            models: vec![gpt_spec],
            ..Default::default()
        },
        SubscriptionAccount {
            id: "anth".into(),
            provider_id: "anthropic".into(),
            name: "Anthropic".into(),
            endpoint: "https://api.anthropic.com/v1".into(),
            api_key: "sk-3".into(),
            protocol: "anthropic".into(),
            models: vec![ModelSpec::new("claude-sonnet-4-6", 200, 16, &["text", "image", "pdf"], &["low", "high"])],
            ..Default::default()
        },
    ];
    let plan = AgentConfigPlan {
        agent_id: "opencode".into(),
        enabled: false,
        route_mode: "direct".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding { sub_id: "openai-official".into(), model_id: "gpt-5".into() },
            AgentBinding { sub_id: "openai-relay".into(), model_id: "gpt-5".into() },
            AgentBinding { sub_id: "anth".into(), model_id: "claude-sonnet-4-6".into() },
        ],
        default_binding: AgentBinding { sub_id: "anth".into(), model_id: "claude-sonnet-4-6".into() },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let dir = std::env::temp_dir().join(format!("providerdock-oc-cap-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let ctx = agents::PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };
    let oc = agents::registry().get("opencode").unwrap();
    let rendered: Value = serde_json::from_str(&oc.preview_config(&ctx)).unwrap();
    assert_eq!(
        rendered["providers"]["openai-official"]["package"],
        "@opencode/ai/providers/openai/responses"
    );
    assert_eq!(
        rendered["providers"]["openai-relay"]["package"],
        "@opencode/ai/providers/openai-compatible/responses"
    );
    assert_eq!(
        rendered["providers"]["anth"]["package"],
        "@opencode/ai/providers/anthropic"
    );
    assert_eq!(
        rendered["providers"]["anth"]["settings"]["baseURL"],
        "https://api.anthropic.com"
    );
    assert_eq!(
        rendered["providers"]["openai-official"]["models"]["gpt-5"]["name"],
        "GPT 5 (OpenAI)"
    );

    // 6. add_models_to_sub 无缓存时兜底为 ["text"]（不默认带入 image）
    let mut empty_sub = subs[1].clone();
    empty_sub.models.clear();
    let app = crate::state::AppInner::new_in_memory(vec![empty_sub], vec![]);
    let msg = crate::ops::subscriptions::add_models_to_sub(&app, "openai-relay", &["custom-plain-model".into()]);
    assert!(msg.contains("添加 1 个模型"));
    let updated_sub = app.find_sub("openai-relay").unwrap();
    let added = updated_sub.models.iter().find(|m| m.id == "custom-plain-model").unwrap();
    assert_eq!(added.input_modalities, vec!["text"]);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opencode_jsonc_preserves_comments_and_foreign_entries() {
    let dir = std::env::temp_dir().join(format!("providerdock-opencode-jsonc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let oc_dir = dir.join(".config/opencode");
    std::fs::create_dir_all(&oc_dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let jsonc_path = oc_dir.join("opencode.jsonc");
    let json_path = oc_dir.join("opencode.json");
    std::fs::write(
        &jsonc_path,
        r#"{
  // header comment
  "$schema": "https://opencode.ai/config.json",
  /* block comment */
  "providers": {
    "custom-user": {
      "name": "User Custom",
      "package": "@opencode/ai/providers/openai-compatible",
    },
  },
  "mcp": {
    "servers": {
      "user-mcp": {
        "type": "local",
        "command": ["npx", "user-mcp"],
      },
    },
  },
}
"#,
    )
    .unwrap();
    std::fs::write(
        &json_path,
        r#"{
  "$schema": "https://opencode.ai/config.json",
  "providers": {
    "legacy-json-user": {
      "name": "Legacy JSON User",
      "package": "@opencode/ai/providers/openai-compatible"
    }
  }
}
"#,
    )
    .unwrap();

    let subs = vec![SubscriptionAccount {
        id: "sub-1".into(),
        provider_id: "deepseek".into(),
        name: "DeepSeek".into(),
        endpoint: "https://api.deepseek.com".into(),
        api_key: "sk-test".into(),
        protocol: "openai-chat".into(),
        models: vec![ModelSpec::new("deepseek-chat", 128, 8, &["text"], &[])],
        ..Default::default()
    }];
    let plan = AgentConfigPlan {
        agent_id: "opencode".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 19999,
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
    let ctx = agents::PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };

    let oc = agents::registry().get("opencode").unwrap();
    oc.setup(&ctx).unwrap();
    let after_setup = std::fs::read_to_string(&jsonc_path).unwrap();
    assert!(after_setup.contains("// header comment"), "lost line comment:\n{after_setup}");
    assert!(after_setup.contains("/* block comment */"), "lost block comment:\n{after_setup}");
    assert!(after_setup.contains("\"custom-user\""), "lost foreign provider:\n{after_setup}");
    assert!(after_setup.contains("\"providerdock\""), "missing providerdock:\n{after_setup}");
    let after_setup_json = std::fs::read_to_string(&json_path).unwrap();
    assert!(after_setup_json.contains("\"legacy-json-user\""), "lost json foreign provider:\n{after_setup_json}");
    assert!(after_setup_json.contains("\"providerdock\""), "missing providerdock in json:\n{after_setup_json}");

    oc.sync_mcp(&[json!({
        "name": "dock-mcp",
        "transport": "stdio",
        "command": "node",
        "args": ["server.js"],
        "enabled": true,
    })])
    .unwrap();
    let after_mcp = std::fs::read_to_string(&jsonc_path).unwrap();
    assert!(after_mcp.contains("// header comment"), "mcp sync lost comment:\n{after_mcp}");
    assert!(after_mcp.contains("\"user-mcp\""), "mcp sync lost user-mcp:\n{after_mcp}");
    assert!(after_mcp.contains("\"dock-mcp\""), "mcp sync missing dock-mcp:\n{after_mcp}");
    let after_mcp_json = std::fs::read_to_string(&json_path).unwrap();
    assert!(after_mcp_json.contains("\"dock-mcp\""), "mcp sync missing dock-mcp in json:\n{after_mcp_json}");

    // Remove .orig backups (keep mcp_owned metadata) to exercise in-place CST restore on both files
    let _ = std::fs::remove_file(agents::config_io::backup_file_path("opencode", &jsonc_path));
    let _ = std::fs::remove_file(agents::config_io::backup_file_path("opencode", &json_path));
    oc.restore().unwrap();
    let after_restore = std::fs::read_to_string(&jsonc_path).unwrap();
    assert!(after_restore.contains("// header comment"), "restore lost comment:\n{after_restore}");
    assert!(after_restore.contains("/* block comment */"), "restore lost block comment:\n{after_restore}");
    assert!(after_restore.contains("\"custom-user\""), "restore lost custom-user:\n{after_restore}");
    assert!(after_restore.contains("\"user-mcp\""), "restore lost user-mcp:\n{after_restore}");
    assert!(!after_restore.contains("\"providerdock\""), "restore left providerdock:\n{after_restore}");
    assert!(!after_restore.contains("\"dock-mcp\""), "restore left dock-mcp:\n{after_restore}");
    let after_restore_json = std::fs::read_to_string(&json_path).unwrap();
    assert!(after_restore_json.contains("\"legacy-json-user\""), "restore lost legacy-json-user:\n{after_restore_json}");
    assert!(!after_restore_json.contains("\"providerdock\""), "restore left providerdock in json:\n{after_restore_json}");
    assert!(!after_restore_json.contains("\"dock-mcp\""), "restore left dock-mcp in json:\n{after_restore_json}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn omp_preview_and_storage_heal_mime_modalities_to_text_image() {
    let dir = std::env::temp_dir().join(format!("providerdock-omp-mime-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let sub = SubscriptionAccount {
        id: "oc-go".into(),
        provider_id: "opencode".into(),
        name: "OpenCode Go".into(),
        endpoint: "https://opencode.ai/inference/go/openai/v1".into(),
        api_key: "sk-go".into(),
        models: vec![ModelSpec::new(
            "claude-haiku-5-5",
            1000,
            128,
            &["text", "image/jpeg", "image/png", "application/pdf", "video/mp4"],
            &["none", "low", "high", "max"],
        )],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "omp".into(),
        enabled: false,
        route_mode: "proxy".into(),
        gateway_port: 19090,
        bindings: vec![AgentBinding {
            sub_id: "oc-go".into(),
            model_id: "claude-haiku-5-5".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "oc-go".into(),
            model_id: "claude-haiku-5-5".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let subs = vec![sub.clone()];
    let ctx = agents::PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };
    let omp = agents::registry().get("omp").unwrap();
    let yml = omp.preview_config(&ctx);
    let parsed = yml.parse::<yaml_edit::Document>().unwrap();
    let model_node = parsed
        .as_mapping()
        .unwrap()
        .get_mapping("providers")
        .unwrap()
        .get_mapping("providerdock")
        .unwrap()
        .get_sequence("models")
        .unwrap()
        .get(0)
        .unwrap();
    let model = model_node.as_mapping().unwrap();
    let modalities: Vec<String> = model
        .get_sequence("input")
        .unwrap()
        .values()
        .filter_map(|s| s.as_scalar().map(|sc| sc.as_string()))
        .collect();
    assert_eq!(modalities, vec!["text", "image"], "got:\n{}", yml);
    assert!(!yml.contains("image/png"), "got:\n{}", yml);
    assert!(!yml.contains("image/jpeg"), "got:\n{}", yml);
    assert!(!yml.contains("pdf"), "got:\n{}", yml);
    assert!(!yml.contains("video"), "got:\n{}", yml);
    let efforts: Vec<String> = model
        .get_mapping("thinking")
        .unwrap()
        .get_sequence("efforts")
        .unwrap()
        .values()
        .filter_map(|s| s.as_scalar().map(|sc| sc.as_string()))
        .collect();
    assert_eq!(efforts, vec!["low", "high", "max"], "got:\n{}", yml);
    assert!(!efforts.iter().any(|e| e == "none"), "got:\n{}", yml);

    // 验证 SQLite 读取历史遗留 MIME 模态时自动自愈
    let db = crate::storage::Db::open_in_memory().unwrap();
    db.save_subscription(&sub).unwrap();
    db.set_raw_models_json(
        "oc-go",
        &serde_json::to_string(&json!([{
            "id": "claude-haiku-5-5",
            "contextLimitK": 1000,
            "maxOutputTokensK": 128,
            "inputModalities": ["text", "image/jpeg", "image/png", "application/pdf"],
            "reasoningLevels": ["high", "none", "low"]
        }]))
        .unwrap(),
    )
    .unwrap();
    let loaded = db.load_subscriptions().unwrap();
    let healed_sub = loaded.into_iter().find(|s| s.id == "oc-go").unwrap();
    assert_eq!(
        healed_sub.models[0].input_modalities,
        vec!["text", "image", "pdf"]
    );
    assert_eq!(
        healed_sub.models[0].reasoning_levels,
        vec!["none", "low", "high"]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn omp_preview_allows_audio_and_replaces_managed_provider() {
    let dir = std::env::temp_dir().join(format!(
        "providerdock-omp-legacy-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let omp_dir = dir.join(".omp").join("agent");
    std::fs::create_dir_all(&omp_dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    std::fs::write(
        omp_dir.join("models.yml"),
        concat!(
            "providers:\n",
            "  custom_foreign:\n",
            "    api: openai-completions\n",
            "    baseUrl: https://example.com/v1\n",
            "    apiKey: sk-foreign\n",
            "    models: []\n",
        ),
    )
    .unwrap();

    let sub = SubscriptionAccount {
        id: "oc-go".into(),
        provider_id: "opencode".into(),
        name: "OpenCode Go".into(),
        endpoint: "https://opencode.ai/inference/go/openai/v1".into(),
        api_key: "sk-go".into(),
        models: vec![ModelSpec::new(
            "omni-model",
            1000,
            128,
            &["text", "image/webp", "audio/mpeg", "video/mp4", "application/pdf"],
            &[],
        )],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "omp".into(),
        enabled: false,
        route_mode: "proxy".into(),
        gateway_port: 19090,
        bindings: vec![AgentBinding {
            sub_id: "oc-go".into(),
            model_id: "omni-model".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "oc-go".into(),
            model_id: "omni-model".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let subs = vec![sub];
    let ctx = agents::PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };
    let omp = agents::registry().get("omp").unwrap();
    let yml = omp.preview_config(&ctx);
    let parsed = yml.parse::<yaml_edit::Document>().unwrap();
    let providers = parsed.as_mapping().unwrap().get_mapping("providers").unwrap();
    assert!(providers.contains_key("custom_foreign"), "got:\n{}", yml);
    assert!(providers.contains_key("providerdock"), "got:\n{}", yml);

    let model = providers
        .get_mapping("providerdock")
        .unwrap()
        .get_sequence("models")
        .unwrap()
        .get(0)
        .unwrap();
    let modalities: Vec<String> = model
        .as_mapping()
        .unwrap()
        .get_sequence("input")
        .unwrap()
        .values()
        .filter_map(|s| s.as_scalar().map(|sc| sc.as_string()))
        .collect();
    assert_eq!(modalities, vec!["text", "image", "audio"], "got:\n{}", yml);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn claude_code_renders_model_picker_and_avoids_anthropic_model_override() {
    let cc = agents::registry().get("claude").unwrap();
    assert!(cc.descriptor().supports_multi_provider);

    let sub1 = SubscriptionAccount {
        id: "sub-a".into(),
        name: "Provider A".into(),
        provider_id: "openai-compat".into(),
        api_key: "sk-a".into(),
        endpoint: "https://a.example.com".into(),
        models: vec![
            ModelSpec {
                display_name: "Qwen Next".into(),
                ..ModelSpec::new("qwen-next", 128, 16, &["text"], &["medium", "high"])
            },
            ModelSpec::new("glm-5.4", 128, 16, &["text"], &[]),
        ],
        ..Default::default()
    };
    let sub2 = SubscriptionAccount {
        id: "sub-b".into(),
        name: "Provider B".into(),
        provider_id: "anthropic".into(),
        api_key: "sk-b".into(),
        endpoint: "https://b.example.com".into(),
        models: vec![
            ModelSpec::new("claude-sonnet-4-6", 200, 16, &["text"], &["high"]),
            // 同名模型不应在 modelPicker 中重复出现
            ModelSpec::new("glm-5.4", 128, 16, &["text"], &[]),
        ],
        ..Default::default()
    };
    let subs = vec![sub1, sub2];
    let plan = AgentConfigPlan {
        agent_id: "claude".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding {
                sub_id: "sub-a".into(),
                model_id: "qwen-next".into(),
            },
            AgentBinding {
                sub_id: "sub-a".into(),
                model_id: "glm-5.4".into(),
            },
            AgentBinding {
                sub_id: "sub-b".into(),
                model_id: "claude-sonnet-4-6".into(),
            },
            AgentBinding {
                sub_id: "sub-b".into(),
                model_id: "glm-5.4".into(),
            },
        ],
        default_binding: AgentBinding {
            sub_id: "sub-a".into(),
            model_id: "qwen-next".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let ctx = agents::PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };

    // 模拟已有 settings.json：包含历史 ANTHROPIC_MODEL 与用户其他设置
    let existing = json!({
        "theme": "auto",
        "env": {
            "ANTHROPIC_MODEL": "old-model",
            "DISABLE_TELEMETRY": "1"
        }
    });
    let rendered: Value =
        serde_json::from_str(&agents::claude_code::render_claude_code_settings(&ctx, existing))
            .unwrap();

    assert_eq!(rendered["theme"], "auto");
    assert_eq!(rendered["model"], "qwen-next");
    assert!(rendered["env"].get("ANTHROPIC_MODEL").is_none());
    assert_eq!(rendered["env"]["DISABLE_TELEMETRY"], "1");
    assert_eq!(
        rendered["env"]["ANTHROPIC_BASE_URL"],
        "http://127.0.0.1:18080/route/claude"
    );
    assert_eq!(rendered["env"]["ANTHROPIC_DEFAULT_SONNET_MODEL"], "qwen-next");
    assert_eq!(rendered["env"]["ANTHROPIC_DEFAULT_OPUS_MODEL"], "qwen-next");
    assert_eq!(rendered["env"]["ANTHROPIC_DEFAULT_HAIKU_MODEL"], "qwen-next");

    assert_eq!(rendered["modelPicker"]["replaceBuiltInOptions"], true);
    let opts = rendered["modelPicker"]["options"].as_array().unwrap();
    assert_eq!(opts.len(), 4);
    assert_eq!(opts[0]["model"], "qwen-next");
    assert_eq!(opts[0]["label"], "Qwen Next (Provider A)");
    assert_eq!(opts[0]["description"], "Provider A · qwen-next");
    assert_eq!(opts[0]["behavesAs"], "claude-sonnet-4-6");

    assert_eq!(opts[1]["model"], "glm-5.4@provider-a");
    assert_eq!(opts[1]["label"], "glm-5.4 (Provider A)");
    assert_eq!(opts[1]["description"], "Provider A · glm-5.4");
    assert!(opts[1].get("behavesAs").is_none());

    assert_eq!(opts[2]["model"], "claude-sonnet-4-6");
    assert!(opts[2].get("behavesAs").is_none());

    assert_eq!(opts[3]["model"], "glm-5.4@provider-b");
    assert_eq!(opts[3]["label"], "glm-5.4 (Provider B)");
    assert_eq!(opts[3]["description"], "Provider B · glm-5.4");
    assert!(opts[3].get("behavesAs").is_none());

    // direct 模式仅保留默认订阅下的模型
    let mut direct_plan = plan.clone();
    direct_plan.route_mode = "direct".into();
    let direct_ctx = agents::PlanCtx {
        plan: &direct_plan,
        subscriptions: &subs,
    };
    let direct_rendered: Value = serde_json::from_str(
        &agents::claude_code::render_claude_code_settings(&direct_ctx, json!({})),
    )
    .unwrap();
    let direct_opts = direct_rendered["modelPicker"]["options"].as_array().unwrap();
    assert_eq!(direct_opts.len(), 2);
    assert_eq!(direct_opts[0]["model"], "qwen-next");
    assert_eq!(direct_opts[1]["model"], "glm-5.4");
}

#[test]
fn all_agents_preserve_exact_model_display_name() {
    let dir = std::env::temp_dir().join(format!(
        "providerdock-exact-model-display-name-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let mut qwen_spec = ModelSpec::new("qwen-next", 512, 128, &["text", "image"], &["low", "high"]);
    qwen_spec.display_name = "qwen4 35b a3b".into();
    let plain_spec = ModelSpec::new("glm-5.4", 128, 16, &["text"], &[]);

    let subs = vec![SubscriptionAccount {
        id: "custom_959e77".into(),
        provider_id: "custom".into(),
        name: "富德数智".into(),
        endpoint: "https://newapi.example.com/v1".into(),
        api_key: "sk-test".into(),
        models: vec![qwen_spec, plain_spec],
        ..Default::default()
    }];

    let mk_plan = |agent_id: &str, route_mode: &str| AgentConfigPlan {
        agent_id: agent_id.into(),
        enabled: true,
        route_mode: route_mode.into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding {
                sub_id: "custom_959e77".into(),
                model_id: "qwen-next".into(),
            },
            AgentBinding {
                sub_id: "custom_959e77".into(),
                model_id: "glm-5.4".into(),
            },
        ],
        default_binding: AgentBinding {
            sub_id: "custom_959e77".into(),
            model_id: "qwen-next".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };

    // 1. OpenCode (proxy + direct)
    let oc = agents::registry().get("opencode").unwrap();
    for mode in ["proxy", "direct"] {
        let plan = mk_plan("opencode", mode);
        let ctx = agents::PlanCtx { plan: &plan, subscriptions: &subs };
        let v: Value = serde_json::from_str(&oc.preview_config(&ctx)).unwrap();
        let prov_key = if mode == "proxy" { "providerdock" } else { "custom_959e77" };
        assert_eq!(v["providers"][prov_key]["models"]["qwen-next"]["name"], "qwen4 35b a3b (富德数智)");
        assert_eq!(v["providers"][prov_key]["models"]["glm-5.4"]["name"], "glm-5.4 (富德数智)");
    }

    // 2. omp (proxy + direct): 合法 YAML 且保持原样显示名称
    let omp = agents::registry().get("omp").unwrap();
    for mode in ["proxy", "direct"] {
        let plan = mk_plan("omp", mode);
        let ctx = agents::PlanCtx { plan: &plan, subscriptions: &subs };
        let yml = omp.preview_config(&ctx);
        let parsed = yml.parse::<yaml_edit::Document>().unwrap();
        let prov_key = if mode == "proxy" { "providerdock" } else { "custom_959e77" };
        let models = parsed
            .as_mapping()
            .unwrap()
            .get_mapping("providers")
            .unwrap()
            .get_mapping(prov_key)
            .unwrap()
            .get_sequence("models")
            .unwrap();
        let pairs: Vec<(String, String)> = models
            .values()
            .map(|m| {
                let map = m.as_mapping().unwrap();
                (
                    map.get("id").unwrap().as_scalar().unwrap().as_string(),
                    map.get("name").unwrap().as_scalar().unwrap().as_string(),
                )
            })
            .collect();
        assert_eq!(
            pairs,
            vec![
                ("qwen-next".to_string(), "qwen4 35b a3b (富德数智)".to_string()),
                ("glm-5.4".to_string(), "glm-5.4 (富德数智)".to_string()),
            ],
            "got:\n{}",
            yml
        );
        assert!(yml.contains("qwen4 35b a3b (富德数智)"), "got:\n{}", yml);
    }

    // 3. Pi (proxy + direct)
    let pi = agents::registry().get("pi").unwrap();
    for mode in ["proxy", "direct"] {
        let plan = mk_plan("pi", mode);
        let ctx = agents::PlanCtx { plan: &plan, subscriptions: &subs };
        let v: Value = serde_json::from_str(&pi.preview_config(&ctx)).unwrap();
        let prov_key = if mode == "proxy" { "providerdock" } else { "custom_959e77" };
        let models = v["providers"][prov_key]["models"].as_array().unwrap();
        assert_eq!(models[0]["name"], "qwen4 35b a3b (富德数智)");
        assert_eq!(models[1]["name"], "glm-5.4 (富德数智)");
    }

    // 4. Grok Build (proxy + direct)
    let gb = agents::registry().get("grok-build").unwrap();
    for mode in ["proxy", "direct"] {
        let plan = mk_plan("grok-build", mode);
        let ctx = agents::PlanCtx { plan: &plan, subscriptions: &subs };
        let doc: toml_edit::DocumentMut = gb.preview_config(&ctx).parse().unwrap();
        assert_eq!(doc["model"]["providerdock-1-1"]["name"].as_str(), Some("qwen4 35b a3b (富德数智)"));
        assert_eq!(doc["model"]["providerdock-2-2"]["name"].as_str(), Some("glm-5.4 (富德数智)"));
    }

    // 5. Antigravity (proxy + direct)
    let ag = agents::registry().get("antigravity").unwrap();
    for mode in ["proxy", "direct"] {
        let plan = mk_plan("antigravity", mode);
        let ctx = agents::PlanCtx { plan: &plan, subscriptions: &subs };
        let v: Value = serde_json::from_str(&ag.preview_config(&ctx)).unwrap();
        let list = v["models"]["list"].as_array().unwrap();
        assert_eq!(list[0]["displayName"], "qwen4 35b a3b (富德数智)");
        assert_eq!(list[1]["displayName"], "glm-5.4 (富德数智)");
    }

    // 6. Claude Desktop
    let cd = agents::registry().get("claude-desktop").unwrap();
    let cd_plan = mk_plan("claude-desktop", "proxy");
    let cd_ctx = agents::PlanCtx { plan: &cd_plan, subscriptions: &subs };
    let cd_v: Value = serde_json::from_str(&cd.preview_config(&cd_ctx)).unwrap();
    assert_eq!(cd_v["inferenceModels"][0]["labelOverride"], "qwen4 35b a3b (富德数智)");
    assert_eq!(cd_v["inferenceModels"][1]["labelOverride"], "glm-5.4 (富德数智)");

    // 7. Claude Code
    let cc = agents::registry().get("claude").unwrap();
    let cc_plan = mk_plan("claude", "proxy");
    let cc_ctx = agents::PlanCtx { plan: &cc_plan, subscriptions: &subs };
    let cc_v: Value = serde_json::from_str(&cc.preview_config(&cc_ctx)).unwrap();
    assert_eq!(cc_v["modelPicker"]["options"][0]["label"], "qwen4 35b a3b (富德数智)");
    assert_eq!(cc_v["modelPicker"]["options"][1]["label"], "glm-5.4 (富德数智)");

    // 8. Codex model catalog
    let codex = agents::registry().get("codex").unwrap();
    let codex_plan = mk_plan("codex", "proxy");
    let codex_ctx = agents::PlanCtx { plan: &codex_plan, subscriptions: &subs };
    codex.setup(&codex_ctx).unwrap();
    let catalog: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join(".codex/providerdock-model-catalog.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(catalog["models"][0]["display_name"], "qwen4 35b a3b (富德数智)");
    assert_eq!(catalog["models"][1]["display_name"], "glm-5.4 (富德数智)");

    // 9. Gateway /v1/models
    let local_resp = oc
        .handle_local_endpoint("GET", "/v1/models", b"", &subs, Some(&mk_plan("opencode", "proxy")))
        .unwrap();
    let local_json: Value = serde_json::from_slice(&local_resp.body).unwrap();
    assert_eq!(local_json["data"][0]["display_name"], "qwen4 35b a3b (富德数智)");
    assert_eq!(local_json["data"][1]["display_name"], "glm-5.4 (富德数智)");

    let _ = std::fs::remove_dir_all(&dir);
}

fn test_bridge_exe() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        std::path::PathBuf::from(r"C:\Program Files\ProviderDock\ProviderDock.exe")
    }
    #[cfg(not(windows))]
    {
        std::path::PathBuf::from("/Applications/ProviderDock.app/Contents/MacOS/ProviderDock")
    }
}

#[test]
fn claude_desktop_mcp_bridges_remote_and_keeps_local_stdio() {
    let exe = test_bridge_exe();
    let servers = vec![
        json!({
            "name": "local-fs",
            "transport": "npx -y @modelcontextprotocol/server-filesystem /tmp",
            "env": { "FS_ROOT": "/tmp" }
        }),
        json!({
            "name": "tavily",
            "transport": "https://mcp.tavily.com/mcp/",
            "headers": { "Authorization": "Bearer tvly-secret" }
        }),
    ];

    let cd_map = agents::config_io::render_json_mcp_map(
        &servers,
        agents::config_io::JsonMcpFormat::ClaudeDesktopStdio,
        Some(&exe),
    )
    .unwrap();
    // Local stdio: no redundant type/enabled, keeps command/args/env
    assert_eq!(cd_map["local-fs"]["command"], json!("npx"));
    assert_eq!(
        cd_map["local-fs"]["args"],
        json!(["-y", "@modelcontextprotocol/server-filesystem", "/tmp"])
    );
    assert_eq!(cd_map["local-fs"]["env"]["FS_ROOT"], json!("/tmp"));
    assert!(cd_map["local-fs"].get("type").is_none());
    assert!(cd_map["local-fs"].get("enabled").is_none());

    // Remote URL: bridged to ProviderDock mcp-bridge with version marker and env-backed header
    assert_eq!(
        cd_map["tavily"]["command"],
        json!(exe.to_string_lossy().to_string())
    );
    let args = cd_map["tavily"]["args"].as_array().unwrap();
    assert_eq!(args[0], json!("mcp-bridge"));
    assert!(args
        .windows(2)
        .any(|w| w[0] == "--providerdock-bridge-version" && w[1] == "1"));
    assert!(args
        .windows(2)
        .any(|w| w[0] == "--url" && w[1] == "https://mcp.tavily.com/mcp/"));
    assert!(args
        .windows(2)
        .any(|w| w[0] == "--header-env" && w[1] == "Authorization=MCP_HEADER_AUTHORIZATION"));
    assert_eq!(
        cd_map["tavily"]["env"]["MCP_HEADER_AUTHORIZATION"],
        json!("Bearer tvly-secret")
    );
    assert!(cd_map["tavily"].get("type").is_none());
    assert!(cd_map["tavily"].get("enabled").is_none());

    // Standard & OpenCode keep native remote URL formats
    let std_map = agents::config_io::render_json_mcp_map(
        &servers,
        agents::config_io::JsonMcpFormat::Standard,
        None,
    )
    .unwrap();
    assert_eq!(std_map["tavily"]["type"], json!("http"));
    assert_eq!(std_map["tavily"]["url"], json!("https://mcp.tavily.com/mcp/"));
    assert_eq!(
        std_map["tavily"]["headers"]["Authorization"],
        json!("Bearer tvly-secret")
    );

    let oc_map = agents::config_io::render_json_mcp_map(
        &servers,
        agents::config_io::JsonMcpFormat::OpenCode,
        None,
    )
    .unwrap();
    assert_eq!(oc_map["tavily"]["type"], json!("remote"));
    assert_eq!(oc_map["tavily"]["url"], json!("https://mcp.tavily.com/mcp/"));
}

#[test]
fn claude_desktop_bridge_scan_roundtrip() {
    let dir = std::env::temp_dir().join(format!("providerdock-cd-scan-rt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let cfg = dir.join("claude_desktop_config.json");
    let exe = test_bridge_exe();
    let servers = vec![
        json!({
            "name": "tavily",
            "transport": "https://mcp.tavily.com/mcp/",
            "headers": {
                "Authorization": "Bearer tvly-123",
                "X-Tenant": "acme"
            }
        }),
        json!({
            "name": "legacy-remote",
            "transport": "sse https://mcp.legacy.dev/events",
            "headers": { "X-Api-Key": "k-999" }
        }),
        json!({
            "name": "local-tool",
            "transport": "uvx mcp-server-git",
            "env": { "GIT_DIR": "/repo" }
        }),
    ];

    agents::config_io::merge_json_mcp_and_write_preserving(
        "claude-desktop",
        &cfg.to_string_lossy(),
        "mcpServers",
        &servers,
        agents::config_io::JsonMcpFormat::ClaudeDesktopStdio,
        Some(&exe),
    )
    .unwrap();

    let scanned = agents::config_io::read_json_mcp(&cfg.to_string_lossy(), "mcpServers");
    assert_eq!(scanned.len(), 3, "scanned={:?}", scanned);

    let tavily = scanned.iter().find(|s| s["name"] == "tavily").unwrap();
    assert_eq!(tavily["transport"], json!("https://mcp.tavily.com/mcp/"));
    assert_eq!(tavily["headers"]["Authorization"], json!("Bearer tvly-123"));
    assert_eq!(tavily["headers"]["X-Tenant"], json!("acme"));
    assert_eq!(tavily["env"], json!({}));

    let legacy = scanned
        .iter()
        .find(|s| s["name"] == "legacy-remote")
        .unwrap();
    assert_eq!(
        legacy["transport"],
        json!("sse https://mcp.legacy.dev/events")
    );
    assert_eq!(legacy["headers"]["X-Api-Key"], json!("k-999"));
    assert_eq!(legacy["env"], json!({}));

    let local = scanned.iter().find(|s| s["name"] == "local-tool").unwrap();
    assert_eq!(local["transport"], json!("uvx mcp-server-git"));
    assert_eq!(local["env"]["GIT_DIR"], json!("/repo"));
    assert_eq!(local["headers"], json!({}));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn claude_desktop_bridge_scan_requires_unique_marker() {
    let dir = std::env::temp_dir().join(format!("providerdock-cd-marker-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let cfg = dir.join("claude_desktop_config.json");
    std::fs::write(
        &cfg,
        json!({
            "mcpServers": {
                "user-custom-bridge": {
                    "command": "foo",
                    "args": ["mcp-bridge", "--url", "https://user.example.com/mcp"],
                    "env": { "TOKEN": "1" }
                },
                "broken-marked-bridge": {
                    "command": "/Applications/ProviderDock.app/Contents/MacOS/ProviderDock",
                    "args": [
                        "mcp-bridge",
                        "--providerdock-bridge-version",
                        "1",
                        "--url",
                        "https://broken.example.com/mcp",
                        "--header-env",
                        "Authorization=MCP_HEADER_AUTHORIZATION"
                    ],
                    "env": {}
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    let scanned = agents::config_io::read_json_mcp(&cfg.to_string_lossy(), "mcpServers");
    // user-custom-bridge has no marker -> treated as regular local stdio command
    assert_eq!(scanned.len(), 1, "scanned={:?}", scanned);
    assert_eq!(scanned[0]["name"], json!("user-custom-bridge"));
    assert_eq!(
        scanned[0]["transport"],
        json!("foo mcp-bridge --url https://user.example.com/mcp")
    );
    // broken-marked-bridge is skipped cleanly without creating incomplete remote entry

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn claude_desktop_owned_manifest_separates_1p_and_3p() {
    let dir =
        std::env::temp_dir().join(format!("providerdock-cd-manifests-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let exe = test_bridge_exe();
    let cfg_1p = dir.join("Claude").join("claude_desktop_config.json");
    let cfg_3p = dir.join("Claude-3p").join("claude_desktop_config.json");
    std::fs::create_dir_all(cfg_1p.parent().unwrap()).unwrap();
    std::fs::create_dir_all(cfg_3p.parent().unwrap()).unwrap();
    std::fs::write(&cfg_1p, "{}").unwrap();
    std::fs::write(&cfg_3p, "{}").unwrap();

    let m_1p = agents::config_io::mcp_owned_manifest_path("claude-desktop", &cfg_1p.to_string_lossy());
    let m_3p = agents::config_io::mcp_owned_manifest_path("claude-desktop", &cfg_3p.to_string_lossy());
    assert_ne!(m_1p, m_3p, "1p and 3p manifests must not collide");

    agents::config_io::merge_json_mcp_and_write_preserving(
        "claude-desktop",
        &cfg_1p.to_string_lossy(),
        "mcpServers",
        &[json!({"name": "srv-1p", "transport": "https://one.example.com/mcp", "headers": {}})],
        agents::config_io::JsonMcpFormat::ClaudeDesktopStdio,
        Some(&exe),
    )
    .unwrap();
    agents::config_io::merge_json_mcp_and_write_preserving(
        "claude-desktop",
        &cfg_3p.to_string_lossy(),
        "mcpServers",
        &[json!({"name": "srv-3p", "transport": "https://three.example.com/mcp", "headers": {}})],
        agents::config_io::JsonMcpFormat::ClaudeDesktopStdio,
        Some(&exe),
    )
    .unwrap();

    // Removing owned entries from 1p must leave 3p untouched and vice versa
    agents::config_io::remove_owned_mcp_entries(
        "claude-desktop",
        &cfg_1p.to_string_lossy(),
        "mcpServers",
    )
    .unwrap();
    let after_1p: Value = serde_json::from_str(&std::fs::read_to_string(&cfg_1p).unwrap()).unwrap();
    let after_3p: Value = serde_json::from_str(&std::fs::read_to_string(&cfg_3p).unwrap()).unwrap();
    assert!(after_1p["mcpServers"].get("srv-1p").is_none());
    assert!(after_3p["mcpServers"].get("srv-3p").is_some());

    // Legacy single-file manifest is NOT deleted when both 1p and 3p exist on disk
    let legacy_path = crate::paths::backups_dir()
        .join("claude-desktop")
        .join("claude_desktop_config.json.mcp_owned.json");
    std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
    std::fs::write(&legacy_path, r#"["legacy-srv"]"#).unwrap();
    let p1 = crate::agents::claude_desktop::claude_desktop_config_path_for(false);
    let p3 = crate::agents::claude_desktop::claude_desktop_config_path_for(true);
    std::fs::create_dir_all(p1.parent().unwrap()).unwrap();
    std::fs::create_dir_all(p3.parent().unwrap()).unwrap();
    std::fs::write(&p1, r#"{"mcpServers":{"legacy-srv":{"command":"x"}}}"#).unwrap();
    std::fs::write(&p3, r#"{"mcpServers":{"legacy-srv":{"command":"y"}}}"#).unwrap();
    let _ = agents::config_io::read_mcp_owned_entries("claude-desktop", &p1.to_string_lossy());
    assert!(
        legacy_path.is_file(),
        "ambiguous legacy manifest must be preserved"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn claude_desktop_restore_preserves_user_modified_same_name_entry() {
    let dir =
        std::env::temp_dir().join(format!("providerdock-cd-fingerprint-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let exe = test_bridge_exe();
    let cfg = dir.join("claude_desktop_config.json");
    agents::config_io::merge_json_mcp_and_write_preserving(
        "claude-desktop",
        &cfg.to_string_lossy(),
        "mcpServers",
        &[
            json!({"name": "tavily", "transport": "https://mcp.tavily.com/mcp/", "headers": {}}),
            json!({"name": "unmodified", "transport": "npx -y @upstash/context7-mcp", "env": {}}),
        ],
        agents::config_io::JsonMcpFormat::ClaudeDesktopStdio,
        Some(&exe),
    )
    .unwrap();

    // User manually modifies "tavily" on disk
    let mut disk: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
    disk["mcpServers"]["tavily"] = json!({"command": "my-custom-tavily", "args": ["--local"]});
    std::fs::write(&cfg, serde_json::to_string_pretty(&disk).unwrap()).unwrap();

    // Unchecking / removing via remove_owned_mcp_entries must preserve user-modified "tavily"
    // while removing unmodified ProviderDock-owned "unmodified"
    agents::config_io::remove_owned_mcp_entries(
        "claude-desktop",
        &cfg.to_string_lossy(),
        "mcpServers",
    )
    .unwrap();

    let after: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
    assert_eq!(
        after["mcpServers"]["tavily"],
        json!({"command": "my-custom-tavily", "args": ["--local"]})
    );
    assert!(after["mcpServers"].get("unmodified").is_none());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn background_probe_interception_is_opt_in_for_claude_desktop_and_antigravity() {
    let reg = agents::registry();
    let enabled_ids: Vec<&str> = reg
        .all()
        .iter()
        .filter(|a| a.supports_auxiliary_model_lock())
        .map(|a| a.id())
        .collect();
    assert_eq!(enabled_ids.len(), 2);
    assert!(enabled_ids.contains(&"claude-desktop"));
    assert!(enabled_ids.contains(&"antigravity"));
}

#[test]
fn all_registered_agents_classify_availability_probes_consistently() {
    let reg = agents::registry();
    let availability_probe = json!({
        "model": "glm-5.3",
        "max_tokens": 1,
        "stream": false,
        "system": [{"type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.345"}],
        "messages": [{"role": "user", "content": [{"type": "text", "text": "quota"}]}]
    });
    let chat_availability_probe = json!({
        "model": "glm-5.3",
        "max_completion_tokens": 1,
        "messages": [
            {"role": "system", "content": "health"},
            {"role": "user", "content": "hi"}
        ]
    });
    let title_probe = json!({
        "model": "glm-5.3",
        "max_tokens": 64,
        "messages": [{"role": "user", "content": "generate a title"}]
    });

    for agent in reg.all() {
        let locked = AgentConfigPlan {
            agent_id: agent.id().to_string(),
            enabled: true,
            route_mode: "proxy".into(),
            gateway_port: 18080,
            bindings: vec![],
            default_binding: AgentBinding::default(),
            lock_auxiliary_model: true,
            env: Default::default(),
            thinking_fallback_direction: Default::default(),
        };
        let anth_cls = agent.classify_background_probe(
            &availability_probe,
            320,
            crate::model::WireProtocol::Anthropic,
            Some(&locked),
        );
        let chat_cls = agent.classify_background_probe(
            &chat_availability_probe,
            256,
            crate::model::WireProtocol::OpenAiChat,
            Some(&locked),
        );
        let title_cls = agent.classify_background_probe(
            &title_probe,
            192,
            crate::model::WireProtocol::OpenAiChat,
            Some(&locked),
        );
        let off = AgentConfigPlan {
            lock_auxiliary_model: false,
            ..locked.clone()
        };
        assert!(
            agent
                .classify_background_probe(
                    &title_probe,
                    192,
                    crate::model::WireProtocol::OpenAiChat,
                    Some(&off),
                )
                .is_none(),
            "agent={} intercepted while the switch is off",
            agent.id()
        );
        if agent.supports_auxiliary_model_lock() {
            assert_eq!(
                anth_cls,
                Some(agents::BackgroundProbeKind::ModelAvailabilityCheck),
                "agent={} failed anthropic availability probe classification",
                agent.id()
            );
            assert_eq!(
                chat_cls,
                Some(agents::BackgroundProbeKind::ModelAvailabilityCheck),
                "agent={} failed openai availability probe classification",
                agent.id()
            );
            assert_eq!(
                title_cls,
                Some(agents::BackgroundProbeKind::BackgroundTask),
                "agent={} failed title background task classification",
                agent.id()
            );
        } else {
            assert_eq!(anth_cls, None, "agent={} should not intercept", agent.id());
            assert_eq!(chat_cls, None, "agent={} should not intercept", agent.id());
            assert_eq!(title_cls, None, "agent={} should not intercept", agent.id());
        }
    }
}

#[test]
fn proxy_mode_disambiguates_duplicate_model_ids_across_agents() {
    let dir = std::env::temp_dir().join(format!("providerdock-disambiguate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);
    let subs = vec![
        SubscriptionAccount {
            id: "sub_zhipu".into(),
            provider_id: "glm".into(),
            name: "Zhipu".into(),
            endpoint: "https://open.bigmodel.cn/api/paas/v4".into(),
            models: vec![ModelSpec::new("glm-5.3", 200, 16, &["text"], &[])],
            ..Default::default()
        },
        SubscriptionAccount {
            id: "sub_or".into(),
            provider_id: "custom".into(),
            name: "OpenRouter".into(),
            endpoint: "https://openrouter.ai/api/v1".into(),
            models: vec![ModelSpec::new("glm-5.3", 200, 16, &["text"], &[])],
            ..Default::default()
        },
    ];
    let make_plan = |agent_id: &str| AgentConfigPlan {
        agent_id: agent_id.into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding {
                sub_id: "sub_zhipu".into(),
                model_id: "glm-5.3".into(),
            },
            AgentBinding {
                sub_id: "sub_or".into(),
                model_id: "glm-5.3".into(),
            },
        ],
        default_binding: AgentBinding {
            sub_id: "sub_or".into(),
            model_id: "glm-5.3".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };

    let reg = agents::registry();

    // OpenCode: JSON map keyed by model id
    let oc_plan = make_plan("opencode");
    let oc_text = reg.get("opencode").unwrap().preview_config(&agents::PlanCtx {
        plan: &oc_plan,
        subscriptions: &subs,
    });
    let oc_json: Value = serde_json::from_str(&oc_text).unwrap();
    let oc_models = oc_json["providers"]["providerdock"]["models"]
        .as_object()
        .unwrap();
    assert!(oc_models.contains_key("glm-5.3@zhipu"));
    assert!(oc_models.contains_key("glm-5.3@openrouter"));
    assert_eq!(oc_json["model"], "providerdock/glm-5.3@openrouter");

    // Claude Code: modelPicker options & default model
    let cc_plan = make_plan("claude");
    let cc_text = reg.get("claude").unwrap().preview_config(&agents::PlanCtx {
        plan: &cc_plan,
        subscriptions: &subs,
    });
    let cc_json: Value = serde_json::from_str(&cc_text).unwrap();
    let cc_models: Vec<&str> = cc_json["modelPicker"]["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["model"].as_str().unwrap())
        .collect();
    assert_eq!(cc_models, vec!["glm-5.3@zhipu", "glm-5.3@openrouter"]);
    assert_eq!(cc_json["model"], "glm-5.3@openrouter");

    // Pi: models array under providerdock
    let pi_plan = make_plan("pi");
    let pi_text = reg.get("pi").unwrap().preview_config(&agents::PlanCtx {
        plan: &pi_plan,
        subscriptions: &subs,
    });
    let pi_json: Value = serde_json::from_str(&pi_text).unwrap();
    let pi_ids: Vec<&str> = pi_json["providers"]["providerdock"]["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(pi_ids, vec!["glm-5.3@zhipu", "glm-5.3@openrouter"]);

    // OMP: YAML models list under providerdock
    let omp_plan = make_plan("omp");
    let omp_text = reg.get("omp").unwrap().preview_config(&agents::PlanCtx {
        plan: &omp_plan,
        subscriptions: &subs,
    });
    assert!(omp_text.contains("glm-5.3@zhipu"), "{omp_text}");
    assert!(omp_text.contains("glm-5.3@openrouter"), "{omp_text}");
}

#[test]
fn claude_desktop_disambiguates_same_model_across_providers() {
    let dir = std::env::temp_dir().join(format!(
        "providerdock-cd-disambiguate-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _guard = TempHomeGuard::set(&dir);

    let subs = vec![
        SubscriptionAccount {
            id: "sub_a".into(),
            provider_id: "anthropic".into(),
            name: "Relay A".into(),
            endpoint: "https://a.example.com".into(),
            api_key: "sk-a".into(),
            models: vec![
                ModelSpec::new("claude-sonnet-4-6", 200, 16, &["text"], &["low", "high"]),
                ModelSpec::new("deepseek-chat", 128, 16, &["text"], &[]),
            ],
            ..Default::default()
        },
        SubscriptionAccount {
            id: "sub_b".into(),
            provider_id: "anthropic".into(),
            name: "Relay B".into(),
            endpoint: "https://b.example.com".into(),
            api_key: "sk-b".into(),
            models: vec![
                ModelSpec::new("claude-sonnet-4-6", 200, 16, &["text"], &["low", "high"]),
                ModelSpec::new("deepseek-chat", 128, 16, &["text"], &[]),
            ],
            ..Default::default()
        },
    ];

    let plan = AgentConfigPlan {
        agent_id: "claude-desktop".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding {
                sub_id: "sub_a".into(),
                model_id: "claude-sonnet-4-6".into(),
            },
            AgentBinding {
                sub_id: "sub_b".into(),
                model_id: "claude-sonnet-4-6".into(),
            },
            AgentBinding {
                sub_id: "sub_a".into(),
                model_id: "deepseek-chat".into(),
            },
            AgentBinding {
                sub_id: "sub_b".into(),
                model_id: "deepseek-chat".into(),
            },
        ],
        default_binding: AgentBinding {
            sub_id: "sub_a".into(),
            model_id: "claude-sonnet-4-6".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };

    let cd = agents::registry().get("claude-desktop").unwrap();
    let ctx = agents::PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };
    let v: Value = serde_json::from_str(&cd.preview_config(&ctx)).unwrap();
    let models = v["inferenceModels"].as_array().unwrap();
    assert_eq!(models.len(), 4);

    assert_eq!(models[0]["name"], "claude-sonnet-4-6@relay-a");
    assert_eq!(models[0]["labelOverride"], "claude-sonnet-4-6 (Relay A)");
    assert_eq!(models[0]["behavesAs"], "claude-sonnet-5-5");

    assert_eq!(models[1]["name"], "claude-sonnet-4-6@relay-b");
    assert_eq!(models[1]["labelOverride"], "claude-sonnet-4-6 (Relay B)");
    assert_eq!(models[1]["behavesAs"], "claude-sonnet-5-5");

    assert_eq!(models[2]["name"], "claude-haiku-5-5");
    assert_eq!(models[2]["labelOverride"], "deepseek-chat (Relay A)");

    assert_eq!(models[3]["name"], "claude-sonnet-5-5-providerdock-3");
    assert_eq!(models[3]["labelOverride"], "deepseek-chat (Relay B)");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fresh_install_backup_uses_absent_marker_and_never_pollutes_orig() {
    let dir = std::env::temp_dir().join(format!("pd_backup_marker_{}", uuid::Uuid::new_v4()));
    let cfg = dir.join("config.toml");
    let bak_root = dir.join("backups");

    // First write on fresh install creates `.absent`, NOT `.orig`.
    agents::config_io::ensure_backup_in(&bak_root, "codex", &cfg).unwrap();
    assert!(agents::config_io::backup_absent_marker_path_in(&bak_root, "codex", &cfg).exists());
    assert!(!agents::config_io::backup_file_path_in(&bak_root, "codex", &cfg).exists());

    // Subsequent writes after ProviderDock creates the file must NOT copy it into `.orig`.
    std::fs::write(&cfg, "model_provider = \"providerdock\"\n").unwrap();
    agents::config_io::ensure_backup_in(&bak_root, "codex", &cfg).unwrap();
    assert!(!agents::config_io::backup_file_path_in(&bak_root, "codex", &cfg).exists());

    // `atomic_replace_private` must never create `.orig`.
    let priv_cfg = dir.join("private.toml");
    std::fs::write(&priv_cfg, "k = \"v\"\n").unwrap();
    agents::config_io::atomic_replace_private(&priv_cfg.to_string_lossy(), "k = \"v2\"\n").unwrap();
    assert!(!agents::config_io::backup_file_path("kimi", &priv_cfg).exists());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mcp_standard_sse_shell_args_and_toml_headers_roundtrip() {
    // join_shell_args + parse_shell_args roundtrip with spaces.
    let parts = vec![
        "/Applications/My Tool/bin/server".to_string(),
        "--dir".to_string(),
        "/Users/a b/c".to_string(),
    ];
    let joined = agents::config_io::join_shell_args(&parts);
    assert_eq!(agents::config_io::parse_shell_args(&joined), parts);

    // Standard JSON format preserves SSE type on render & scan.
    let dir = std::env::temp_dir().join(format!("pd_mcp_sse_{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let mcp_path = dir.join("mcp.json");
    let servers = vec![json!({
        "name": "remote-sse",
        "transport": "sse https://mcp.example.com/sse",
        "headers": {"Authorization": "Bearer tok"},
        "enabled": true
    })];
    let root = agents::config_io::parse_jsonc_cst("{}\n").unwrap();
    agents::config_io::merge_json_mcp_into_cst_preserving(
        "omp",
        &mcp_path.to_string_lossy(),
        &root,
        "mcpServers",
        &servers,
        agents::config_io::JsonMcpFormat::Standard,
        None,
    )
    .unwrap();
    std::fs::write(&mcp_path, agents::config_io::cst_to_string_trailing_nl(&root)).unwrap();
    let written: Value =
        serde_json::from_str(&std::fs::read_to_string(&mcp_path).unwrap()).unwrap();
    assert_eq!(written["mcpServers"]["remote-sse"]["type"], "sse");
    let scanned = agents::config_io::read_json_mcp(&mcp_path.to_string_lossy(), "mcpServers");
    assert_eq!(scanned[0]["transport"], "sse https://mcp.example.com/sse");

    // TOML scan preserves http_headers.
    let toml_text = r#"
[mcp_servers.api]
url = "https://mcp.example.com/http"
[mcp_servers.api.http_headers]
Authorization = "Bearer secret"
"#;
    let toml_scanned = agents::config_io::scan_toml_mcp(toml_text);
    assert_eq!(toml_scanned[0]["headers"]["Authorization"], "Bearer secret");

    let _ = std::fs::remove_dir_all(&dir);
}
