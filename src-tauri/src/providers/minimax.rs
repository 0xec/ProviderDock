use crate::model::{ModelSpec, ProviderDescriptor, SubscriptionAccount, WireProtocol};
use crate::providers::quota_common::{epoch_to_ms, js_num, parse_generic_quota, parse_reset_value, pct_clamp};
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
        }
    }

    fn resolve_endpoint(&self, sub: &SubscriptionAccount, protocol: WireProtocol) -> String {
        let ep_owned = {
            let raw = sub.endpoint.trim().trim_end_matches('/');
            if raw.is_empty() {
                self.default_endpoint_for_mode(sub.quota_mode)
            } else {
                raw.to_string()
            }
        };
        let ep = ep_owned.trim_end_matches('/');
        if protocol == WireProtocol::Anthropic {
            let base = ep.strip_suffix("/v1").unwrap_or(ep);
            if base.to_lowercase().ends_with("/anthropic") {
                return base.to_string();
            }
            return format!("{}/anthropic", base);
        }
        ep.to_string()
    }

    fn official_hosts(&self) -> &'static [&'static str] {
        &["api.minimaxi.com", "api.minimax.io"]
    }

    fn build_quota_request(&self, sub: &SubscriptionAccount) -> Option<QuotaRequest> {
        let custom = sub.quota_endpoint.trim();
        if custom.is_empty() && !self.allows_builtin_quota_endpoint(sub) {
            return None;
        }
        let url = if custom.is_empty() {
            let host = reqwest::Url::parse(sub.endpoint.trim())
                .ok()
                .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
                .unwrap_or_default();
            if host == "minimax.io" || host.ends_with(".minimax.io") {
                "https://api.minimax.io/v1/api/openplatform/coding_plan/remains"
            } else {
                "https://api.minimaxi.com/v1/token_plan/remains"
            }
        } else {
            custom
        };
        Some(QuotaRequest::get(url).bearer(&sub.api_key))
    }

    fn parse_quota_response(&self, _status: u16, body: &str) -> Result<QuotaSnapshot, String> {
        parse_minimax_body(body, true)
    }

    fn fetch_quota<'a>(
        &'a self,
        ctx: &'a crate::providers::QuotaFetchCtx<'a>,
    ) -> crate::providers::BoxFuture<'a, Result<QuotaSnapshot, String>> {
        Box::pin(async move {
            let sub = ctx.sub;
            if sub.api_key.trim().is_empty() {
                return Err("未配置 API Key".into());
            }
            let req = self
                .build_quota_request(sub)
                .ok_or_else(|| "该 Provider 未配置额度查询接口".to_string())?;
            crate::providers::validate_quota_url(&req.url)?;
            let host = reqwest::Url::parse(&req.url)
                .ok()
                .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
                .unwrap_or_default();
            let is_china = !(host == "minimax.io" || host.ends_with(".minimax.io"));
            let mut builder = ctx
                .client
                .get(&req.url)
                .timeout(std::time::Duration::from_secs(15));
            for (k, v) in &req.headers {
                builder = builder.header(k, v);
            }
            let resp = builder.send().await.map_err(|e| e.without_url().to_string())?;
            let status = resp.status();
            let body = crate::providers::read_quota_body_bounded(resp, 2 * 1024 * 1024).await?;
            if !status.is_success() {
                let snippet: String = body.chars().take(160).collect();
                return Err(format!("HTTP {}: {}", status.as_u16(), snippet));
            }
            parse_minimax_body(&body, is_china)
        })
    }
}

fn parse_minimax_body(body: &str, is_china: bool) -> Result<QuotaSnapshot, String> {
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

    push_minimax_item_windows(&mut snap, primary, None, is_china);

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
        push_minimax_item_windows(&mut snap, item, Some(scope.to_string()), is_china);
    }

    Ok(snap)
}

fn minimax_reset(obj: &Value, end_key: &str, remains_key: &str) -> ResetSchedule {
    if let Some(v) = obj.get(end_key) {
        let parsed = parse_reset_value(v);
        if parsed != ResetSchedule::Unknown {
            return parsed;
        }
    }
    let remains_ms = obj.get(remains_key).and_then(js_num).unwrap_or(0.0) as i64;
    if remains_ms > 0 {
        return ResetSchedule::AtEpochMs(Local::now().timestamp_millis().saturating_add(remains_ms));
    }
    ResetSchedule::Rolling
}

fn minimax_interval_percent(m: &Value, is_china: bool) -> i32 {
    if let Some(p) = m
        .get("current_interval_remaining_percent")
        .and_then(js_num)
    {
        return pct_clamp(p.round() as i64);
    }
    let total = m
        .get("current_interval_total_count")
        .and_then(js_num)
        .unwrap_or(0.0);
    let raw_count = m
        .get("current_interval_usage_count")
        .and_then(js_num)
        .unwrap_or(0.0);
    if total > 0.0 {
        let remaining = if is_china {
            (total - raw_count).max(0.0)
        } else {
            raw_count.clamp(0.0, total)
        };
        pct_clamp((remaining / total * 100.0).round() as i64)
    } else {
        100
    }
}

fn minimax_weekly_percent(m: &Value, is_china: bool) -> i32 {
    if let Some(p) = m
        .get("current_weekly_remaining_percent")
        .and_then(js_num)
    {
        return pct_clamp(p.round() as i64);
    }
    let total = m
        .get("current_weekly_total_count")
        .and_then(js_num)
        .unwrap_or(0.0);
    let raw_count = m
        .get("current_weekly_usage_count")
        .and_then(js_num)
        .unwrap_or(0.0);
    if total > 0.0 {
        let remaining = if is_china {
            (total - raw_count).max(0.0)
        } else {
            raw_count.clamp(0.0, total)
        };
        pct_clamp((remaining / total * 100.0).round() as i64)
    } else {
        100
    }
}

fn push_minimax_item_windows(
    snap: &mut QuotaSnapshot,
    item: &Value,
    scope: Option<String>,
    is_china: bool,
) {
    let start_raw = item.get("start_time").and_then(js_num).unwrap_or(0.0) as i64;
    let end_raw = item.get("end_time").and_then(js_num).unwrap_or(0.0) as i64;
    let span_ms = if start_raw > 0 && end_raw > start_raw {
        epoch_to_ms(end_raw).saturating_sub(epoch_to_ms(start_raw))
    } else {
        0
    };
    let period = if span_ms >= 80_000_000 {
        WindowPeriod::Daily
    } else {
        WindowPeriod::FiveHour
    };

    let mut rw = RateWindow::new(
        period,
        minimax_interval_percent(item, is_china),
        minimax_reset(item, "end_time", "remains_time"),
    );
    if let Some(ref sc) = scope {
        rw = rw.with_scope(sc.clone());
    }
    let total_5h = item
        .get("current_interval_total_count")
        .and_then(js_num)
        .unwrap_or(0.0);
    let raw_5h = item
        .get("current_interval_usage_count")
        .and_then(js_num)
        .unwrap_or(0.0);
    let (used_5h, rem_5h) = if is_china {
        (raw_5h, (total_5h - raw_5h).max(0.0))
    } else {
        ((total_5h - raw_5h).max(0.0), raw_5h.clamp(0.0, total_5h))
    };
    if total_5h > 0.0 {
        rw = rw.with_quantity(QuotaQuantity::new(
            used_5h,
            total_5h,
            rem_5h,
            QuotaUnit::Requests,
        ));
    }
    snap.windows.push(rw);

    if item.get("current_weekly_total_count").is_some()
        || item.get("current_weekly_remaining_percent").is_some()
    {
        let mut wk = RateWindow::new(
            WindowPeriod::Weekly,
            minimax_weekly_percent(item, is_china),
            minimax_reset(item, "weekly_end_time", "weekly_remains_time"),
        );
        if let Some(sc) = scope {
            wk = wk.with_scope(sc);
        }
        let total = item
            .get("current_weekly_total_count")
            .and_then(js_num)
            .unwrap_or(0.0);
        let raw_w = item
            .get("current_weekly_usage_count")
            .and_then(js_num)
            .unwrap_or(0.0);
        let (used_w, rem_w) = if is_china {
            (raw_w, (total - raw_w).max(0.0))
        } else {
            ((total - raw_w).max(0.0), raw_w.clamp(0.0, total))
        };
        if total > 0.0 {
            wk = wk.with_quantity(QuotaQuantity::new(
                used_w,
                total,
                rem_w,
                QuotaUnit::Requests,
            ));
        }
        snap.windows.push(wk);
    }
}
