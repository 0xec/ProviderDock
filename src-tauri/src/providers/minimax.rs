use crate::model::{ModelSpec, ProviderDescriptor, SubscriptionAccount, WireProtocol};
use crate::providers::quota_common::{epoch_to_ms, parse_generic_quota, pct_clamp};
use crate::providers::{Provider, QuotaRequest};
use crate::quota::*;
use chrono::Local;
use serde_json::{json, Value};

pub struct MiniMaxProvider;

impl Provider for MiniMaxProvider {
    fn id(&self) -> &str {
        "minimax"
    }

    fn icon_file(&self) -> &str {
        "minimax-color.svg"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: "minimax".into(),
            display_name: "MiniMax".into(),
            icon_glyph: "⫼".into(),
            supported_protocols: vec!["OpenAI".into(), "Anthropic".into()],
            quota_mode: "window".into(),
            default_endpoint: "https://api.minimaxi.com/v1".into(),
            default_models: vec![
                ModelSpec::new(
                    "MiniMax-M2.5",
                    200,
                    16,
                    &["text", "image"],
                    &["low", "high"],
                ),
                ModelSpec::new("MiniMax-M2.1", 200, 8, &["text"], &[]),
            ],
            remote_catalog: ["MiniMax-M2.5", "MiniMax-M2.1", "MiniMax-Text-01"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }

    fn resolve_endpoint(&self, sub: &SubscriptionAccount, protocol: WireProtocol) -> String {
        let ep = sub.endpoint.trim().trim_end_matches('/');
        if protocol == WireProtocol::Anthropic {
            let base = ep.strip_suffix("/v1").unwrap_or(ep);
            if base.to_lowercase().ends_with("/anthropic") {
                return base.to_string();
            }
            return format!("{}/anthropic", base);
        }
        ep.to_string()
    }

    fn build_quota_request(&self, sub: &SubscriptionAccount) -> Option<QuotaRequest> {
        let url = if sub.quota_endpoint.trim().is_empty() {
            "https://api.minimaxi.com/v1/token_plan/remains"
        } else {
            sub.quota_endpoint.trim()
        };
        Some(QuotaRequest::get(url).bearer(&sub.api_key))
    }

    fn parse_quota_response(&self, _status: u16, body: &str) -> Result<QuotaSnapshot, String> {
        let root: Value =
            serde_json::from_str(body).map_err(|_| "响应不是有效 JSON".to_string())?;
        let models = match root.get("model_remains").and_then(|v| v.as_array()) {
            Some(m) if !m.is_empty() => m,
            _ => {
                let base = root.get("base_resp").cloned().unwrap_or(json!({}));
                let code = base
                    .get("status_code")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                let msg = base
                    .get("status_msg")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if code != 0 && !msg.is_empty() {
                    return Err(msg.to_string());
                }
                return parse_generic_quota(body);
            }
        };

        let primary_index = models
            .iter()
            .position(|m| {
                m.get("model_name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.eq_ignore_ascii_case("general"))
                    .unwrap_or(false)
            })
            .unwrap_or(0);

        let mut snap = QuotaSnapshot::now();
        let primary = &models[primary_index];

        let primary_name = primary
            .get("model_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if !primary_name.is_empty() && !primary_name.eq_ignore_ascii_case("general") {
            snap.extras.push(QuotaExtra {
                label: "模型".into(),
                value: primary_name.into(),
            });
        }

        push_minimax_item_windows(&mut snap, primary, None);

        for (i, item) in models.iter().enumerate() {
            if i == primary_index {
                continue;
            }
            let raw_name = item
                .get("model_name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            let scope = if raw_name == "video" {
                "视频额度"
            } else if raw_name.is_empty() {
                "其他额度"
            } else {
                raw_name
            };
            push_minimax_item_windows(&mut snap, item, Some(scope.to_string()));
        }

        Ok(snap)
    }
}

fn minimax_reset(obj: &Value, end_key: &str, remains_key: &str) -> ResetSchedule {
    let end_raw = obj.get(end_key).and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
    if end_raw > 0 {
        return ResetSchedule::AtEpochMs(epoch_to_ms(end_raw));
    }
    let remains_ms = obj.get(remains_key).and_then(|v| v.as_f64()).unwrap_or(0.0) as i64;
    if remains_ms > 0 {
        return ResetSchedule::AtEpochMs(Local::now().timestamp_millis() + remains_ms);
    }
    ResetSchedule::Rolling
}

fn minimax_interval_percent(m: &Value) -> i32 {
    if let Some(p) = m
        .get("current_interval_remaining_percent")
        .and_then(|v| v.as_f64())
    {
        return pct_clamp(p.round() as i64);
    }
    let total = m
        .get("current_interval_total_count")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let used = m
        .get("current_interval_usage_count")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    if total > 0.0 {
        pct_clamp(100 - (used / total * 100.0).round() as i64)
    } else {
        100
    }
}

fn minimax_weekly_percent(m: &Value) -> i32 {
    if let Some(p) = m
        .get("current_weekly_remaining_percent")
        .and_then(|v| v.as_f64())
    {
        return pct_clamp(p.round() as i64);
    }
    let total = m
        .get("current_weekly_total_count")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let used = m
        .get("current_weekly_usage_count")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    if total > 0.0 {
        pct_clamp(100 - (used / total * 100.0).round() as i64)
    } else {
        100
    }
}

fn push_minimax_item_windows(snap: &mut QuotaSnapshot, item: &Value, scope: Option<String>) {
    let span_ms = item.get("end_time").and_then(|v| v.as_f64()).unwrap_or(0.0) as i64
        - item
            .get("start_time")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0) as i64;
    let period = if span_ms >= 80_000_000 {
        WindowPeriod::Daily
    } else {
        WindowPeriod::FiveHour
    };

    let mut rw = RateWindow::new(
        period,
        minimax_interval_percent(item),
        minimax_reset(item, "end_time", "remains_time"),
    );
    if let Some(ref sc) = scope {
        rw = rw.with_scope(sc.clone());
    }
    let total_5h = item
        .get("current_interval_total_count")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    let used_5h = item
        .get("current_interval_usage_count")
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);
    if total_5h > 0.0 {
        rw = rw.with_quantity(QuotaQuantity::new(
            used_5h,
            total_5h,
            (total_5h - used_5h).max(0.0),
            QuotaUnit::Requests,
        ));
    }
    snap.windows.push(rw);

    if item.get("current_weekly_total_count").is_some()
        || item.get("current_weekly_remaining_percent").is_some()
    {
        let mut wk = RateWindow::new(
            WindowPeriod::Weekly,
            minimax_weekly_percent(item),
            minimax_reset(item, "weekly_end_time", "weekly_remains_time"),
        );
        if let Some(sc) = scope {
            wk = wk.with_scope(sc);
        }
        let total = item
            .get("current_weekly_total_count")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        let used = item
            .get("current_weekly_usage_count")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        if total > 0.0 {
            wk = wk.with_quantity(QuotaQuantity::new(
                used,
                total,
                (total - used).max(0.0),
                QuotaUnit::Requests,
            ));
        }
        snap.windows.push(wk);
    }
}
