use crate::agents;
use crate::gateway::http::try_decode_chunked;
use crate::gateway::router::resolve_route;
use crate::icons;
use crate::model::*;
use crate::protocol::{self, codec_for, SseParser};
use crate::providers::{self, UpstreamBuildCtx};
use crate::quota::{self, AccountQuotaStatus, BalanceKind, ResetSchedule, WindowPeriod};
use serde_json::{json, Value};
use std::collections::HashSet;

// =========================================================================
// 1. Provider Registry & Unified QuotaSnapshot Tests
// =========================================================================

#[test]
fn provider_registry_has_unique_ids_and_valid_icons() {
    let reg = providers::registry();
    let all = reg.all();
    assert!(all.len() >= 9, "expected all built-in providers");
    let mut ids = HashSet::new();
    for p in all {
        assert!(
            ids.insert(p.id().to_string()),
            "duplicate provider id {}",
            p.id()
        );
        assert!(
            icons::load_icon(p.icon_file()).is_some(),
            "missing icon {} for provider {}",
            p.icon_file(),
            p.id()
        );
        assert!(reg.get(p.id()).is_some());
    }
}

#[test]
fn deepseek_quota_snapshot_multi_currency_and_projection() {
    let prov = providers::registry().get("deepseek").unwrap();
    let body = r#"{
        "is_available": false,
        "balance_infos": [
            {"currency": "USD", "total_balance": "0.00", "topped_up_balance": "0.00", "granted_balance": "0.00"},
            {"currency": "CNY", "total_balance": "42.50", "topped_up_balance": "30.00", "granted_balance": "12.50"}
        ]
    }"#;
    let snap = prov.parse_quota_response(200, body).unwrap();
    assert_eq!(snap.balances.len(), 2);
    assert_eq!(
        snap.status,
        AccountQuotaStatus::Disabled {
            reason: "不可用".into()
        }
    );
    // CNY should be ordered before USD
    assert_eq!(snap.balances[0].primary_text(), "¥42.50");
    assert_eq!(snap.balances[0].components.len(), 2);

    let proj = quota::project_snapshot(&snap, QuotaMode::Balance);
    assert_eq!(proj.balance_text, "¥42.50 · $0.00");
    // Card metrics prefer non-zero currency + disabled status
    assert_eq!(proj.card_metrics[0].value, "¥42.50");
    assert_eq!(proj.card_metrics[1].label, "状态");
}

#[test]
fn glm_quota_snapshot_preserves_periods_and_epoch_ms() {
    let prov = providers::registry().get("glm").unwrap();
    let body = r#"{
        "code": 200,
        "success": true,
        "data": {
            "level": "Pro",
            "limits": [
                {"type": "TOKENS_LIMIT", "unit": 3, "number": 5, "percentage": 25, "usage": 1000000, "currentValue": 250000, "nextResetTime": 1790000000000},
                {"type": "TIME_LIMIT", "unit": 6, "number": 1, "percentage": 40, "nextResetTime": 1790500000000}
            ]
        }
    }"#;
    let snap = prov.parse_quota_response(200, body).unwrap();
    assert_eq!(snap.plan.as_ref().unwrap().name, "Pro");
    assert_eq!(snap.windows.len(), 2);
    assert_eq!(snap.windows[0].period, WindowPeriod::FiveHour);
    assert_eq!(snap.windows[0].remaining_percent, 75);
    assert_eq!(
        snap.windows[0].reset,
        ResetSchedule::AtEpochMs(1790000000000)
    );
    assert_eq!(snap.windows[1].period, WindowPeriod::Weekly);
    assert_eq!(snap.windows[1].remaining_percent, 60);

    let proj = quota::project_snapshot(&snap, QuotaMode::Window);
    assert_eq!(proj.windows[0].period_key.as_deref(), Some("5h"));
    assert_eq!(proj.windows[0].reset_at_ms, Some(1790000000000));
    assert_eq!(proj.windows[1].period_key.as_deref(), Some("weekly"));
}

#[test]
fn command_hybrid_windows_and_credits_snapshot() {
    let prov = providers::registry().get("command").unwrap();
    let body = r#"{
        "windowLimits": {
            "fiveHour": {"used": 5.0, "cap": 20.0, "exceeded": false, "resetAt": "2026-12-08T20:00:00Z"},
            "weekly": {"used": 25.0, "cap": 100.0, "exceeded": false, "resetAt": 1796800000}
        },
        "credits": {"monthlyCredits": 50.0, "purchasedCredits": 10.0, "freeCredits": 5.0, "belowThreshold": true},
        "sandboxMinutes": {"usedMinutes": 12, "limitMinutes": 60, "overageUsd": 0}
    }"#;
    let snap = prov.parse_quota_response(200, body).unwrap();
    assert_eq!(snap.windows.len(), 2);
    assert_eq!(snap.windows[0].period, WindowPeriod::FiveHour);
    assert_eq!(snap.windows[0].remaining_percent, 75);
    assert!(snap.windows[0].reset.epoch_ms().is_some());
    assert_eq!(snap.balances.len(), 1);
    assert_eq!(snap.balances[0].primary_text(), "$50.00");
    assert_eq!(snap.balances[0].components.len(), 2);

    let proj = quota::project_snapshot(&snap, QuotaMode::Window);
    // Hybrid card displays both monthly balance and 5h window usage
    assert_eq!(proj.card_metrics.len(), 2);
    assert_eq!(proj.card_metrics[0].label, "月度剩余");
    assert_eq!(proj.card_metrics[1].label, "5小时已用");
}

#[test]
fn minimax_primary_and_scoped_video_windows() {
    let prov = providers::registry().get("minimax").unwrap();
    let body = r#"{
        "model_remains": [
            {"model_name": "video", "start_time": 1000, "end_time": 2000, "current_interval_total_count": 10, "current_interval_usage_count": 3},
            {"model_name": "general", "start_time": 1000, "end_time": 2000, "current_interval_total_count": 100, "current_interval_usage_count": 20, "current_weekly_total_count": 500, "current_weekly_usage_count": 50}
        ]
    }"#;
    let snap = prov.parse_quota_response(200, body).unwrap();
    assert_eq!(snap.primary_windows().len(), 2);
    assert_eq!(snap.primary_windows()[0].remaining_percent, 80);
    assert_eq!(snap.scoped_windows().len(), 1);
    assert_eq!(snap.scoped_windows()[0].scope.as_deref(), Some("视频额度"));
}

#[test]
fn stepfun_plan_usage_and_balance_modes() {
    let prov = providers::registry().get("stepfun").unwrap();
    let plan_body = r#"{
        "schema_version": 1,
        "plan": {"name": "StepPro", "subscription": {"expires_at_ms": 1800000000000}},
        "quota": {
            "allowed": false,
            "reason": "5h limit reached",
            "windows": [{"type": "5h", "used_percent": 100, "resets_at_ms": 1796800000000}],
            "credit_buckets": [{"type": "subscription", "total": 100000, "remaining": 60000}]
        }
    }"#;
    let snap = prov.parse_quota_response(200, plan_body).unwrap();
    assert_eq!(snap.windows.len(), 2);
    assert_eq!(snap.windows[0].period, WindowPeriod::FiveHour);
    assert_eq!(snap.windows[0].remaining_percent, 0);
    assert_eq!(snap.windows[1].period, WindowPeriod::Monthly);
    assert_eq!(snap.windows[1].remaining_percent, 60);
    assert!(matches!(snap.status, AccountQuotaStatus::Limited { .. }));
    assert!(
        snap.extras.is_empty(),
        "single subscription bucket should not duplicate monthly usage"
    );

    let bal_body = r#"{"data": {"total_cash_balance": 15.5, "total_voucher_balance": 4.5}}"#;
    let bal_snap = prov.parse_quota_response(200, bal_body).unwrap();
    assert_eq!(bal_snap.balances.len(), 1);
    assert_eq!(bal_snap.balances[0].primary_text(), "¥20.00");

    let custom = providers::registry().get("custom").unwrap();
    let newapi_body = r#"{"code":true,"data":{"expires_at":0,"name":"test-token","object":"token_usage","total_available":0,"total_granted":23405,"total_used":156410,"unlimited_quota":true},"message":"ok"}"#;
    let newapi_snap = custom.parse_quota_response(200, newapi_body).unwrap();
    assert_eq!(newapi_snap.balances.len(), 1);
    assert!(matches!(
        newapi_snap.balances[0].kind,
        BalanceKind::Unlimited
    ));
    assert_eq!(newapi_snap.extras.len(), 3);
}

#[test]
fn dual_mode_providers_switch_forwarding_and_quota_endpoints_by_quota_mode() {
    // 1. StepFun: Window (Step Plan) vs Balance (Pay-as-you-go)
    let sf = providers::registry().get("stepfun").unwrap();
    let sf_window = SubscriptionAccount {
        id: "sf_w".into(),
        provider_id: "stepfun".into(),
        quota_mode: QuotaMode::Window,
        endpoint: "https://api.stepfun.com/v1".into(),
        ..Default::default()
    };
    assert_eq!(
        sf.resolve_endpoint(&sf_window, WireProtocol::OpenAiChat),
        "https://api.stepfun.com/step_plan/v1"
    );
    assert_eq!(
        sf.resolve_endpoint(&sf_window, WireProtocol::Anthropic),
        "https://api.stepfun.com/step_plan"
    );
    assert_eq!(
        sf.resolve_upstream_protocol(&sf_window, WireProtocol::Anthropic, "step-3.7-flash"),
        WireProtocol::Anthropic
    );
    assert_eq!(
        sf.resolve_upstream_protocol(&sf_window, WireProtocol::OpenAiResponses, "step-3.7-flash"),
        WireProtocol::OpenAiResponses
    );
    assert!(sf
        .build_quota_request(&sf_window)
        .unwrap()
        .url
        .contains("/step_plan/v1/usage"));

    let sf_balance = SubscriptionAccount {
        id: "sf_b".into(),
        provider_id: "stepfun".into(),
        quota_mode: QuotaMode::Balance,
        endpoint: "https://api.stepfun.com/step_plan/v1".into(),
        ..Default::default()
    };
    assert_eq!(
        sf.resolve_endpoint(&sf_balance, WireProtocol::OpenAiChat),
        "https://api.stepfun.com/v1"
    );
    assert_eq!(
        sf.resolve_upstream_protocol(&sf_balance, WireProtocol::Anthropic, "step-2-16k"),
        WireProtocol::OpenAiChat
    );
    assert!(sf
        .build_quota_request(&sf_balance)
        .unwrap()
        .url
        .contains("/v1/accounts"));

    // 2. GLM: Coding Plan vs Pay-as-you-go PaaS
    let glm = providers::registry().get("glm").unwrap();
    let glm_window = SubscriptionAccount {
        id: "glm_w".into(),
        provider_id: "glm".into(),
        quota_mode: QuotaMode::Window,
        endpoint: "https://open.bigmodel.cn/api/paas/v4".into(),
        ..Default::default()
    };
    assert_eq!(
        glm.resolve_endpoint(&glm_window, WireProtocol::OpenAiChat),
        "https://open.bigmodel.cn/api/coding/paas/v4"
    );
    assert_eq!(
        glm.resolve_endpoint(&glm_window, WireProtocol::Anthropic),
        "https://open.bigmodel.cn/api/anthropic"
    );

    let glm_balance = SubscriptionAccount {
        id: "glm_b".into(),
        provider_id: "glm".into(),
        quota_mode: QuotaMode::Balance,
        endpoint: "https://open.bigmodel.cn/api/coding/paas/v4".into(),
        ..Default::default()
    };
    assert_eq!(
        glm.resolve_endpoint(&glm_balance, WireProtocol::OpenAiChat),
        "https://open.bigmodel.cn/api/paas/v4"
    );

    // 3. MiMo: Token Plan vs Balance
    let mimo = providers::registry().get("mimo").unwrap();
    let mimo_window = SubscriptionAccount {
        id: "mimo_w".into(),
        provider_id: "mimo".into(),
        quota_mode: QuotaMode::Window,
        endpoint: "https://api.xiaomimimo.com/v1".into(),
        ..Default::default()
    };
    assert_eq!(
        mimo.resolve_endpoint(&mimo_window, WireProtocol::OpenAiChat),
        "https://token-plan-cn.xiaomimimo.com/v1"
    );
    assert!(mimo
        .build_quota_request(&mimo_window)
        .unwrap()
        .url
        .contains("token-plan-cn.xiaomimimo.com"));

    let mimo_balance = SubscriptionAccount {
        id: "mimo_b".into(),
        provider_id: "mimo".into(),
        quota_mode: QuotaMode::Balance,
        endpoint: "https://token-plan-cn.xiaomimimo.com/v1".into(),
        ..Default::default()
    };
    assert_eq!(
        mimo.resolve_endpoint(&mimo_balance, WireProtocol::OpenAiChat),
        "https://api.xiaomimimo.com/v1"
    );
    assert!(mimo
        .build_quota_request(&mimo_balance)
        .unwrap()
        .url
        .contains("api.xiaomimimo.com/v1/platform/balance"));
}

#[test]
fn mimo_token_plan_and_grok_prepaid_balance() {
    let mimo = providers::registry().get("mimo").unwrap();
    let mimo_body = r#"{"data": {"quota": {"total_credits": 100, "used_credits": 35}}}"#;
    let snap = mimo.parse_quota_response(200, mimo_body).unwrap();
    assert_eq!(snap.windows.len(), 1);
    assert_eq!(snap.windows[0].period, WindowPeriod::Monthly);
    assert_eq!(snap.windows[0].remaining_percent, 65);
    assert_eq!(snap.windows[0].reset, ResetSchedule::EndOfMonth);

    let grok = providers::registry().get("grok").unwrap();
    let grok_body = r#"{"total": {"val": -2500}, "changes": [{"change_origin": "PURCHASE", "amount": {"val": -1000}}]}"#;
    let gsnap = grok.parse_quota_response(200, grok_body).unwrap();
    assert_eq!(gsnap.balances.len(), 1);
    assert!(matches!(
        gsnap.balances[0].kind,
        BalanceKind::Available { amount } if (amount - 25.0).abs() < 0.01
    ));
}

#[test]
fn opencode_vendor_headers_endpoint_and_cost_extraction() {
    let prov = providers::registry().get("opencode").unwrap();
    let desc = prov.descriptor();
    assert_eq!(
        desc.default_endpoint,
        "https://opencode.ai/inference/go/openai/v1"
    );
    assert_eq!(
        prov.default_endpoint_for_mode(QuotaMode::Window),
        "https://opencode.ai/inference/go/openai/v1"
    );
    assert_eq!(
        prov.default_endpoint_for_mode(QuotaMode::Balance),
        "https://opencode.ai/inference/openai/v1"
    );
    assert!(prov
        .supported_protocols()
        .contains(&WireProtocol::OpenAiResponses));

    // 兼容历史 /zen/go 与 V2 /inference/go
    let go_legacy = SubscriptionAccount {
        id: "oc_1".into(),
        provider_id: "opencode".into(),
        name: "OpenCode Go".into(),
        endpoint: "https://opencode.ai/zen/go/v1".into(),
        api_key: "sk-test-key".into(),
        quota_mode: QuotaMode::Window,
        ..Default::default()
    };
    assert_eq!(
        prov.resolve_endpoint(&go_legacy, WireProtocol::Anthropic),
        "https://opencode.ai/inference/go/anthropic"
    );
    assert_eq!(
        prov.resolve_endpoint(&go_legacy, WireProtocol::OpenAiChat),
        "https://opencode.ai/inference/go/openai/v1"
    );
    assert_eq!(
        prov.resolve_endpoint(&go_legacy, WireProtocol::OpenAiResponses),
        "https://opencode.ai/inference/go/openai/v1"
    );
    assert_eq!(
        prov.build_quota_request(&go_legacy).map(|r| r.url),
        Some("https://opencode.ai/inference/go/v1/usage".to_string())
    );

    // 按量计费 Console (/inference & /zen)
    let console_sub = SubscriptionAccount {
        id: "oc_2".into(),
        provider_id: "opencode".into(),
        name: "OpenCode Console".into(),
        endpoint: "https://opencode.ai/zen/v1".into(),
        api_key: "sk-test-key".into(),
        quota_mode: QuotaMode::Balance,
        ..Default::default()
    };
    assert_eq!(
        prov.resolve_endpoint(&console_sub, WireProtocol::Anthropic),
        "https://opencode.ai/inference/anthropic"
    );
    assert_eq!(
        prov.resolve_endpoint(&console_sub, WireProtocol::OpenAiChat),
        "https://opencode.ai/inference/openai/v1"
    );
    assert!(prov.build_quota_request(&console_sub).is_none());

    let req = prov.build_upstream_request(&UpstreamBuildCtx {
        sub: &go_legacy,
        client_headers: &[],
        session_id: "ses_abc123",
        upstream_path: "/v1/chat/completions",
        body: b"{}",
        upstream_protocol: WireProtocol::OpenAiChat,
    });
    assert!(req
        .headers
        .iter()
        .any(|(k, v)| k == "x-opencode-session" && v == "ses_abc123"));
    assert!(req
        .headers
        .iter()
        .any(|(k, v)| k == "x-opencode-client" && v == "cli"));
    assert_eq!(
        prov.extract_vendor_cost(&json!({"opencode": {"list_cost": 0.042}})),
        Some(0.042)
    );
    assert_eq!(prov.extract_vendor_cost(&json!({"cost": 0.015})), Some(0.015));
}

// =========================================================================
// 2. Agent Registry & Gateway Routing Tests
// =========================================================================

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
    assert_eq!(cd.public_model_id(0, "deepseek-chat"), "claude-sonnet-4-5");
    assert_eq!(cd.public_model_id(0, "claude-opus-4"), "claude-opus-4");
    assert_eq!(
        cd.normalize_incoming_model("claude-sonnet-4-5[1m]"),
        "claude-sonnet-4-5"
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
fn router_resolves_claude_desktop_alias_with_1m_suffix() {
    let sub = SubscriptionAccount {
        id: "sub_ds".into(),
        provider_id: "deepseek".into(),
        name: "DS".into(),
        endpoint: "https://api.deepseek.com/v1".into(),
        models: vec![ModelSpec::new("deepseek-chat", 128, 8, &["text"], &[])],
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
        default_binding: AgentBinding::default(),
        env: Default::default(),
    };
    let cd = agents::registry().get("claude-desktop").unwrap();
    let route = resolve_route(
        &[sub],
        &[plan],
        cd.as_ref(),
        "claude-desktop",
        "claude-sonnet-4-5[1m]",
        None,
        None,
        0,
    );
    assert!(route.found);
    assert_eq!(route.model_id, "deepseek-chat");
    assert_eq!(route.provider.unwrap().id(), "deepseek");
    assert!(!route.session_redirected);
}

#[test]
fn session_lock_redirects_background_model_to_locked_binding() {
    use crate::gateway::session_lock::SessionModelLock;
    let sub_a = SubscriptionAccount {
        id: "sub_a".into(),
        provider_id: "deepseek".into(),
        name: "A".into(),
        endpoint: "https://api.deepseek.com/v1".into(),
        models: vec![ModelSpec::new("model-a", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let sub_b = SubscriptionAccount {
        id: "sub_b".into(),
        provider_id: "glm".into(),
        name: "B".into(),
        endpoint: "https://open.bigmodel.cn/api/paas/v4".into(),
        models: vec![ModelSpec::new("hy4-flash", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "antigravity".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding { sub_id: "sub_a".into(), model_id: "model-a".into() },
            AgentBinding { sub_id: "sub_b".into(), model_id: "hy4-flash".into() },
        ],
        default_binding: AgentBinding { sub_id: "sub_a".into(), model_id: "model-a".into() },
        env: Default::default(),
    };
    let ag = agents::registry().get("antigravity").unwrap();
    let mut lock = SessionModelLock::default();

    // 会话首条请求（主对话，model-a）：锁定 model-a。
    let r1 = resolve_route(
        &[sub_a.clone(), sub_b.clone()],
        std::slice::from_ref(&plan),
        ag.as_ref(),
        "antigravity",
        "model-a",
        Some(&mut lock),
        Some("ses_x"),
        1000,
    );
    assert!(r1.found && !r1.session_redirected);
    assert_eq!(r1.model_id, "model-a");

    // 同会话第二条请求携带 hy4-flash（后台征用）：改道回锁定的 model-a。
    let r2 = resolve_route(
        &[sub_a.clone(), sub_b.clone()],
        std::slice::from_ref(&plan),
        ag.as_ref(),
        "antigravity",
        "hy4-flash",
        Some(&mut lock),
        Some("ses_x"),
        1001,
    );
    assert!(r2.found && r2.session_redirected);
    assert_eq!(r2.model_id, "model-a");
    assert_eq!(r2.original_model, "hy4-flash");
    assert_eq!(r2.sub.unwrap().id, "sub_a");

    // 新会话（后台通道独立会话）首条 hy4-flash：正常按绑定解析，不改道。
    let r3 = resolve_route(
        &[sub_a, sub_b],
        &[plan],
        ag.as_ref(),
        "antigravity",
        "hy4-flash",
        Some(&mut lock),
        Some("ses_y"),
        1002,
    );
    assert!(r3.found && !r3.session_redirected);
    assert_eq!(r3.model_id, "hy4-flash");
    assert_eq!(r3.sub.unwrap().id, "sub_b");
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
        env: Default::default(),
    };
    let cd = agents::registry().get("claude-desktop").unwrap();
    let ctx = agents::PlanCtx {
        plan: &plan,
        subscriptions: &[sub],
    };
    let text = cd.preview_config(&ctx);
    let v: Value = serde_json::from_str(&text).unwrap();
    let m = v["inferenceModels"][0].clone();
    assert_eq!(m["name"], "claude-sonnet-4-5");
    // 别名映射到目录里带 effort 档位的模型（4-6 世代），而非无档位的 4-5。
    assert_eq!(m["behavesAs"], "claude-sonnet-4-6");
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
        env: Default::default(),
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
        .find(|m| m["name"] == "claude-sonnet-4-5")
        .expect("first binding");
    assert_eq!(big["supports1m"], json!(true));
    assert_eq!(big["prefer1m"], json!(true));
    let small = entries
        .iter()
        .find(|m| m["name"] == "claude-opus-4-5")
        .expect("second binding");
    assert!(small.get("supports1m").is_none(), "got: {:?}", small);
    assert!(small.get("prefer1m").is_none(), "got: {:?}", small);
}

// =========================================================================
// 3. Protocol IR & Bidirectional Codecs (3x3 Request / Response / Stream)
// =========================================================================

#[test]
fn codec_openai_chat_to_anthropic_and_back_with_tools_and_images() {
    let chat = codec_for(WireProtocol::OpenAiChat);
    let anth = codec_for(WireProtocol::Anthropic);

    let chat_req = json!({
        "model": "claude-sonnet-4",
        "stream": true,
        "max_tokens": 2048,
        "reasoning_effort": "medium",
        "messages": [
            {"role": "system", "content": "You are helpful."},
            {"role": "user", "content": [
                {"type": "text", "text": "Inspect this image"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,iVBORw0KGgo="}}
            ]},
            {"role": "assistant", "content": null, "tool_calls": [{
                "id": "call_1",
                "type": "function",
                "function": {"name": "read_file", "arguments": "{\"path\":\"README.md\"}"}
            }]},
            {"role": "tool", "tool_call_id": "call_1", "content": "Hello world"}
        ],
        "tools": [{
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a file",
                "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
            }
        }],
        "tool_choice": "auto"
    });

    let ir = chat.decode_request(&chat_req).unwrap();
    assert_eq!(ir.system.len(), 1);
    assert_eq!(ir.tools.len(), 1);
    assert_eq!(ir.messages.len(), 3);

    let anth_req = anth.encode_request(&ir).unwrap();
    assert_eq!(anth_req["system"], "You are helpful.");
    assert_eq!(anth_req["thinking"]["type"], "enabled");
    assert_eq!(anth_req["thinking"]["budget_tokens"], 8192);
    assert!(anth_req["max_tokens"].as_i64().unwrap() > 8192);
    assert_eq!(anth_req["tools"][0]["name"], "read_file");
    assert!(anth_req["tools"][0]["input_schema"].is_object());

    // Non-streaming Anthropic response -> Canonical -> OpenAI Chat response
    let anth_resp = json!({
        "id": "msg_123",
        "type": "message",
        "role": "assistant",
        "model": "claude-sonnet-4",
        "content": [
            {"type": "thinking", "thinking": "Let me check...", "signature": "sig_xyz"},
            {"type": "text", "text": "Done!"},
            {"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {"path": "a.rs"}}
        ],
        "stop_reason": "tool_use",
        "usage": {"input_tokens": 100, "output_tokens": 40, "cache_read_input_tokens": 20}
    });
    let ir_resp = anth.decode_response(&anth_resp).unwrap();
    let chat_resp = chat.encode_response(&ir_resp).unwrap();
    assert_eq!(chat_resp["choices"][0]["message"]["content"], "Done!");
    assert_eq!(
        chat_resp["choices"][0]["message"]["reasoning_content"],
        "Let me check..."
    );
    assert_eq!(
        chat_resp["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        "read_file"
    );
    assert_eq!(chat_resp["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(chat_resp["usage"]["prompt_tokens"], 120);
    assert_eq!(chat_resp["usage"]["completion_tokens"], 40);
}

#[test]
fn codec_openai_responses_to_anthropic_and_back() {
    let responses = codec_for(WireProtocol::OpenAiResponses);
    let anth = codec_for(WireProtocol::Anthropic);

    let resp_req = json!({
        "model": "gpt-5-codex",
        "instructions": "Be concise.",
        "stream": false,
        "max_output_tokens": 4096,
        "reasoning": {"effort": "high"},
        "input": [
            {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Run tests"}]},
            {"type": "function_call", "call_id": "fc_1", "name": "shell", "arguments": "{\"cmd\":\"cargo test\"}"},
            {"type": "function_call_output", "call_id": "fc_1", "output": "ok"}
        ],
        "tools": [
            {"type": "function", "name": "shell", "description": "Run shell", "parameters": {"type": "object"}}
        ]
    });

    let ir = responses.decode_request(&resp_req).unwrap();
    assert_eq!(ir.system[0].text, "Be concise.");
    assert_eq!(ir.tools[0].name, "shell");

    let anth_req = anth.encode_request(&ir).unwrap();
    assert_eq!(anth_req["system"], "Be concise.");
    assert_eq!(anth_req["tools"][0]["name"], "shell");
    assert_eq!(anth_req["messages"][1]["content"][0]["type"], "tool_use");
    assert_eq!(anth_req["messages"][2]["content"][0]["type"], "tool_result");

    // Reject stateful previous_response_id on cross-protocol decode
    let stateful_err = responses.decode_request(&json!({
        "model": "gpt-5",
        "previous_response_id": "resp_prev_123",
        "input": "continue"
    }));
    assert!(stateful_err.is_err());
    assert_eq!(stateful_err.unwrap_err().status, 400);
}

#[test]
fn passthrough_fast_path_preserves_vendor_extensions_losslessly() {
    let anth = codec_for(WireProtocol::Anthropic);
    let mut raw = json!({
        "model": "claude-sonnet-4-5",
        "max_tokens": 8192,
        "thinking": {"type": "enabled", "budget_tokens": 4096},
        "system": [{"type": "text", "text": "sys", "cache_control": {"type": "ephemeral", "ttl": "1h"}}],
        "messages": [{"role": "user", "content": [{"type": "text", "text": "hi", "cache_control": {"type": "ephemeral"}}]}],
        "custom_beta_field": {"keep": true}
    });
    let modified = anth.patch_passthrough_request(&mut raw, "claude-sonnet-4", Some(16000));
    assert!(modified);
    assert_eq!(raw["model"], "claude-sonnet-4");
    assert_eq!(raw["system"][0]["cache_control"]["ttl"], "1h");
    assert_eq!(raw["custom_beta_field"]["keep"], true);

    let responses = codec_for(WireProtocol::OpenAiResponses);
    let mut raw_resp = json!({
        "model": "gpt-5-codex",
        "previous_response_id": "resp_prev_999",
        "reasoning": {"effort": "high", "encrypted_content": "enc_abc"},
        "input": "next step"
    });
    let mod_resp = responses.patch_passthrough_request(&mut raw_resp, "gpt-5-codex", None);
    assert!(!mod_resp);
    assert_eq!(raw_resp["previous_response_id"], "resp_prev_999");
    assert_eq!(raw_resp["reasoning"]["encrypted_content"], "enc_abc");
}

fn pipe_sse(from: WireProtocol, to: WireProtocol, model: &str, raw_sse: &[u8]) -> String {
    let mut parser = SseParser::default();
    let mut dec = codec_for(from).create_stream_decoder(model);
    let mut enc = codec_for(to).create_stream_encoder(model);
    let mut out = Vec::new();
    // Feed in tiny 13-byte slices to stress-test chunk boundary handling!
    for slice in raw_sse.chunks(13) {
        for (ev, data) in parser.push_bytes(slice) {
            for ce in dec.push_sse_event(ev.as_deref(), &data) {
                for frame in enc.encode_event(&ce) {
                    out.extend_from_slice(&frame);
                }
            }
        }
    }
    for (ev, data) in parser.flush() {
        for ce in dec.push_sse_event(ev.as_deref(), &data) {
            for frame in enc.encode_event(&ce) {
                out.extend_from_slice(&frame);
            }
        }
    }
    for ce in dec.finish() {
        for frame in enc.encode_event(&ce) {
            out.extend_from_slice(&frame);
        }
    }
    for frame in enc.finish() {
        out.extend_from_slice(&frame);
    }
    String::from_utf8(out).unwrap()
}

#[test]
fn streaming_cross_protocol_all_pairs() {
    let chat_sse = concat!(
        "data: {\"id\":\"chatcmpl_1\",\"model\":\"m1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"reasoning_content\":\"hmm \"}}]}\n\n",
        "data: {\"id\":\"chatcmpl_1\",\"model\":\"m1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello \"}}]}\n\n",
        "data: {\"id\":\"chatcmpl_1\",\"model\":\"m1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"ls\",\"arguments\":\"{\\\"dir\\\":\"}}]}}]}\n\n",
        "data: {\"id\":\"chatcmpl_1\",\"model\":\"m1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\".\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"id\":\"chatcmpl_1\",\"model\":\"m1\",\"choices\":[],\"usage\":{\"prompt_tokens\":50,\"completion_tokens\":25}}\n\n",
        "data: [DONE]\n\n"
    );

    // 1. OpenAI Chat SSE -> Anthropic SSE
    let to_anth = pipe_sse(
        WireProtocol::OpenAiChat,
        WireProtocol::Anthropic,
        "m1",
        chat_sse.as_bytes(),
    );
    assert!(to_anth.contains("event: message_start"));
    assert!(to_anth.contains("\"thinking_delta\""));
    assert!(to_anth.contains("\"text_delta\""));
    assert!(to_anth.contains("\"type\":\"tool_use\""));
    assert!(to_anth.contains("\"input_json_delta\""));
    assert!(to_anth.contains("\"stop_reason\":\"tool_use\""));
    assert!(to_anth.contains("event: message_stop"));

    // 2. Anthropic SSE -> OpenAI Responses SSE (e.g. Codex client talking to Anthropic provider)
    let to_resp = pipe_sse(
        WireProtocol::Anthropic,
        WireProtocol::OpenAiResponses,
        "m1",
        to_anth.as_bytes(),
    );
    assert!(to_resp.contains("event: response.created"));
    assert!(to_resp.contains("event: response.reasoning_summary_text.delta"));
    assert!(to_resp.contains("event: response.output_text.delta"));
    assert!(to_resp.contains("event: response.function_call_arguments.delta"));
    assert!(to_resp.contains("event: response.completed"));

    // 3. OpenAI Responses SSE -> OpenAI Chat SSE (full 3-protocol round-trip!)
    let back_to_chat = pipe_sse(
        WireProtocol::OpenAiResponses,
        WireProtocol::OpenAiChat,
        "m1",
        to_resp.as_bytes(),
    );
    assert!(back_to_chat.contains("\"reasoning_content\":\"hmm \""));
    assert!(back_to_chat.contains("\"content\":\"Hello \""));
    assert!(back_to_chat.contains("\"name\":\"ls\""));
    assert!(back_to_chat.contains("\"finish_reason\":\"tool_calls\""));
    assert!(back_to_chat.contains("data: [DONE]"));

    // 4. OpenAI Responses SSE -> Anthropic SSE
    let resp_to_anth = pipe_sse(
        WireProtocol::OpenAiResponses,
        WireProtocol::Anthropic,
        "m1",
        to_resp.as_bytes(),
    );
    assert!(resp_to_anth.contains("event: message_start"));
    assert!(resp_to_anth.contains("\"thinking_delta\""));
    assert!(resp_to_anth.contains("\"text_delta\""));
    assert!(resp_to_anth.contains("\"stop_reason\":\"tool_use\""));
    assert!(resp_to_anth.contains("event: message_stop"));

    // 5. OpenAI Chat SSE -> OpenAI Responses SSE
    let chat_to_resp = pipe_sse(
        WireProtocol::OpenAiChat,
        WireProtocol::OpenAiResponses,
        "m1",
        chat_sse.as_bytes(),
    );
    assert!(chat_to_resp.contains("event: response.output_text.delta"));
    assert!(chat_to_resp.contains("event: response.completed"));
}

#[test]
fn http_chunked_request_body_decoder_handles_multi_chunk() {
    let chunked = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
    let decoded = try_decode_chunked(chunked).unwrap();
    assert_eq!(decoded, b"hello world");

    // Incomplete chunked body returns None
    assert!(try_decode_chunked(b"5\r\nhel").is_none());
}

#[test]
fn vendor_cost_extraction_works_through_protocol_usage_parser() {
    let prov = providers::registry().get("opencode").unwrap();
    let payload = br#"{"usage":{"prompt_tokens":1000,"completion_tokens":500,"opencode":{"list_cost":0.1234}}}"#;
    let extractor = |u: &Value| prov.extract_vendor_cost(u);
    let usage = protocol::extract_usage_with_vendor(payload, Some(&extractor));
    assert_eq!(usage.input_tokens, 1000);
    assert_eq!(usage.output_tokens, 500);
    assert!((usage.upstream_cost - 0.1234).abs() < 1e-6);
}

#[test]
fn context_report_sizes_a_call_against_the_window() {
    use crate::protocol::ir::context_report;

    // 37k prompt + 14k out of a 200k window, measured the way the log reads it.
    assert_eq!(
        context_report(37_000, 14_000, 200).as_deref(),
        Some("used=51000/200000 (26%) left=149000")
    );
    // Unknown window (no model resolved) and empty usage stay out of the log.
    assert_eq!(context_report(37_000, 14_000, 0), None);
    assert_eq!(context_report(0, 0, 200), None);
    // A call that overran the window still reads, clamped at 100%.
    assert_eq!(
        context_report(210_000, 5_000, 200).as_deref(),
        Some("used=215000/200000 (100%) left=0")
    );
}

#[test]
fn gateway_effort_log_compares_incoming_and_outgoing_bodies() {
    use crate::protocol::ir::{effort_round, read_incoming, read_outgoing, EffortRound};
    use serde_json::json;

    let level_of = |v: &Value| read_incoming(v).level;

    // An ordinary request: nothing to explain, so no extra log line for it.
    assert!(level_of(&json!({"model": "m1"})).is_none());

    // "In" reads each vendor's spelling: Responses `reasoning.effort`, Chat `reasoning_effort`,and
    // Anthropic `thinking.budget_tokens` (bucketed); an explicit off reads as no effort.
    assert_eq!(level_of(&json!({"reasoning": {"effort": "high"}})).as_deref(), Some("high"));
    assert_eq!(
        level_of(&json!({"reasoning_effort": "medium"})).as_deref(),
        Some("medium")
    );
    assert!(level_of(&json!({"reasoning_effort": "none"})).is_none());
    assert_eq!(
        level_of(&json!({"thinking": {"type": "enabled", "budget_tokens": 16384}})).as_deref(),
        Some("high(16384tok)")
    );
    assert_eq!(
        level_of(&json!({"thinking": {"type": "adaptive"}})).as_deref(),
        Some("adaptive")
    );
    assert!(level_of(&json!({"thinking": {"type": "disabled"}})).is_none());

    // "Out" reads the body actually dispatched: a Chat `reasoning_effort` becomes an Anthropic
    // budget once the IR re-encodes it.
    let anth_out = read_outgoing(
        &codec_for(WireProtocol::Anthropic)
            .encode_request(
                &codec_for(WireProtocol::OpenAiChat)
                    .decode_request(&json!({
                        "model": "m1", "reasoning_effort": "medium",
                        "messages": [{"role": "user", "content": "hi"}]
                    }))
                    .unwrap(),
            )
            .unwrap(),
    );
    assert_eq!(anth_out.level.as_deref(), Some("medium(8192tok)"));

    // Passthrough keeps the client's spelling, so in/out compare equal.
    assert_eq!(
        effort_round(
            &read_incoming(&json!({"reasoning_effort": "high"})),
            &read_incoming(&json!({"reasoning_effort": "high"}))
        ),
        EffortRound::Same
    );

    // The client asked and the upstream request carries none → dropped (logged as WARN).
    let no_thinking_out = read_outgoing(&json!({"model": "m1"}));
    assert!(no_thinking_out.level.is_none());
    assert_eq!(
        effort_round(
            &read_incoming(&json!({"reasoning_effort": "high"})),
            &no_thinking_out
        ),
        EffortRound::Dropped
    );
}

// =========================================================================
// 4. End-to-End Local HTTP Gateway Integration Tests
// =========================================================================

async fn start_mock_upstream(
    response_status: &'static str,
    content_type: &'static str,
    response_body: String,
) -> (u16, tokio::sync::oneshot::Receiver<(String, String)>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        let mut header_end = None;
        let mut cl = 0usize;
        loop {
            let mut tmp = [0u8; 4096];
            let n = sock.read(&mut tmp).await.unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if header_end.is_none() {
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos);
                    let head = String::from_utf8_lossy(&buf[..pos]);
                    for l in head.split('\n') {
                        if let Some(rest) = l.trim().to_lowercase().strip_prefix("content-length:")
                        {
                            cl = rest.trim().parse().unwrap_or(0);
                        }
                    }
                }
            }
            if let Some(pos) = header_end {
                if buf.len() >= pos + 4 + cl {
                    break;
                }
            }
        }
        let pos = header_end.unwrap_or(0);
        let req_head = String::from_utf8_lossy(&buf[..pos]).to_string();
        let req_body = String::from_utf8_lossy(&buf[pos + 4..]).to_string();
        let _ = tx.send((req_head, req_body));

        let resp = format!(
            "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            response_status,
            content_type,
            response_body.len(),
            response_body
        );
        let _ = sock.write_all(resp.as_bytes()).await;
        let _ = sock.shutdown().await;
    });
    (port, rx)
}

async fn send_to_gateway_pipeline(app: crate::state::AppState, raw_http: &[u8]) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app_clone = app.clone();
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let req = crate::gateway::http::read_http_request(&mut sock)
            .await
            .unwrap();
        crate::gateway::pipeline::handle_request(
            sock,
            req,
            app_clone.clone(),
            app_clone.models_dev.clone(),
            app_clone.gateway.http_client.clone(),
        )
        .await;
    });

    let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
    client.write_all(raw_http).await.unwrap();
    client.flush().await.unwrap();
    let mut out = Vec::new();
    client.read_to_end(&mut out).await.unwrap();
    let _ = server.await;
    String::from_utf8_lossy(&out).to_string()
}

#[tokio::test]
async fn e2e_gateway_codex_responses_to_anthropic_upstream() {
    let anth_reply = json!({
        "id": "msg_e2e_1",
        "type": "message",
        "role": "assistant",
        "model": "claude-sonnet-4",
        "content": [{"type": "text", "text": "Hello from Anthropic"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 12, "output_tokens": 8}
    })
    .to_string();
    let (up_port, up_rx) = start_mock_upstream("200 OK", "application/json", anth_reply).await;

    let sub = SubscriptionAccount {
        id: "sub_anth".into(),
        provider_id: "custom".into(),
        name: "Custom Anth".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", up_port),
        api_key: "sk-anth-secret".into(),
        models: vec![ModelSpec::new("claude-sonnet-4", 200, 16, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "codex".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_anth".into(),
            model_id: "claude-sonnet-4".into(),
        }],
        default_binding: AgentBinding::default(),
        env: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    let body = json!({
        "model": "claude-sonnet-4",
        "instructions": "Be brief",
        "input": "Say hi",
        "stream": false
    })
    .to_string();
    let raw_req = format!(
        "POST /route/codex/v1/responses HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body
    );

    let resp_text = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    let (up_head, up_body) = up_rx.await.unwrap();

    // Upstream received translated Anthropic `/v1/messages` request!
    assert!(up_head.starts_with("POST /v1/messages "));
    assert!(up_head.to_lowercase().contains("x-api-key: sk-anth-secret"));
    let up_json: Value = serde_json::from_str(&up_body).unwrap();
    assert_eq!(up_json["system"], "Be brief");
    assert_eq!(up_json["messages"][0]["role"], "user");

    // Client received translated OpenAI Responses JSON!
    let resp_body = resp_text.split("\r\n\r\n").nth(1).unwrap();
    let resp_json: Value = serde_json::from_str(resp_body).unwrap();
    assert_eq!(resp_json["object"], "response");
    assert_eq!(resp_json["status"], "completed");
    assert_eq!(
        resp_json["output"][0]["content"][0]["text"],
        "Hello from Anthropic"
    );
}

#[tokio::test]
async fn e2e_health_probe_keeps_resolved_binding_instead_of_default() {
    let anth_reply = json!({
        "id": "msg_health_1",
        "type": "message",
        "role": "assistant",
        "model": "model-b",
        "content": [{"type": "text", "text": "ok"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 3, "output_tokens": 1}
    })
    .to_string();
    let (up_port, up_rx) = start_mock_upstream("200 OK", "application/json", anth_reply).await;

    // 默认绑定指向一个已关闭的端口：若健康检查被改道，请求会在那里失败。
    let closed_port = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };

    let default_sub = SubscriptionAccount {
        id: "sub_default".into(),
        provider_id: "custom".into(),
        name: "Default".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", closed_port),
        api_key: "sk-default".into(),
        models: vec![ModelSpec::new("model-a", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let probe_sub = SubscriptionAccount {
        id: "sub_probe".into(),
        provider_id: "custom".into(),
        name: "Probe".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", up_port),
        api_key: "sk-probe".into(),
        models: vec![ModelSpec::new("model-b", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "claude-desktop".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding {
                sub_id: "sub_default".into(),
                model_id: "model-a".into(),
            },
            AgentBinding {
                sub_id: "sub_default".into(),
                model_id: "model-a".into(),
            },
            AgentBinding {
                sub_id: "sub_probe".into(),
                model_id: "model-b".into(),
            },
        ],
        default_binding: AgentBinding {
            sub_id: "sub_default".into(),
            model_id: "model-a".into(),
        },
        env: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![default_sub, probe_sub], vec![plan]);

    // Claude Desktop 健康检查：索引 2 的别名 claude-haiku-4-5 对应 sub_probe/model-b。
    let body = json!({
        "model": "claude-haiku-4-5",
        "max_tokens": 1,
        "messages": [{"role": "user", "content": "."}]
    })
    .to_string();
    let raw_req = format!(
        "POST /route/claude-desktop/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body
    );
    let resp_text = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;

    let (up_head, up_body) = tokio::time::timeout(std::time::Duration::from_secs(5), up_rx)
        .await
        .expect("health probe should reach the resolved binding, not the default")
        .unwrap();
    assert!(up_head.starts_with("POST /v1/messages "));
    let up_json: Value = serde_json::from_str(&up_body).unwrap();
    assert_eq!(up_json["model"], "model-b");
    assert_eq!(up_json["max_tokens"], 1);

    assert!(resp_text.starts_with("HTTP/1.1 200"));
    let resp_body = resp_text.split("\r\n\r\n").nth(1).unwrap();
    let resp_json: Value = serde_json::from_str(resp_body).unwrap();
    assert_eq!(resp_json["content"][0]["text"], "ok");
}

#[tokio::test]
async fn e2e_gateway_anthropic_client_to_openai_chat_streaming() {
    let chat_sse = concat!(
        "data: {\"id\":\"chat_e2e\",\"model\":\"deepseek-chat\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hi \"}}]}\n\n",
        "data: {\"id\":\"chat_e2e\",\"model\":\"deepseek-chat\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"there!\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"id\":\"chat_e2e\",\"model\":\"deepseek-chat\",\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
        "data: [DONE]\n\n"
    )
    .to_string();
    let (up_port, up_rx) = start_mock_upstream("200 OK", "text/event-stream", chat_sse).await;

    let sub = SubscriptionAccount {
        id: "sub_sf".into(),
        provider_id: "stepfun".into(), // OpenAI Chat only
        name: "StepFun".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", up_port),
        api_key: "sk-sf-key".into(),
        models: vec![ModelSpec::new("step-2-16k", 16, 4, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "claude".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_sf".into(),
            model_id: "step-2-16k".into(),
        }],
        default_binding: AgentBinding::default(),
        env: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    let body = json!({
        "model": "step-2-16k",
        "max_tokens": 512,
        "stream": true,
        "messages": [{"role": "user", "content": "hello"}]
    })
    .to_string();
    // Also test chunked incoming HTTP request body!
    let raw_req = format!(
        "POST /route/claude/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
        body.len(),
        body
    );

    let resp_text = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    let (up_head, up_body) = up_rx.await.unwrap();

    assert!(up_head.starts_with("POST /v1/chat/completions "));
    let up_json: Value = serde_json::from_str(&up_body).unwrap();
    assert_eq!(up_json["stream"], true);
    assert_eq!(up_json["stream_options"]["include_usage"], true);

    assert!(resp_text.contains("Content-Type: text/event-stream"));
    assert!(resp_text.contains("event: message_start"));
    assert!(resp_text.contains("\"text\":\"Hi \""));
    assert!(resp_text.contains("\"text\":\"there!\""));
    assert!(resp_text.contains("event: message_stop"));
}

#[tokio::test]
async fn e2e_gateway_same_protocol_anthropic_fast_path_lossless() {
    let anth_reply = json!({
        "id": "msg_pass",
        "type": "message",
        "role": "assistant",
        "model": "claude-sonnet-4",
        "content": [{"type": "text", "text": "Lossless!"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 5, "output_tokens": 2}
    })
    .to_string();
    let (up_port, up_rx) = start_mock_upstream("200 OK", "application/json", anth_reply).await;

    let sub = SubscriptionAccount {
        id: "sub_anth_pass".into(),
        provider_id: "custom".into(),
        name: "Anthropic Direct".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", up_port),
        api_key: "sk-direct".into(),
        models: vec![ModelSpec::new("claude-sonnet-4", 200, 16, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "claude".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_anth_pass".into(),
            model_id: "claude-sonnet-4".into(),
        }],
        default_binding: AgentBinding::default(),
        env: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    let body = json!({
        "model": "claude-sonnet-4[1m]",
        "max_tokens": 1024,
        "system": [{"type": "text", "text": "sys", "cache_control": {"type": "ephemeral", "ttl": "1h"}}],
        "messages": [{"role": "user", "content": "ping"}],
        "vendor_beta_extension": {"preserve": "yes"}
    })
    .to_string();
    let raw_req = format!(
        "POST /route/claude/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body
    );

    let resp_text = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    let (_up_head, up_body) = up_rx.await.unwrap();
    let up_json: Value = serde_json::from_str(&up_body).unwrap();

    // Model was normalized & rewritten, while unknown/beta fields survived losslessly!
    assert_eq!(up_json["model"], "claude-sonnet-4");
    assert_eq!(up_json["system"][0]["cache_control"]["ttl"], "1h");
    assert_eq!(up_json["vendor_beta_extension"]["preserve"], "yes");
    assert!(resp_text.contains("Lossless!"));
}

#[tokio::test]
async fn gateway_antigravity_openai_stream_with_image_to_openai_chat() {
    let upstream_sse = concat!(
        "data: {\"id\":\"chatcmpl-1\",\"model\":\"Qwen-Next\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"It is a red square.\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-1\",\"model\":\"Qwen-Next\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":5}}\n\n",
        "data: [DONE]\n\n"
    );
    let (up_port, up_rx) =
        start_mock_upstream("200 OK", "text/event-stream", upstream_sse.to_string()).await;

    let sub = SubscriptionAccount {
        id: "custom_test".into(),
        provider_id: "custom".into(),
        name: "Funde".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", up_port),
        api_key: "sk-test".into(),
        models: vec![ModelSpec::new("Qwen-Next", 200, 16, &["text", "image"], &[])],
        ..Default::default()
    };

    let plan = AgentConfigPlan {
        agent_id: "antigravity".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "custom_test".into(),
            model_id: "Qwen-Next".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "custom_test".into(),
            model_id: "Qwen-Next".into(),
        },
        env: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    // Simulate a clipboard screenshot: a local file carried as a file:// image_url reference,
    // which the gateway must hydrate into an inline data URI before forwarding.
    let img_path = std::env::temp_dir().join(format!("antigravity-shot-{}.png", std::process::id()));
    std::fs::write(&img_path, [0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]).unwrap();
    let img_url = format!("file://{}", img_path.to_string_lossy());

    let body = json!({
        "model": "Qwen-Next",
        "stream": true,
        "messages": [{
            "role": "user",
            "content": [
                {"type": "text", "text": "What is in this image?"},
                {"type": "image_url", "image_url": {"url": img_url}}
            ]
        }]
    })
    .to_string();
    let raw_req = format!(
        "POST /route/antigravity/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body
    );

    let resp_text = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    let (_up_head, up_body) = up_rx.await.unwrap();
    let up_json: Value = serde_json::from_str(&up_body).unwrap();

    assert_eq!(up_json["model"], "Qwen-Next");
    assert_eq!(up_json["stream"], true);
    assert_eq!(up_json["messages"][0]["content"][1]["type"], "image_url");
    // The file:// reference must have been hydrated into an inline data URI before forwarding.
    let up_url = up_json["messages"][0]["content"][1]["image_url"]["url"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        up_url.starts_with("data:image/png;base64,"),
        "expected hydrated data URI, got: {up_url}"
    );
    assert!(resp_text.contains("It is a red square."));
}

// =========================================================================
// 5. Live .env Quota Probe (Run manually via: cargo test -- --ignored --nocapture)
// =========================================================================

#[tokio::test]
#[ignore]
async fn live_quota_smoke_from_dotenv() {
    use std::collections::HashMap;
    let env_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join(".env");
    let raw = std::fs::read_to_string(&env_path).expect("read .env");
    let mut vars = HashMap::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = t.split_once('=') {
            vars.insert(k.trim().to_string(), v.trim().to_string());
        }
    }

    type LiveCase<'a> = (
        &'a str,
        &'a str,
        Option<&'a str>,
        Option<&'a str>,
        QuotaMode,
    );
    let cases: Vec<LiveCase> = vec![
        (
            "deepseek",
            "DEEPSEEK_API_KEY",
            Some("DEEPSEEK_BASE_URL"),
            None,
            QuotaMode::Balance,
        ),
        (
            "mimo",
            "XIAOMI_MIMO_API_KEY",
            Some("XIAOMI_MIMO_BASE_URL"),
            None,
            QuotaMode::Balance,
        ),
        (
            "minimax",
            "MINIMAX_API_KEY",
            Some("MINIMAX_BASE_URL"),
            None,
            QuotaMode::Window,
        ),
        (
            "opencode",
            "OPENCODE_API_KEY",
            Some("OPENCODE_BASE_URL"),
            None,
            QuotaMode::Window,
        ),
        (
            "command",
            "COMMAND_CODE_API_KEY",
            Some("COMMAND_CODE_BASE_URL"),
            None,
            QuotaMode::Window,
        ),
        (
            "glm",
            "ZCODE_API_KEY",
            Some("ZCODE_BASE_URL"),
            None,
            QuotaMode::Window,
        ),
        (
            "stepfun",
            "STEPFUN_API_KEY",
            Some("STEPFUN_BASE_URL"),
            None,
            QuotaMode::Window,
        ),
        (
            "stepfun-balance",
            "STEPFUN_API_KEY",
            Some("STEPFUN_BASE_URL"),
            None,
            QuotaMode::Balance,
        ),
        ("grok", "XAI_API_KEY", None, None, QuotaMode::Balance),
        ("custom-fundeai-token", "FUNDEAI_API_KEY", Some("FUNDEAI_BASE_URL"), Some("https://newapi.fundeai.cn/api/usage/token"), QuotaMode::Balance),
        ("custom-fundeai-sub", "FUNDEAI_API_KEY", Some("FUNDEAI_BASE_URL"), Some("https://newapi.fundeai.cn/v1/dashboard/billing/subscription"), QuotaMode::Balance),
        ("custom-fundeai-usage", "FUNDEAI_API_KEY", Some("FUNDEAI_BASE_URL"), Some("https://newapi.fundeai.cn/v1/dashboard/billing/usage"), QuotaMode::Balance),
        ("custom-newapi-token", "NEWAPI_API_KEY", Some("NEWAPI_BASE_URL"), Some("https://newapi.example.com/api/usage/token"), QuotaMode::Balance),
        ("custom-newapi-sub", "NEWAPI_API_KEY", Some("NEWAPI_BASE_URL"), Some("https://newapi.example.com/v1/dashboard/billing/subscription"), QuotaMode::Balance),
        ("custom-newapi-usage", "NEWAPI_API_KEY", Some("NEWAPI_BASE_URL"), Some("https://newapi.example.com/v1/dashboard/billing/usage"), QuotaMode::Balance),
    ];

    let client = reqwest::Client::new();
    for (name, key_var, url_var, quota_ep, mode) in cases {
        let prov_id = if name.starts_with("custom") {
            "custom"
        } else if name == "stepfun-balance" {
            "stepfun"
        } else {
            name
        };
        let Some(api_key) = vars.get(key_var).cloned() else {
            println!("SKIP {} (missing {})", name, key_var);
            continue;
        };
        let endpoint = url_var
            .and_then(|u| vars.get(u))
            .cloned()
            .unwrap_or_default();
        let sub = SubscriptionAccount {
            id: format!("live_{}", name),
            provider_id: prov_id.to_string(),
            name: name.to_string(),
            endpoint,
            quota_endpoint: quota_ep.unwrap_or("").to_string(),
            api_key,
            quota_mode: mode,
            ..Default::default()
        };
        let prov = providers::registry().get(prov_id).unwrap();
        let req = match prov.build_quota_request(&sub) {
            Some(r) => r,
            None => {
                println!("=== {} === NO QUOTA REQUEST", name);
                continue;
            }
        };
        println!(
            "=== {} === {} {}",
            name,
            if req.post { "POST" } else { "GET" },
            req.url
        );
        let mut builder = if req.post {
            client
                .post(&req.url)
                .body(req.body.clone().unwrap_or_default())
        } else {
            client.get(&req.url)
        };
        builder = builder.timeout(std::time::Duration::from_secs(15));
        for (k, v) in &req.headers {
            builder = builder.header(k, v);
        }
        match builder.send().await {
            Ok(resp) => {
                let status = resp.status().as_u16();
                let body = resp.text().await.unwrap_or_default();
                println!("HTTP {} RAW: {}", status, body);
                if status < 400 {
                    match prov.parse_quota_response(status, &body) {
                        Ok(snap) => {
                            let proj = quota::project_snapshot(&snap, mode);
                            println!(
                                "PARSED SNAPSHOT: {}",
                                serde_json::to_string_pretty(&snap).unwrap()
                            );
                            println!(
                                "PROJECTED: balance={:?}, windows={}, status_metrics={}, card_metrics={}",
                                proj.balance_text,
                                serde_json::to_string(&proj.windows).unwrap(),
                                serde_json::to_string(&proj.status_metrics).unwrap(),
                                serde_json::to_string(&proj.card_metrics).unwrap()
                            );
                        }
                        Err(e) => println!("PARSE ERROR: {}", e),
                    }
                }
            }
            Err(e) => println!("HTTP ERROR: {}", e),
        }
    }
}

#[test]
fn model_edits_refresh_only_enabled_agent_configs() {
    let plan = |agent_id: &str, enabled: bool| AgentConfigPlan {
        agent_id: agent_id.into(),
        enabled,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![],
        default_binding: AgentBinding::default(),
        env: Default::default(),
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
        env: Default::default(),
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
}

#[test]
fn regression_security_and_parsing_guards() {
    // 1. Skills path traversal validation
    assert!(crate::skills::validate_skill_id("valid-skill_1").is_ok());
    for bad in ["", ".", "..", "../secret", "a/b", "a\\b", "/etc/passwd"] {
        assert!(
            crate::skills::validate_skill_id(bad).is_err(),
            "expected invalid skill id: {:?}",
            bad
        );
    }

    // 2. Chunked decoder overflow guard (no panic)
    assert!(crate::gateway::http::try_decode_chunked(b"ffffffffffffffff\r\nhello\r\n").is_none());

    // 3. strip_bearer UTF-8 safety & join_endpoint_path version segment handling
    assert_eq!(crate::providers::strip_bearer("中文测试密钥"), "中文测试密钥");
    assert_eq!(crate::providers::strip_bearer("bearer sk-123"), "sk-123");
    assert_eq!(
        crate::providers::join_endpoint_path(
            "https://open.bigmodel.cn/api/coding/paas/v4",
            "/v1/chat/completions"
        ),
        "https://open.bigmodel.cn/api/coding/paas/v4/chat/completions"
    );
    assert_eq!(
        crate::providers::join_endpoint_path(
            "https://example.com/v1",
            "/v1beta/models"
        ),
        "https://example.com/v1/v1beta/models"
    );

    // 4. JSONC block comments, BOM, trailing commas
    let raw_jsonc = "\u{feff}{\n/* block comment */\n\"model\": \"gpt-5\", // line\n\"arr\": [1, 2,],\n}";
    let stripped = crate::agents::config_io::strip_jsonc(raw_jsonc);
    let parsed: Value = serde_json::from_str(&stripped).expect("valid jsonc");
    assert_eq!(parsed["model"], "gpt-5");
    assert_eq!(parsed["arr"], json!([1, 2]));

    // 5. Codex MCP block preservation
    let codex_cfg = "model = \"o3\"\n\n# --- providerdock mcp ---\n[mcp_servers.foo]\nurl = \"https://a.com\"\n# --- end providerdock mcp ---\n\n[projects.\"/tmp\"]\ntrust_level = \"trusted\"\n";
    let stripped_codex = crate::agents::codex::strip_codex_managed_mcp_block(codex_cfg);
    assert!(!stripped_codex.contains("[mcp_servers.foo]"));
    assert!(stripped_codex.contains("[projects.\"/tmp\"]"));

    // 旧版本标记块同样会被清理。
    let legacy_cfg = "model = \"o3\"\n\n# --- ai-sub-switch mcp ---\n[mcp_servers.foo]\nurl = \"https://a.com\"\n# --- end ai-sub-switch mcp ---\n\n[projects.\"/tmp\"]\ntrust_level = \"trusted\"\n";
    let stripped_legacy = crate::agents::codex::strip_codex_managed_mcp_block(legacy_cfg);
    assert!(!stripped_legacy.contains("[mcp_servers.foo]"));
    assert!(stripped_legacy.contains("[projects.\"/tmp\"]"));

    // 6. Quota common null fallback & negative currency formatting
    let w = json!({"total": null, "limit": 100, "used": 25});
    assert_eq!(
        crate::providers::quota_common::remaining_percent_from_window_obj(&w),
        Some(75)
    );
    assert_eq!(crate::quota::Currency::Usd.format_amount(-5.25), "-$5.25");
}

#[test]
fn regression_protocol_translation_edge_cases() {
    // 1. Anthropic non-streaming does not double-count cached input tokens
    let anth = codec_for(WireProtocol::Anthropic);
    let resp = crate::protocol::ir::CanonicalResponse {
        id: "r1".into(),
        model: "claude-sonnet-4".into(),
        content: vec![crate::protocol::ir::ContentPart::Text {
            text: "ok".into(),
            cache_control: None,
        }],
        stop_reason: crate::protocol::ir::StopReason::EndTurn,
        usage: crate::protocol::ir::Usage {
            input_tokens: 1000,
            output_tokens: 50,
            cache_read_tokens: 800,
            cache_creation_tokens: 0,
            input_includes_cache: true,
            upstream_cost: 0.0,
        },
    };
    let encoded = anth.encode_response(&resp).unwrap();
    assert_eq!(encoded["usage"]["input_tokens"], 200);
    assert_eq!(encoded["usage"]["cache_read_input_tokens"], 800);

    // 2. Anthropic encode_request respects reasoning_effort: "none" and omits tool_choice without tools
    let oai = codec_for(WireProtocol::OpenAiChat);
    let req = oai
        .decode_request(&json!({
            "model": "claude-sonnet-4",
            "reasoning_effort": "none",
            "tool_choice": "required",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap();
    let anth_req = anth.encode_request(&req).unwrap();
    assert!(anth_req.get("thinking").is_none());
    assert!(anth_req.get("tool_choice").is_none());

    // 3. Zero-arg tool call streams "{}" in OpenAI Chat and Responses
    let mut chat_enc = oai.create_stream_encoder("gpt-4o");
    let mut frames = Vec::new();
    for ev in [
        crate::protocol::ir::CanonicalStreamEvent::ToolCallStart {
            index: 0,
            id: "call_1".into(),
            name: "ping".into(),
        },
        crate::protocol::ir::CanonicalStreamEvent::ToolCallEnd { index: 0 },
        crate::protocol::ir::CanonicalStreamEvent::MessageEnd {
            stop_reason: crate::protocol::ir::StopReason::ToolUse,
            usage: None,
        },
    ] {
        for f in chat_enc.encode_event(&ev) {
            frames.push(String::from_utf8_lossy(&f).to_string());
        }
    }
    let joined = frames.join("");
    assert!(joined.contains(r#""arguments":"{}""#), "got: {}", joined);

    // 4. OpenAI Responses coalesces reasoning + assistant message into single Assistant turn
    let resp_codec = codec_for(WireProtocol::OpenAiResponses);
    let decoded = resp_codec
        .decode_request(&json!({
            "model": "o3",
            "input": [
                {"type": "reasoning", "summary": [{"type": "summary_text", "text": "thinking..."}]},
                {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "answer"}]}
            ]
        }))
        .unwrap();
    assert_eq!(decoded.messages.len(), 1);
    assert_eq!(decoded.messages[0].role, crate::protocol::ir::Role::Assistant);
    assert_eq!(decoded.messages[0].content.len(), 2);

    // 5. OpenAI Responses stream decoder extracts response.failed error from response.error.message
    let mut r_dec = resp_codec.create_stream_decoder("o3");
    let evs = r_dec.push_sse_event(
        Some("response.failed"),
        r#"{"type":"response.failed","response":{"error":{"message":"rate limit hit"}}}"#,
    );
    assert!(matches!(
        evs.first(),
        Some(crate::protocol::ir::CanonicalStreamEvent::Error { message }) if message == "rate limit hit"
    ));
    assert!(r_dec.finish().is_empty());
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
        env: Default::default(),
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
fn grok_build_strip_managed_blocks() {
    let text = r#"# user comment
[models]
default = "providerdock-1-1"

[model.providerdock-1-1]
model = "glm-4.7"

[model.my-own]
model = "claude"

# --- providerdock mcp ---
[mcp_servers.github]
command = "npx"
# --- end providerdock mcp ---

[mcp_servers.user]
url = "https://example.com/mcp"
"#;
    let stripped = crate::agents::grok_build::strip_grok_managed_blocks(text, true);
    assert!(!stripped.contains("providerdock-"), "应移除托管模型表：\n{}", stripped);
    assert!(!stripped.contains("providerdock mcp"), "应移除托管 MCP 标记块：\n{}", stripped);
    assert!(stripped.contains("[model.my-own]"), "应保留用户模型表：\n{}", stripped);
    assert!(stripped.contains("[mcp_servers.user]"), "应保留用户 MCP：\n{}", stripped);
    assert!(stripped.contains("# user comment"), "应保留注释：\n{}", stripped);

    // 旧版本标记块同样会被清理。
    let legacy = text
        .replace("providerdock mcp", "ai-sub-switch mcp")
        .replace("end providerdock mcp", "end ai-sub-switch mcp");
    let stripped_legacy = crate::agents::grok_build::strip_grok_managed_blocks(&legacy, true);
    assert!(!stripped_legacy.contains("[mcp_servers.github]"));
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
struct TempHomeGuard {
    prev: Option<std::ffi::OsString>,
    var: &'static str,
    _lock: std::sync::MutexGuard<'static, ()>,
}

static TEST_HOME_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl TempHomeGuard {
    fn set(path: &std::path::Path) -> Self {
        let lock = TEST_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(unix)]
        let key = "HOME";
        #[cfg(windows)]
        let key = "USERPROFILE";
        let prev = std::env::var_os(key);
        std::env::set_var(key, path);
        Self {
            prev,
            var: key,
            _lock: lock,
        }
    }
}

impl Drop for TempHomeGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var(self.var, v),
            None => std::env::remove_var(self.var),
        }
    }
}

#[test]
fn migrates_legacy_app_dir() {
    let home = std::env::temp_dir().join(format!("providerdock-migrate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let legacy = home.join(".ai-sub-switch");
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::write(legacy.join("data.db"), b"x").unwrap();

    crate::paths::migrate_legacy_app_dir_in(&home).unwrap();

    assert!(home.join(".providerdock").join("data.db").exists());
    assert!(!legacy.exists());
    let _ = std::fs::remove_dir_all(&home);
}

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
    let existing = "[mcp_servers.node_repl]\ncommand = \"node_repl.exe\"\n\n# --- ai-sub-switch mcp ---\n[mcp_servers.old]\nurl = \"https://old.example.com/mcp\"\n# --- end ai-sub-switch mcp ---\n";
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
        &[
            ("# --- providerdock mcp ---", "# --- end providerdock mcp ---"),
            ("# --- ai-sub-switch mcp ---", "# --- end ai-sub-switch mcp ---"),
        ],
    )
    .unwrap();
    let merged = merged.text;
    assert_eq!(merged.matches("[mcp_servers.node_repl]").count(), 1);
    assert!(merged.contains("[mcp_servers.qt]"));
    assert!(!merged.contains("[mcp_servers.old]"), "旧围栏内的条目应被移除");
    assert!(!merged.contains("mcp ---"), "不应再写围栏注释：\n{}", merged);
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
    let claude = crate::agents::config_io::mcp_json_map(&servers, false);
    assert_eq!(claude["local"]["env"]["A"], json!("1"));
    let opencode = crate::agents::config_io::mcp_json_map(&servers, true);
    assert_eq!(opencode["local"]["environment"]["A"], json!("1"));

    let toml = "[mcp_servers.node_repl]\ncommand = \"node.exe\"\nargs = []\n\n[mcp_servers.node_repl.env]\nFOO = \"bar\"\n";
    let scanned = crate::agents::config_io::scan_toml_mcp(toml);
    assert_eq!(scanned.len(), 1);
    assert_eq!(scanned[0]["transport"], json!("node.exe"));
    assert_eq!(scanned[0]["env"]["FOO"], json!("bar"));
}

#[test]
fn codex_build_config_preserves_user_sections_and_replaces_legacy_keys() {
    let existing = r#"model = "o3"
model_provider = "ai-sub-switch"
model_catalog_json = "C:\\old\\catalog.json"

# user comment
[projects."/tmp"]
trust_level = "trusted"

# --- ai-sub-switch mcp ---
[mcp_servers.user]
url = "https://example.com/mcp"
# --- end ai-sub-switch mcp ---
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
        env: Default::default(),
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
    assert!(!out.contains("[model_providers.ai-sub-switch]"));
    assert!(!out.contains("model_provider = \"ai-sub-switch\""));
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
        env: Default::default(),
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
fn disabled_agent_preselected_mcp_syncs_on_enable() {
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
        env: Default::default(),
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

    // 1. 未启用态勾选 MCP：只保存目标关系，不写磁盘配置
    let mcp_msg = crate::ops::mcp::toggle_mcp_target(&app, "mcp-1", "opencode");
    assert!(mcp_msg.contains("启用 Agent 后写入配置"), "msg={}", mcp_msg);
    assert!(!cfg_path.exists());

    // 2. 启用 Agent：同时写入模型配置与预勾选的 MCP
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
        env: Default::default(),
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
    assert_eq!(pi.local_usage_capability().support, "full");
    assert!(pi.local_usage_source().is_some());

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
        env: Default::default(),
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

trait PlanCtxHelper {
    fn pipe_ctx<'a>(&'a self, subs: &'a [SubscriptionAccount]) -> agents::PlanCtx<'a>;
}

impl PlanCtxHelper for AgentConfigPlan {
    fn pipe_ctx<'a>(&'a self, subs: &'a [SubscriptionAccount]) -> agents::PlanCtx<'a> {
        agents::PlanCtx {
            plan: self,
            subscriptions: subs,
        }
    }
}

#[tokio::test]
async fn gateway_pi_route_chat_and_responses() {
    // 1. OpenAI Chat Completions 透传与用量落库
    let chat_reply = json!({
        "id": "chatcmpl_pi",
        "object": "chat.completion",
        "model": "qwen3.8-27b",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "ok-chat"},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 120, "completion_tokens": 18}
    })
    .to_string();
    let (chat_port, chat_rx) = start_mock_upstream("200 OK", "application/json", chat_reply).await;

    // 2. OpenAI Responses 透传与用量落库
    let resp_reply = json!({
        "id": "resp_pi",
        "object": "response",
        "status": "completed",
        "model": "gpt-5",
        "output": [{
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": "ok-responses"}]
        }],
        "usage": {"input_tokens": 80, "output_tokens": 12}
    })
    .to_string();
    let (resp_port, resp_rx) = start_mock_upstream("200 OK", "application/json", resp_reply).await;

    let sub_chat = SubscriptionAccount {
        id: "pi_chat".into(),
        provider_id: "custom".into(),
        name: "Pi Chat".into(),
        protocol: "openai-completions".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", chat_port),
        api_key: "sk-pi-chat".into(),
        models: vec![ModelSpec::new("qwen3.8-27b", 235, 10, &["text"], &[])],
        ..Default::default()
    };
    let sub_resp = SubscriptionAccount {
        id: "pi_resp".into(),
        provider_id: "custom".into(),
        name: "Pi Resp".into(),
        protocol: "openai-responses".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", resp_port),
        api_key: "sk-pi-resp".into(),
        models: vec![ModelSpec::new("gpt-5", 400, 128, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "pi".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding {
                sub_id: "pi_chat".into(),
                model_id: "qwen3.8-27b".into(),
            },
            AgentBinding {
                sub_id: "pi_resp".into(),
                model_id: "gpt-5".into(),
            },
        ],
        default_binding: AgentBinding {
            sub_id: "pi_chat".into(),
            model_id: "qwen3.8-27b".into(),
        },
        env: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub_chat, sub_resp], vec![plan]);

    let chat_body = json!({
        "model": "qwen3.8-27b",
        "messages": [{"role": "user", "content": "hi"}],
        "tools": [{"type": "function", "function": {"name": "read", "parameters": {"type": "object"}}}]
    })
    .to_string();
    let chat_raw = format!(
        "POST /route/pi/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Session-Id: ses-pi-chat\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        chat_body.len(),
        chat_body
    );
    let chat_res = send_to_gateway_pipeline(app.clone(), chat_raw.as_bytes()).await;
    let (_head1, up1) = chat_rx.await.unwrap();
    let up1_json: Value = serde_json::from_str(&up1).unwrap();
    assert_eq!(up1_json["model"], "qwen3.8-27b");
    assert!(chat_res.contains("ok-chat"));

    let resp_body = json!({
        "model": "gpt-5",
        "input": "hi",
        "tools": [{"type": "function", "name": "read", "parameters": {"type": "object"}}]
    })
    .to_string();
    let resp_raw = format!(
        "POST /route/pi/v1/responses HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Session-Id: ses-pi-resp\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        resp_body.len(),
        resp_body
    );
    let resp_res = send_to_gateway_pipeline(app.clone(), resp_raw.as_bytes()).await;
    let (_head2, up2) = resp_rx.await.unwrap();
    let up2_json: Value = serde_json::from_str(&up2).unwrap();
    assert_eq!(up2_json["model"], "gpt-5");
    assert!(resp_res.contains("ok-responses"));

    let logs = app.db.lock().unwrap().load_usage_logs(50).unwrap();
    let pi_logs: Vec<_> = logs
        .iter()
        .filter(|r| r.get("agent").and_then(|v| v.as_str()) == Some("pi"))
        .collect();
    assert_eq!(pi_logs.len(), 2, "两条 /route/pi 请求都应落库: {:?}", logs);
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
    std::fs::write(codex.join("ai-sub-switch-model-catalog.json"), "{}").unwrap();
    std::fs::write(
        codex.join("auth.json"),
        r#"{"auth_mode":"chatgpt","OPENAI_API_KEY":"sk-x","tokens":{"access_token":"keep-me"}}"#,
    ).unwrap();
    mk_bak("codex", "config.toml.orig");
    mk_bak("codex_auth", "auth.json.orig");
    agents::codex::reset_codex_in(&codex, &backups).unwrap();
    assert_eq!(std::fs::read_to_string(codex.join("config.toml")).unwrap(), "");
    assert!(!codex.join("providerdock-model-catalog.json").exists());
    assert!(!codex.join("ai-sub-switch-model-catalog.json").exists());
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
    assert_eq!(std::fs::read_to_string(omp.join("config.yml")).unwrap(), "");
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
        env: Default::default(),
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
        env: Default::default(),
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
        env: Default::default(),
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
        env: Default::default(),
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
        "GPT 5"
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
        env: Default::default(),
    };
    let subs = vec![sub.clone()];
    let ctx = agents::PlanCtx {
        plan: &plan,
        subscriptions: &subs,
    };
    let omp = agents::registry().get("omp").unwrap();
    let yml = omp.preview_config(&ctx);
    assert!(yml.contains("input: [text, image]"), "got:\n{}", yml);
    assert!(!yml.contains("image/png"), "got:\n{}", yml);
    assert!(!yml.contains("image/jpeg"), "got:\n{}", yml);
    assert!(!yml.contains("pdf"), "got:\n{}", yml);
    assert!(!yml.contains("video"), "got:\n{}", yml);
    assert!(yml.contains("efforts: [low, high, max]"), "got:\n{}", yml);
    assert!(!yml.contains("efforts: [none"), "got:\n{}", yml);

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
        env: Default::default(),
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
    assert_eq!(opts.len(), 3);
    assert_eq!(opts[0]["model"], "qwen-next");
    assert_eq!(opts[0]["label"], "Qwen Next");
    assert_eq!(opts[0]["description"], "Provider A · qwen-next");
    assert_eq!(opts[0]["behavesAs"], "claude-sonnet-4-6");

    assert_eq!(opts[1]["model"], "glm-5.4");
    assert_eq!(opts[1]["label"], "glm-5.4");
    assert_eq!(opts[1]["description"], "Provider A");
    assert!(opts[1].get("behavesAs").is_none());

    assert_eq!(opts[2]["model"], "claude-sonnet-4-6");
    assert!(opts[2].get("behavesAs").is_none());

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
        env: Default::default(),
    };

    // 1. OpenCode (proxy + direct)
    let oc = agents::registry().get("opencode").unwrap();
    for mode in ["proxy", "direct"] {
        let plan = mk_plan("opencode", mode);
        let ctx = agents::PlanCtx { plan: &plan, subscriptions: &subs };
        let v: Value = serde_json::from_str(&oc.preview_config(&ctx)).unwrap();
        let prov_key = if mode == "proxy" { "providerdock" } else { "custom_959e77" };
        assert_eq!(v["providers"][prov_key]["models"]["qwen-next"]["name"], "qwen4 35b a3b");
        assert_eq!(v["providers"][prov_key]["models"]["glm-5.4"]["name"], "glm-5.4");
    }

    // 2. omp (proxy + direct): 双引号包裹且保持原样显示名称
    let omp = agents::registry().get("omp").unwrap();
    for mode in ["proxy", "direct"] {
        let plan = mk_plan("omp", mode);
        let ctx = agents::PlanCtx { plan: &plan, subscriptions: &subs };
        let yml = omp.preview_config(&ctx);
        assert!(yml.contains("      - id: \"qwen-next\"\n        name: \"qwen4 35b a3b\""), "got:\n{}", yml);
        assert!(yml.contains("      - id: \"glm-5.4\"\n        name: \"glm-5.4\""), "got:\n{}", yml);
        assert!(!yml.contains("qwen4 35b a3b (富德数智)"), "got:\n{}", yml);
    }

    // 3. Pi (proxy + direct)
    let pi = agents::registry().get("pi").unwrap();
    for mode in ["proxy", "direct"] {
        let plan = mk_plan("pi", mode);
        let ctx = agents::PlanCtx { plan: &plan, subscriptions: &subs };
        let v: Value = serde_json::from_str(&pi.preview_config(&ctx)).unwrap();
        let prov_key = if mode == "proxy" { "providerdock" } else { "custom_959e77" };
        let models = v["providers"][prov_key]["models"].as_array().unwrap();
        assert_eq!(models[0]["name"], "qwen4 35b a3b");
        assert_eq!(models[1]["name"], "glm-5.4");
    }

    // 4. Grok Build (proxy + direct)
    let gb = agents::registry().get("grok-build").unwrap();
    for mode in ["proxy", "direct"] {
        let plan = mk_plan("grok-build", mode);
        let ctx = agents::PlanCtx { plan: &plan, subscriptions: &subs };
        let doc: toml_edit::DocumentMut = gb.preview_config(&ctx).parse().unwrap();
        assert_eq!(doc["model"]["providerdock-1-1"]["name"].as_str(), Some("qwen4 35b a3b"));
        assert_eq!(doc["model"]["providerdock-2-2"]["name"].as_str(), Some("glm-5.4"));
    }

    // 5. Antigravity (proxy + direct)
    let ag = agents::registry().get("antigravity").unwrap();
    for mode in ["proxy", "direct"] {
        let plan = mk_plan("antigravity", mode);
        let ctx = agents::PlanCtx { plan: &plan, subscriptions: &subs };
        let v: Value = serde_json::from_str(&ag.preview_config(&ctx)).unwrap();
        let list = v["models"]["list"].as_array().unwrap();
        assert_eq!(list[0]["displayName"], "qwen4 35b a3b");
        assert_eq!(list[1]["displayName"], "glm-5.4");
    }

    // 6. Claude Desktop
    let cd = agents::registry().get("claude-desktop").unwrap();
    let cd_plan = mk_plan("claude-desktop", "proxy");
    let cd_ctx = agents::PlanCtx { plan: &cd_plan, subscriptions: &subs };
    let cd_v: Value = serde_json::from_str(&cd.preview_config(&cd_ctx)).unwrap();
    assert_eq!(cd_v["inferenceModels"][0]["labelOverride"], "qwen4 35b a3b");
    assert_eq!(cd_v["inferenceModels"][1]["labelOverride"], "glm-5.4");

    // 7. Claude Code
    let cc = agents::registry().get("claude").unwrap();
    let cc_plan = mk_plan("claude", "proxy");
    let cc_ctx = agents::PlanCtx { plan: &cc_plan, subscriptions: &subs };
    let cc_v: Value = serde_json::from_str(&cc.preview_config(&cc_ctx)).unwrap();
    assert_eq!(cc_v["modelPicker"]["options"][0]["label"], "qwen4 35b a3b");
    assert_eq!(cc_v["modelPicker"]["options"][1]["label"], "glm-5.4");

    // 8. Codex model catalog
    let codex = agents::registry().get("codex").unwrap();
    let codex_plan = mk_plan("codex", "proxy");
    let codex_ctx = agents::PlanCtx { plan: &codex_plan, subscriptions: &subs };
    codex.setup(&codex_ctx).unwrap();
    let catalog: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join(".codex/providerdock-model-catalog.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(catalog["models"][0]["display_name"], "qwen4 35b a3b");
    assert_eq!(catalog["models"][1]["display_name"], "glm-5.4");

    // 9. Gateway /v1/models
    let local_resp = oc
        .handle_local_endpoint("GET", "/v1/models", b"", &subs, Some(&mk_plan("opencode", "proxy")))
        .unwrap();
    let local_json: Value = serde_json::from_slice(&local_resp.body).unwrap();
    assert_eq!(local_json["data"][0]["display_name"], "qwen4 35b a3b");
    assert_eq!(local_json["data"][1]["display_name"], "glm-5.4");

    let _ = std::fs::remove_dir_all(&dir);
}
