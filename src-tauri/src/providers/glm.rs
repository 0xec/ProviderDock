use crate::model::{ModelSpec, ProviderDescriptor, QuotaMode, SubscriptionAccount, WireProtocol};
use crate::providers::quota_common::{epoch_to_ms, js_i64, parse_generic_quota, pct_clamp};
use crate::providers::{strip_bearer, Provider, QuotaRequest};
use crate::quota::*;
use serde_json::{json, Value};

pub struct GlmProvider;

impl Provider for GlmProvider {
    fn id(&self) -> &str {
        "glm"
    }

    fn icon_file(&self) -> &str {
        "zhipu-color.svg"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: "glm".into(),
            display_name: "GLM 智谱".into(),
            icon_glyph: "Z".into(),
            supported_protocols: vec!["Anthropic".into(), "OpenAI".into()],
            quota_mode: "window".into(),
            default_endpoint: "https://open.bigmodel.cn/api/coding/paas/v4".into(),
            default_models: vec![
                ModelSpec::new(
                    "glm-4.7",
                    200,
                    16,
                    &["text", "image", "pdf"],
                    &["low", "medium", "high"],
                ),
                ModelSpec::new("glm-4-plus", 128, 8, &["text", "image"], &[]),
            ],
            remote_catalog: ["glm-4.7", "glm-4-plus", "glm-4-air", "glm-4-flash"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        }
    }

    fn default_endpoint_for_mode(&self, mode: QuotaMode) -> String {
        match mode {
            QuotaMode::Window => "https://open.bigmodel.cn/api/coding/paas/v4".to_string(),
            QuotaMode::Balance | QuotaMode::None => {
                "https://open.bigmodel.cn/api/paas/v4".to_string()
            }
        }
    }

    fn resolve_endpoint(&self, sub: &SubscriptionAccount, protocol: WireProtocol) -> String {
        let ep = sub.endpoint.trim().trim_end_matches('/');
        let lower = ep.to_lowercase();
        let is_official_or_empty = ep.is_empty()
            || lower == "https://open.bigmodel.cn/api/paas/v4"
            || lower == "https://open.bigmodel.cn/api/coding/paas/v4"
            || lower == "https://open.bigmodel.cn/api/anthropic";

        if is_official_or_empty {
            if protocol == WireProtocol::Anthropic {
                return "https://open.bigmodel.cn/api/anthropic".to_string();
            }
            return self.default_endpoint_for_mode(sub.quota_mode);
        }

        if protocol == WireProtocol::Anthropic {
            return ep.strip_suffix("/v1").unwrap_or(ep).to_string();
        }
        ep.to_string()
    }

    fn build_quota_request(&self, sub: &SubscriptionAccount) -> Option<QuotaRequest> {
        let custom = sub.quota_endpoint.trim();
        let url = if custom.is_empty() {
            format!(
                "https://open.bigmodel.cn/api/monitor/usage/quota/limit?type={}",
                if sub.team_id.trim().is_empty() { 1 } else { 2 }
            )
        } else {
            custom.to_string()
        };
        // GLM monitor endpoint expects raw API key in Authorization header (no "Bearer " prefix)
        let mut req = QuotaRequest::get(url).header("Authorization", strip_bearer(&sub.api_key));
        if !sub.team_id.is_empty() {
            req = req.header("bigmodel-organization", sub.team_id.clone());
        }
        if !sub.project_id.is_empty() {
            req = req.header("bigmodel-project", sub.project_id.clone());
        }
        Some(req)
    }

    fn parse_quota_response(&self, _status: u16, body: &str) -> Result<QuotaSnapshot, String> {
        let root: Value =
            serde_json::from_str(body).map_err(|_| "响应不是有效 JSON".to_string())?;
        let data = if root.get("data").map(|v| v.is_object()).unwrap_or(false) {
            &root["data"]
        } else {
            &root
        };
        let mut snap = QuotaSnapshot::now();

        if let Some(level) = data.get("level").and_then(|v| v.as_str()) {
            if !level.trim().is_empty() {
                snap.plan = Some(PlanInfo {
                    name: level.trim().to_string(),
                    expires_at_ms: None,
                });
            }
        }

        if let Some(limits) = data.get("limits").and_then(|v| v.as_array()) {
            for limit in limits {
                let ty = limit.get("type").and_then(|v| v.as_str()).unwrap_or("");
                let supported = ty == "TOKENS_LIMIT"
                    || ty == "TIME_LIMIT"
                    || ty == "CREDIT_LIMIT"
                    || limit.get("percentage").is_some();
                if !supported {
                    continue;
                }
                let remaining = if let Some(p) = limit.get("percentage").and_then(|v| v.as_f64()) {
                    Some(pct_clamp(100 - p.round() as i64))
                } else if let Some(usage) = limit.get("usage").and_then(|v| v.as_f64()) {
                    if usage > 0.0 {
                        let current = limit
                            .get("currentValue")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.0);
                        Some(pct_clamp(100 - (current / usage * 100.0).round() as i64))
                    } else {
                        None
                    }
                } else {
                    None
                };
                let Some(remaining) = remaining else {
                    continue;
                };

                let period = glm_window_period(limit);
                let next_ms = js_i64(limit.get("nextResetTime").unwrap_or(&json!(0)), 0);
                let reset = if next_ms > 0 {
                    ResetSchedule::AtEpochMs(epoch_to_ms(next_ms))
                } else {
                    ResetSchedule::Rolling
                };

                let mut rw = RateWindow::new(period, remaining, reset);
                if let (Some(usage_cap), Some(current)) = (
                    limit.get("usage").and_then(|v| v.as_f64()),
                    limit.get("currentValue").and_then(|v| v.as_f64()),
                ) {
                    let rem = limit
                        .get("remaining")
                        .and_then(|v| v.as_f64())
                        .unwrap_or_else(|| (usage_cap - current).max(0.0));
                    let unit = if ty == "TOKENS_LIMIT" {
                        QuotaUnit::Tokens
                    } else {
                        QuotaUnit::Credits
                    };
                    rw = rw.with_quantity(QuotaQuantity::new(current, usage_cap, rem, unit));
                }
                snap.windows.push(rw);
            }
        }

        if !snap.windows.is_empty() {
            return Ok(snap);
        }

        let explicit_failure = root
            .get("success")
            .and_then(|v| v.as_bool())
            .map(|b| !b)
            .unwrap_or(false)
            || root
                .get("code")
                .and_then(|v| v.as_i64())
                .map(|c| c != 200)
                .unwrap_or(false);
        let msg = root
            .get("msg")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if explicit_failure && !msg.is_empty() {
            return Err(msg);
        }

        parse_generic_quota(body)
    }
}

fn glm_window_period(limit: &Value) -> WindowPeriod {
    let unit = limit.get("unit").and_then(|v| v.as_i64()).unwrap_or(0);
    let number = limit.get("number").and_then(|v| v.as_i64()).unwrap_or(0);
    match unit {
        3 => {
            if number == 5 || number <= 0 {
                WindowPeriod::FiveHour
            } else {
                WindowPeriod::RollingHours(number as u32)
            }
        }
        6 => {
            if number <= 1 {
                WindowPeriod::Weekly
            } else {
                WindowPeriod::Custom(format!("{}周", number))
            }
        }
        5 => {
            if number <= 1 {
                WindowPeriod::Monthly
            } else {
                WindowPeriod::Custom(format!("{}月", number))
            }
        }
        4 => {
            if number == 7 {
                WindowPeriod::Weekly
            } else if number <= 1 {
                WindowPeriod::Daily
            } else {
                WindowPeriod::RollingDays(number as u32)
            }
        }
        _ => {
            let t = limit.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if t == "TOKENS_LIMIT" {
                WindowPeriod::FiveHour
            } else if t == "TIME_LIMIT" {
                WindowPeriod::Weekly
            } else {
                WindowPeriod::Custom(if t.is_empty() { "额度" } else { t }.to_string())
            }
        }
    }
}
