use crate::icons;
use crate::model::*;
use crate::providers::{self, UpstreamBuildCtx};
use crate::quota::{self, AccountQuotaStatus, BalanceKind, ResetSchedule, WindowPeriod};
use serde_json::json;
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
        method: "POST",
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

#[test]
fn command_upstream_request_injects_session_id_header() {
    let prov = providers::registry().get("command").unwrap();
    let sub = SubscriptionAccount {
        id: "sub_cmd".into(),
        provider_id: "command".into(),
        name: "Command".into(),
        endpoint: "https://api.commandcode.ai/provider/v1".into(),
        api_key: "cmd_test".into(),
        ..Default::default()
    };

    for (protocol, path, expected_url) in [
        (
            WireProtocol::OpenAiChat,
            "/v1/chat/completions",
            "https://api.commandcode.ai/provider/v1/chat/completions",
        ),
        (
            WireProtocol::OpenAiResponses,
            "/v1/responses",
            "https://api.commandcode.ai/provider/v1/responses",
        ),
        (
            WireProtocol::Anthropic,
            "/v1/messages",
            "https://api.commandcode.ai/provider/v1/messages",
        ),
    ] {
        let req = prov.build_upstream_request(&UpstreamBuildCtx {
            sub: &sub,
            method: "POST",
            client_headers: &[],
            session_id: "ses_cmd_123",
            upstream_path: path,
            body: b"{}",
            upstream_protocol: protocol,
        });
        assert_eq!(req.url, expected_url);
        assert!(req
            .headers
            .iter()
            .any(|(k, v)| k == "CommandCode-Session-Id" && v == "ses_cmd_123"));
    }

    // Empty session_id falls back to client_headers or a generated ses_* ID.
    let from_header = prov.build_upstream_request(&UpstreamBuildCtx {
        sub: &sub,
        method: "POST",
        client_headers: &[("commandcode-session-id".into(), "client-ses-42".into())],
        session_id: "",
        upstream_path: "/v1/chat/completions",
        body: b"{}",
        upstream_protocol: WireProtocol::OpenAiChat,
    });
    assert!(from_header
        .headers
        .iter()
        .any(|(k, v)| k == "CommandCode-Session-Id" && v == "client-ses-42"));

    let generated = prov.build_upstream_request(&UpstreamBuildCtx {
        sub: &sub,
        method: "POST",
        client_headers: &[],
        session_id: "   ",
        upstream_path: "/v1/chat/completions",
        body: b"{}",
        upstream_protocol: WireProtocol::OpenAiChat,
    });
    let gen_val = generated
        .headers
        .iter()
        .find(|(k, _)| k == "CommandCode-Session-Id")
        .map(|(_, v)| v.as_str())
        .unwrap();
    assert!(gen_val.starts_with("ses_") && gen_val.len() <= 256);

    // Overlong or non-ASCII session_id is normalized deterministically into <=256 printable ASCII.
    let long_raw = "x".repeat(300);
    let normalized = prov.build_upstream_request(&UpstreamBuildCtx {
        sub: &sub,
        method: "POST",
        client_headers: &[],
        session_id: &long_raw,
        upstream_path: "/v1/chat/completions",
        body: b"{}",
        upstream_protocol: WireProtocol::OpenAiChat,
    });
    let norm_val = normalized
        .headers
        .iter()
        .find(|(k, _)| k == "CommandCode-Session-Id")
        .map(|(_, v)| v.as_str())
        .unwrap();
    assert!(norm_val.len() <= 256 && norm_val.is_ascii());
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
fn builtin_quota_requests_require_official_endpoint_without_explicit_quota_url() {
    // (provider id, official endpoint, quota mode)
    let cases: &[(&str, &str, QuotaMode)] = &[
        ("deepseek", "https://api.deepseek.com/v1", QuotaMode::Balance),
        ("glm", "https://open.bigmodel.cn/api/coding/paas/v4", QuotaMode::Window),
        ("stepfun", "https://api.stepfun.com/step_plan/v1", QuotaMode::Window),
        ("mimo", "https://token-plan-cn.xiaomimimo.com/v1", QuotaMode::Window),
        ("minimax", "https://api.minimaxi.com/v1", QuotaMode::Window),
        ("command", "https://api.commandcode.ai/provider/v1", QuotaMode::Balance),
        ("grok", "https://api.x.ai/v1", QuotaMode::Balance),
        ("opencode", "https://opencode.ai/inference/go/openai/v1", QuotaMode::Window),
    ];
    for &(id, official_ep, mode) in cases {
        let prov = providers::registry().get(id).unwrap();
        let official = SubscriptionAccount {
            id: format!("sub_{id}_official"),
            provider_id: id.into(),
            endpoint: official_ep.into(),
            api_key: "sk-test".into(),
            quota_mode: mode,
            ..Default::default()
        };
        let req = prov
            .build_quota_request(&official)
            .unwrap_or_else(|| panic!("{id}: official endpoint must support built-in quota"));
        assert!(
            req.url.starts_with("https://"),
            "{id}: unexpected built-in quota url {}",
            req.url
        );

        // A relay/custom inference endpoint must not receive the stored key on the
        // vendor's official quota host unless the user sets quota_endpoint explicitly.
        let relay = SubscriptionAccount {
            endpoint: "https://relay.example/v1".into(),
            ..official.clone()
        };
        assert!(
            prov.build_quota_request(&relay).is_none(),
            "{id}: custom endpoint leaked built-in quota request"
        );

        // Explicit quota_endpoint is honored for custom endpoints.
        let explicit = SubscriptionAccount {
            endpoint: "https://relay.example/v1".into(),
            quota_endpoint: "https://relay.example/quota".into(),
            ..official.clone()
        };
        let custom_req = prov
            .build_quota_request(&explicit)
            .unwrap_or_else(|| panic!("{id}: explicit quota endpoint must be used"));
        assert_eq!(custom_req.url, "https://relay.example/quota");

        // Look-alike host suffix is not official.
        let official_host = reqwest::Url::parse(official_ep).unwrap().host_str().unwrap().to_string();
        let lookalike = SubscriptionAccount {
            endpoint: format!("https://{official_host}.evil.example/v1"),
            ..official.clone()
        };
        assert!(
            prov.build_quota_request(&lookalike).is_none(),
            "{id}: look-alike host must not be treated as official"
        );
    }

    // MiniMax international official host selects the minimax.io quota endpoint.
    let minimax = providers::registry().get("minimax").unwrap();
    let intl = SubscriptionAccount {
        id: "sub_mm_intl".into(),
        provider_id: "minimax".into(),
        endpoint: "https://api.minimax.io/v1".into(),
        api_key: "sk-test".into(),
        quota_mode: QuotaMode::Window,
        ..Default::default()
    };
    assert!(minimax
        .build_quota_request(&intl)
        .unwrap()
        .url
        .contains("api.minimax.io"));

    // OpenCode only treats an exact `/go` path segment as Go mode.
    let oc = providers::registry().get("opencode").unwrap();
    let google_like = SubscriptionAccount {
        id: "sub_oc_google".into(),
        provider_id: "opencode".into(),
        endpoint: "https://opencode.ai/inference/google/v1".into(),
        api_key: "sk-test".into(),
        quota_mode: QuotaMode::Balance,
        ..Default::default()
    };
    assert!(oc.build_quota_request(&google_like).is_none());
}
