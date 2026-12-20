use crate::model::{ModelSpec, ProviderDescriptor, QuotaMode, SubscriptionAccount, WireProtocol};
use crate::providers::quota_common::{
    classify_period_str, js_num_or, parse_generic_quota, parse_reset_value, pct_clamp,
};
use crate::providers::{strip_bearer, Provider, QuotaRequest};
use crate::quota::*;
use serde_json::{json, Value};

pub struct StepFunProvider;

impl Provider for StepFunProvider {
    fn id(&self) -> &str {
        "stepfun"
    }

    fn icon_file(&self) -> &str {
        "stepfun-color.svg"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: "stepfun".into(),
            display_name: "StepFun 阶跃星辰".into(),
            icon_glyph: "▤".into(),
            supported_protocols: vec![
                "OpenAI Chat".into(),
                "OpenAI Responses".into(),
                "Anthropic".into(),
            ],
            quota_mode: "window".into(),
            default_endpoint: "https://api.stepfun.com/step_plan/v1".into(),
            default_models: vec![
                ModelSpec::new(
                    "step-3.7-flash",
                    262,
                    16,
                    &["text", "image"],
                    &["low", "medium", "high"],
                ),
                ModelSpec::new("step-2-16k", 16, 4, &["text"], &[]),
                ModelSpec::new("step-1o-turbo-vision", 32, 8, &["text", "image"], &[]),
            ],
        }
    }

    fn default_endpoint_for_mode(&self, mode: QuotaMode) -> String {
        match mode {
            QuotaMode::Window => "https://api.stepfun.com/step_plan/v1".to_string(),
            QuotaMode::Balance | QuotaMode::None => "https://api.stepfun.com/v1".to_string(),
        }
    }

    fn supported_protocols(&self) -> Vec<WireProtocol> {
        vec![
            WireProtocol::OpenAiChat,
            WireProtocol::OpenAiResponses,
            WireProtocol::Anthropic,
        ]
    }

    fn resolve_upstream_protocol(
        &self,
        sub: &SubscriptionAccount,
        incoming: WireProtocol,
        _model_id: &str,
    ) -> WireProtocol {
        if !sub.protocol.contains('/') {
            if let Some(configured) = WireProtocol::from_label(&sub.protocol) {
                if sub.quota_mode != QuotaMode::Balance || configured == WireProtocol::OpenAiChat {
                    return configured;
                }
            }
        }
        // Pay-as-you-go (/v1) only supports Chat Completions; Step Plan (/step_plan/v1) supports all three.
        if sub.quota_mode == QuotaMode::Balance {
            WireProtocol::OpenAiChat
        } else {
            incoming
        }
    }

    fn resolve_endpoint(&self, sub: &SubscriptionAccount, protocol: WireProtocol) -> String {
        let ep = sub.endpoint.trim().trim_end_matches('/');
        let lower = ep.to_lowercase();
        let is_official_or_empty = ep.is_empty()
            || lower == "https://api.stepfun.com"
            || lower == "https://api.stepfun.com/v1"
            || lower == "https://api.stepfun.com/step_plan"
            || lower == "https://api.stepfun.com/step_plan/v1";

        if is_official_or_empty {
            return match (sub.quota_mode, protocol) {
                (QuotaMode::Balance | QuotaMode::None, WireProtocol::Anthropic) => {
                    "https://api.stepfun.com".to_string()
                }
                (QuotaMode::Balance | QuotaMode::None, _) => "https://api.stepfun.com/v1".to_string(),
                (QuotaMode::Window, WireProtocol::Anthropic) => {
                    "https://api.stepfun.com/step_plan".to_string()
                }
                (QuotaMode::Window, _) => "https://api.stepfun.com/step_plan/v1".to_string(),
            };
        }

        if protocol == WireProtocol::Anthropic {
            ep.strip_suffix("/v1").unwrap_or(ep).to_string()
        } else {
            ep.to_string()
        }
    }

    fn official_hosts(&self) -> &'static [&'static str] {
        &["api.stepfun.com", "platform.stepfun.com"]
    }

    fn build_quota_request(&self, sub: &SubscriptionAccount) -> Option<QuotaRequest> {
        let raw_key = strip_bearer(&sub.api_key);
        let oasis = raw_key.starts_with("eyJ") || raw_key.contains("Oasis-Token=");
        let custom = sub.quota_endpoint.trim();
        if custom.is_empty() && !self.allows_builtin_quota_endpoint(sub) {
            return None;
        }

        let req = if sub.quota_mode == QuotaMode::Balance {
            let url = if custom.is_empty() {
                "https://api.stepfun.com/v1/accounts"
            } else {
                custom
            };
            QuotaRequest::get(url).bearer(&sub.api_key)
        } else if oasis {
            let url = if custom.is_empty() {
                "https://platform.stepfun.com/api/step.openapi.devcenter.Dashboard/QueryStepPlanRateLimit"
            } else {
                custom
            };
            let cookie = if raw_key.contains("Oasis-Token=") {
                raw_key
            } else {
                format!("Oasis-Token={}", raw_key)
            };
            QuotaRequest::post_json(url, "{}").header("Cookie", cookie)
        } else {
            let url = if custom.is_empty() {
                "https://api.stepfun.com/step_plan/v1/usage"
            } else {
                custom
            };
            QuotaRequest::get(url).bearer(&sub.api_key)
        };
        Some(req)
    }

    fn parse_quota_response(&self, _status: u16, body: &str) -> Result<QuotaSnapshot, String> {
        let root: Value =
            serde_json::from_str(body).map_err(|_| "响应不是有效 JSON".to_string())?;
        if !root.is_object() {
            return Err("响应不是有效 JSON".into());
        }
        if root.get("quota").map(|q| q.is_object()).unwrap_or(false)
            && (root.get("schema_version").is_some()
                || root["quota"].get("credit_buckets").is_some()
                || root["quota"].get("windows").is_some())
        {
            return parse_step_plan_usage(&root);
        }
        if root.get("five_hour_usage_left_rate").is_some()
            || root.get("weekly_usage_left_rate").is_some()
            || root.get("plan_credit_rate_limit").is_some()
        {
            return parse_stepfun_dashboard(&root);
        }
        let data = if root.get("data").map(|v| v.is_object()).unwrap_or(false) {
            &root["data"]
        } else {
            &root
        };
        if data.get("balance").is_some()
            || data.get("total_cash_balance").is_some()
            || data.get("total_voucher_balance").is_some()
        {
            return Ok(parse_stepfun_balance(data));
        }

        let mut total = js_num_or(data.get("total_credits").unwrap_or(&json!(-1)), -1.0);
        if total < 0.0 {
            total = js_num_or(data.get("total_quota").unwrap_or(&json!(-1)), -1.0);
        }
        if total < 0.0 {
            total = js_num_or(data.get("limit").unwrap_or(&json!(-1)), -1.0);
        }
        let mut remaining = js_num_or(data.get("remaining_credits").unwrap_or(&json!(-1)), -1.0);
        if remaining < 0.0 {
            remaining = js_num_or(data.get("remaining_quota").unwrap_or(&json!(-1)), -1.0);
        }
        if remaining < 0.0 {
            remaining = js_num_or(data.get("remaining").unwrap_or(&json!(-1)), -1.0);
        }
        let mut used = js_num_or(data.get("used_credits").unwrap_or(&json!(-1)), -1.0);
        if used < 0.0 {
            used = js_num_or(data.get("used_quota").unwrap_or(&json!(-1)), -1.0);
        }
        if used < 0.0 {
            used = js_num_or(data.get("used").unwrap_or(&json!(-1)), -1.0);
        }
        if used < 0.0 && total > 0.0 && remaining >= 0.0 {
            used = total - remaining;
        }
        let percent = if total > 0.0 && remaining >= 0.0 {
            pct_clamp((remaining / total * 100.0).round() as i64)
        } else if total > 0.0 && used >= 0.0 {
            pct_clamp(100 - (used / total * 100.0).round() as i64)
        } else if remaining > 0.0 {
            100
        } else {
            return parse_generic_quota(body);
        };

        let mut snap = QuotaSnapshot::now();
        snap.windows.push(RateWindow::new(
            WindowPeriod::Monthly,
            percent,
            reset_from_keys(data, &["expire_at", "reset_at", "next_reset_time"]),
        ));
        Ok(snap)
    }
}

fn reset_from_keys(obj: &Value, keys: &[&str]) -> ResetSchedule {
    for key in keys {
        if let Some(v) = obj.get(*key) {
            let parsed = parse_reset_value(v);
            if parsed != ResetSchedule::Unknown {
                return parsed;
            }
        }
    }
    ResetSchedule::Rolling
}

fn parse_step_plan_usage(root: &Value) -> Result<QuotaSnapshot, String> {
    let mut snap = QuotaSnapshot::now();
    let plan = root.get("plan").cloned().unwrap_or(json!({}));
    let plan_name = plan
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let subscription = plan.get("subscription").cloned().unwrap_or(json!({}));
    let expires_at_ms = reset_from_keys(
        &subscription,
        &["expires_at_ms", "expire_at_ms", "expires_at", "expire_at"],
    )
    .epoch_ms();
    if !plan_name.is_empty() || expires_at_ms.is_some() {
        snap.plan = Some(PlanInfo {
            name: plan_name,
            expires_at_ms,
        });
    }

    let quota = root.get("quota").cloned().unwrap_or(json!({}));
    let has_allowed = quota.get("allowed").is_some();
    let allowed = quota
        .get("allowed")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let reason = quota
        .get("reason")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if has_allowed && !allowed {
        snap.status = AccountQuotaStatus::Limited { reason };
    } else if !reason.is_empty() {
        snap.extras.push(QuotaExtra {
            label: "额度状态".into(),
            value: reason,
        });
    }

    if let Some(windows) = quota.get("windows").and_then(|v| v.as_array()) {
        for window in windows {
            let remaining = if let Some(up) = window
                .get("used_percent")
                .and_then(|v| v.as_f64())
                .or_else(|| window.get("usedPercent").and_then(|v| v.as_f64()))
            {
                Some(pct_clamp(100i64.saturating_sub(up.round() as i64)))
            } else {
                window
                    .get("left_rate")
                    .and_then(|v| v.as_f64())
                    .map(|lr| pct_clamp((lr * 100.0).round() as i64))
            };
            let Some(remaining) = remaining else {
                continue;
            };
            let raw_name = window
                .get("type")
                .and_then(|v| v.as_str())
                .or_else(|| window.get("name").and_then(|v| v.as_str()))
                .or_else(|| window.get("window").and_then(|v| v.as_str()))
                .unwrap_or("额度");
            snap.windows.push(RateWindow::new(
                classify_period_str(raw_name),
                remaining,
                reset_from_keys(
                    window,
                    &[
                        "resets_at_ms",
                        "reset_at_ms",
                        "resets_at",
                        "reset_at",
                        "expires_at_ms",
                        "expire_at_ms",
                    ],
                ),
            ));
        }
    }

    if let Some(buckets) = quota.get("credit_buckets").and_then(|v| v.as_array()) {
        let mut total = 0.0;
        let mut remaining_credits = 0.0;
        let mut weighted_used = -1.0;
        let mut earliest_reset: i64 = 0;

        for bucket in buckets {
            let b_total = js_num_or(bucket.get("total").unwrap_or(&json!(0)), 0.0);
            let b_remaining = js_num_or(bucket.get("remaining").unwrap_or(&json!(0)), 0.0);
            total += b_total;
            remaining_credits += b_remaining;
            if weighted_used < 0.0 {
                if let Some(up) = bucket
                    .get("used_percent")
                    .and_then(|v| v.as_f64())
                    .or_else(|| bucket.get("usedPercent").and_then(|v| v.as_f64()))
                {
                    weighted_used = up;
                }
            }
            let reset = reset_from_keys(
                bucket,
                &[
                    "resets_at_ms",
                    "reset_at_ms",
                    "expires_at_ms",
                    "expire_at_ms",
                ],
            )
            .epoch_ms()
            .unwrap_or(0);
            if reset > 0 && (earliest_reset == 0 || reset < earliest_reset) {
                earliest_reset = reset;
            }
            let b_type = bucket
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if b_total > 0.0 && (buckets.len() > 1 || b_type != "subscription") {
                let b_used = (b_total - b_remaining).max(0.0);
                let label = match b_type {
                    "subscription" => "订阅额度",
                    "topup" => "加油包",
                    "" => "额度明细",
                    other => other,
                };
                snap.extras.push(QuotaExtra {
                    label: label.into(),
                    value: format!(
                        "{} / {} (余 {})",
                        format_compact_number(b_used),
                        format_compact_number(b_total),
                        format_compact_number(b_remaining)
                    ),
                });
            }
        }
        if !buckets.is_empty() {
            let remaining = if total > 0.0 {
                pct_clamp((remaining_credits / total * 100.0).round() as i64)
            } else if weighted_used >= 0.0 {
                pct_clamp(100i64.saturating_sub(weighted_used.round() as i64))
            } else {
                100
            };
            let reset = if earliest_reset > 0 {
                ResetSchedule::AtEpochMs(earliest_reset)
            } else {
                ResetSchedule::Rolling
            };
            let mut rw = RateWindow::new(WindowPeriod::Monthly, remaining, reset);
            if total > 0.0 {
                rw = rw.with_quantity(QuotaQuantity::new(
                    (total - remaining_credits).max(0.0),
                    total,
                    remaining_credits,
                    QuotaUnit::Credits,
                ));
            }
            snap.windows.push(rw);
        }
    }

    if snap.windows.is_empty() {
        return Err("StepFun 未返回可用额度窗口".into());
    }
    Ok(snap)
}

fn parse_stepfun_dashboard(root: &Value) -> Result<QuotaSnapshot, String> {
    let mut snap = QuotaSnapshot::now();
    let plan_family = root
        .get("plan_family")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    if plan_family != 2 {
        let five = js_num_or(
            root.get("five_hour_usage_left_rate").unwrap_or(&json!(-1)),
            -1.0,
        );
        if five >= 0.0 {
            snap.windows.push(RateWindow::new(
                WindowPeriod::FiveHour,
                pct_clamp((five * 100.0).round() as i64),
                reset_from_keys(root, &["five_hour_usage_reset_time"]),
            ));
        }
        let weekly = js_num_or(
            root.get("weekly_usage_left_rate").unwrap_or(&json!(-1)),
            -1.0,
        );
        if weekly >= 0.0 {
            snap.windows.push(RateWindow::new(
                WindowPeriod::Weekly,
                pct_clamp((weekly * 100.0).round() as i64),
                reset_from_keys(root, &["weekly_usage_reset_time"]),
            ));
        }
    }
    let credit = root
        .get("plan_credit_rate_limit")
        .cloned()
        .unwrap_or(json!({}));
    let mut credit_left = js_num_or(
        credit
            .get("subscription_credit_left_rate")
            .unwrap_or(&json!(-1)),
        -1.0,
    );
    if credit_left < 0.0 {
        credit_left = js_num_or(
            credit.get("topup_credit_left_rate").unwrap_or(&json!(-1)),
            -1.0,
        );
    }
    let mut total = 0.0;
    let mut residual = 0.0;
    if let Some(buckets) = credit.get("credit_buckets").and_then(|v| v.as_array()) {
        for b in buckets {
            total += js_num_or(b.get("credit_total").unwrap_or(&json!(0)), 0.0);
            residual += js_num_or(b.get("credit_residual").unwrap_or(&json!(0)), 0.0);
        }
    }
    if total > 0.0 {
        credit_left = residual / total;
    }
    if credit_left >= 0.0 {
        snap.windows.push(RateWindow::new(
            WindowPeriod::Monthly,
            pct_clamp((credit_left * 100.0).round() as i64),
            reset_from_keys(&credit, &["subscription_credit_reset_time"]),
        ));
    }
    if snap.windows.is_empty() {
        return Err("StepFun 未返回可用额度窗口".into());
    }
    Ok(snap)
}

fn parse_stepfun_balance(data: &Value) -> QuotaSnapshot {
    let mut snap = QuotaSnapshot::now();
    let cash = js_num_or(data.get("total_cash_balance").unwrap_or(&json!(0)), 0.0);
    let voucher = js_num_or(data.get("total_voucher_balance").unwrap_or(&json!(0)), 0.0);
    let mut total = if let Some(b) = data.get("balance") {
        js_num_or(b, 0.0)
    } else {
        cash + voucher
    };
    if total <= 0.0 && (cash > 0.0 || voucher > 0.0) {
        total = cash + voucher;
    }
    let mut components = vec![];
    if data.get("total_cash_balance").is_some() {
        components.push(BalanceComponent {
            label: "现金".into(),
            amount: cash,
            currency: Currency::Cny,
        });
    }
    if data.get("total_voucher_balance").is_some() {
        components.push(BalanceComponent {
            label: "代金券".into(),
            amount: voucher,
            currency: Currency::Cny,
        });
    }
    snap.balances.push(BalanceBucket {
        label: Some("余额".into()),
        currency: Currency::Cny,
        kind: BalanceKind::Available { amount: total },
        components,
        expires_at_ms: None,
    });
    snap
}
