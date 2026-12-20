use crate::model::{ModelSpec, ProviderDescriptor, QuotaMode, SubscriptionAccount, WireProtocol};
use crate::providers::quota_common::{js_num, js_num_or, parse_generic_quota, parse_reset_value, pct_clamp};
use crate::providers::{strip_bearer, Provider, QuotaRequest};
use crate::quota::*;
use serde_json::{json, Value};

pub struct MimoProvider;

impl Provider for MimoProvider {
    fn id(&self) -> &str {
        "mimo"
    }

    fn icon_file(&self) -> &str {
        "mimo.svg"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: "mimo".into(),
            display_name: "小米 MiMo".into(),
            icon_glyph: "∞".into(),
            supported_protocols: vec!["OpenAI".into()],
            quota_mode: "window".into(),
            default_endpoint: "https://api.xiaomimimo.com/v1".into(),
            default_models: vec![
                ModelSpec::new("mimo-v2-flash", 128, 8, &["text"], &[]),
                ModelSpec::new("mimo-pro", 128, 16, &["text", "image"], &["low", "high"]),
            ],
        }
    }

    fn default_endpoint_for_mode(&self, mode: QuotaMode) -> String {
        match mode {
            QuotaMode::Window => "https://token-plan-cn.xiaomimimo.com/v1".to_string(),
            QuotaMode::Balance | QuotaMode::None => "https://api.xiaomimimo.com/v1".to_string(),
        }
    }

    fn resolve_upstream_protocol(
        &self,
        _sub: &SubscriptionAccount,
        _incoming: WireProtocol,
        _model_id: &str,
    ) -> WireProtocol {
        WireProtocol::OpenAiChat
    }

    fn resolve_endpoint(&self, sub: &SubscriptionAccount, protocol: WireProtocol) -> String {
        let ep = sub.endpoint.trim().trim_end_matches('/');
        let lower = ep.to_lowercase();
        let is_official_or_empty = ep.is_empty()
            || lower == "https://api.xiaomimimo.com/v1"
            || lower == "https://token-plan-cn.xiaomimimo.com/v1";

        let base = if is_official_or_empty {
            self.default_endpoint_for_mode(sub.quota_mode)
        } else {
            ep.to_string()
        };
        if protocol == WireProtocol::Anthropic {
            base.strip_suffix("/v1").unwrap_or(&base).to_string()
        } else {
            base
        }
    }

    fn official_hosts(&self) -> &'static [&'static str] {
        &["api.xiaomimimo.com", "token-plan-cn.xiaomimimo.com"]
    }

    fn build_quota_request(&self, sub: &SubscriptionAccount) -> Option<QuotaRequest> {
        let raw_key = strip_bearer(&sub.api_key);
        let lower = raw_key.to_lowercase();
        let custom = sub.quota_endpoint.trim();
        if custom.is_empty() && !self.allows_builtin_quota_endpoint(sub) {
            return None;
        }
        let url = if !custom.is_empty() {
            custom.to_string()
        } else if sub.quota_mode == QuotaMode::Window {
            "https://token-plan-cn.xiaomimimo.com/v1/platform/token_plan".to_string()
        } else {
            "https://api.xiaomimimo.com/v1/platform/balance".to_string()
        };

        let mut req = QuotaRequest::get(url);
        if raw_key.contains('=') && !lower.starts_with("tp-") && !lower.starts_with("sk-") {
            req = req.header("Cookie", raw_key);
        } else {
            if !sub.api_key.trim().is_empty() {
                req = req.header("Authorization", format!("Bearer {}", raw_key));
            }
            req = req.header("api-key", raw_key);
        }
        Some(req)
    }

    fn parse_quota_response(&self, _status: u16, body: &str) -> Result<QuotaSnapshot, String> {
        let root: Value =
            serde_json::from_str(body).map_err(|_| "响应不是有效 JSON".to_string())?;
        let mut snap = QuotaSnapshot::now();

        let data = if root.get("data").map(|v| v.is_object()).unwrap_or(false) {
            &root["data"]
        } else {
            &root
        };

        let infos_opt = data
            .get("balance_infos")
            .and_then(|v| v.as_array())
            .or_else(|| root.get("balance_infos").and_then(|v| v.as_array()));
        if let Some(infos) = infos_opt {
            if !infos.is_empty() {
                for info in infos {
                    let code = info
                        .get("currency")
                        .and_then(|v| v.as_str())
                        .unwrap_or("CNY");
                    let currency = Currency::from_code(code);
                    let total_avail = info
                        .get("total_available")
                        .and_then(js_num)
                        .unwrap_or_else(|| {
                            js_num_or(info.get("cash_balance").unwrap_or(&json!(0)), 0.0)
                                + js_num_or(info.get("gift_balance").unwrap_or(&json!(0)), 0.0)
                                + js_num_or(info.get("credit_available").unwrap_or(&json!(0)), 0.0)
                        });

                    let mut components = vec![];
                    for (key, label, show_if_zero) in [
                        ("cash_balance", "现金", true),
                        ("gift_balance", "赠送", false),
                        ("frozen_balance", "冻结", false),
                        ("credit_available", "授信可用", false),
                        ("credit_limit", "授信总额", false),
                    ] {
                        let Some(val) = info.get(key).and_then(js_num) else {
                            continue;
                        };
                        if !show_if_zero && val <= 0.0 {
                            continue;
                        }
                        components.push(BalanceComponent {
                            label: currency.zh_label(label),
                            amount: val,
                            currency: currency.clone(),
                        });
                    }

                    snap.balances.push(BalanceBucket {
                        label: Some(currency.zh_label("可用")),
                        currency,
                        kind: BalanceKind::Available {
                            amount: total_avail,
                        },
                        components,
                        expires_at_ms: None,
                    });
                }

                let is_unavailable = data
                    .get("is_available")
                    .or_else(|| root.get("is_available"))
                    .and_then(|v| v.as_bool())
                    .map(|b| !b)
                    .unwrap_or(false);
                if is_unavailable {
                    snap.status = AccountQuotaStatus::Disabled {
                        reason: "不可用".into(),
                    };
                }

                if !snap.balances.is_empty() {
                    return Ok(snap);
                }
            }
        }

        let quota = match data.get("quota").filter(|q| q.is_object()) {
            Some(q) => q,
            None => return parse_generic_quota(body),
        };

        let total = quota.get("total_credits").and_then(js_num).unwrap_or(0.0);
        let used_opt = quota.get("used_credits").and_then(js_num);
        let rem_opt = quota.get("remaining_credits").and_then(js_num);
        let remaining = match rem_opt {
            Some(r) => r.max(0.0),
            None => (total - used_opt.unwrap_or(0.0)).max(0.0),
        };
        let computed_used = match used_opt {
            Some(u) => u.max(0.0),
            None => (total - remaining).max(0.0),
        };
        let percent = if total > 0.0 {
            pct_clamp((remaining / total * 100.0).round() as i64)
        } else {
            100
        };

        let reset = data
            .get("period")
            .and_then(|p| p.get("end_at"))
            .or_else(|| data.get("end_at"))
            .or_else(|| quota.get("end_at"))
            .map(parse_reset_value)
            .filter(|s| *s != ResetSchedule::Unknown)
            .unwrap_or(ResetSchedule::EndOfMonth);

        let mut rw = RateWindow::new(WindowPeriod::Monthly, percent, reset);
        if total > 0.0 {
            rw = rw.with_quantity(QuotaQuantity::new(
                computed_used,
                total,
                remaining,
                QuotaUnit::Credits,
            ));
        }
        snap.windows.push(rw);
        Ok(snap)
    }
}
