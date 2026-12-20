use crate::model::{ModelSpec, ProviderDescriptor, SubscriptionAccount, WireProtocol};
use crate::providers::quota_common::{js_num_or, parse_generic_quota};
use crate::providers::{Provider, QuotaRequest};
use crate::quota::*;
use serde_json::Value;

pub struct DeepSeekProvider;

impl Provider for DeepSeekProvider {
    fn id(&self) -> &str {
        "deepseek"
    }

    fn icon_file(&self) -> &str {
        "deepseek-color.svg"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: "deepseek".into(),
            display_name: "DeepSeek".into(),
            icon_glyph: "◈".into(),
            supported_protocols: vec!["OpenAI".into(), "Anthropic".into()],
            quota_mode: "balance".into(),
            default_endpoint: "https://api.deepseek.com/v1".into(),
            default_models: vec![
                ModelSpec::new("deepseek-chat", 128, 8, &["text"], &[]),
                ModelSpec::new("deepseek-reasoner", 128, 16, &["text"], &["medium", "high"]),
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
        let is_official_deepseek = reqwest::Url::parse(&ep_owned)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.eq_ignore_ascii_case("api.deepseek.com")))
            .unwrap_or(false);
        if protocol == WireProtocol::Anthropic && is_official_deepseek {
            return "https://api.deepseek.com/anthropic".to_string();
        }
        let ep = ep_owned.trim_end_matches('/').to_string();
        if protocol == WireProtocol::Anthropic {
            return ep.strip_suffix("/v1").unwrap_or(&ep).to_string();
        }
        ep
    }

    fn official_hosts(&self) -> &'static [&'static str] {
        &["api.deepseek.com"]
    }

    fn build_quota_request(&self, sub: &SubscriptionAccount) -> Option<QuotaRequest> {
        let custom = sub.quota_endpoint.trim();
        if custom.is_empty() {
            if !self.allows_builtin_quota_endpoint(sub) {
                return None;
            }
            return Some(
                QuotaRequest::get("https://api.deepseek.com/user/balance").bearer(&sub.api_key),
            );
        }
        Some(QuotaRequest::get(custom).bearer(&sub.api_key))
    }

    fn parse_quota_response(&self, _status: u16, body: &str) -> Result<QuotaSnapshot, String> {
        let root: Value =
            serde_json::from_str(body).map_err(|_| "响应不是有效 JSON".to_string())?;
        let infos = match root.get("balance_infos").and_then(|v| v.as_array()) {
            Some(i) if !i.is_empty() => i,
            _ => return parse_generic_quota(body),
        };

        let mut ordered: Vec<&Value> = vec![];
        for cur in ["CNY", "USD"] {
            for info in infos {
                if info.get("currency").and_then(|c| c.as_str()) == Some(cur) {
                    ordered.push(info);
                }
            }
        }
        for info in infos {
            let code = info.get("currency").and_then(|c| c.as_str()).unwrap_or("");
            if code != "CNY" && code != "USD" {
                ordered.push(info);
            }
        }

        let has_field = |obj: &Value, key: &str| !obj.get(key).map(|v| v.is_null()).unwrap_or(true);
        let mut snap = QuotaSnapshot::now();

        for info in ordered {
            let code = info
                .get("currency")
                .and_then(|c| c.as_str())
                .unwrap_or("CNY");
            let currency = Currency::from_code(code);
            let total = if has_field(info, "total_balance") {
                js_num_or(info.get("total_balance").unwrap(), 0.0)
            } else {
                0.0
            };

            let mut components = vec![];
            for (key, kind) in [("topped_up_balance", "充值"), ("granted_balance", "赠送")] {
                if !has_field(info, key) {
                    continue;
                }
                let amount = js_num_or(info.get(key).unwrap(), 0.0);
                if amount > 0.0 {
                    components.push(BalanceComponent {
                        label: currency.zh_label(kind),
                        amount,
                        currency: currency.clone(),
                    });
                }
            }

            if has_field(info, "total_balance") || !components.is_empty() {
                snap.balances.push(BalanceBucket {
                    label: Some(currency.zh_label("余额")),
                    currency,
                    kind: BalanceKind::Available { amount: total },
                    components,
                    expires_at_ms: None,
                });
            }
        }

        if root
            .get("is_available")
            .and_then(|v| v.as_bool())
            .map(|b| !b)
            .unwrap_or(false)
        {
            snap.status = AccountQuotaStatus::Disabled {
                reason: "不可用".into(),
            };
        }

        Ok(snap)
    }
}
