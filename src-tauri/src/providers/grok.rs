use crate::model::{ModelSpec, ProviderDescriptor, SubscriptionAccount, WireProtocol};
use crate::providers::quota_common::{js_num, js_num_or, parse_generic_quota};
use crate::providers::{Provider, QuotaRequest};
use crate::quota::*;
use serde_json::{json, Value};

fn encode_path_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub struct GrokProvider;

impl Provider for GrokProvider {
    fn id(&self) -> &str {
        "grok"
    }

    fn icon_file(&self) -> &str {
        "grok.svg"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: "grok".into(),
            display_name: "Grok (xAI)".into(),
            icon_glyph: "⚡".into(),
            supported_protocols: vec!["OpenAI".into()],
            quota_mode: "balance".into(),
            default_endpoint: "https://api.x.ai/v1".into(),
            default_models: vec![
                ModelSpec::new("grok-3", 131, 16, &["text", "image"], &["low", "high"]),
                ModelSpec::new("grok-3-mini", 131, 16, &["text"], &["low", "high"]),
            ],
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

    fn official_hosts(&self) -> &'static [&'static str] {
        &["api.x.ai", "management-api.x.ai"]
    }

    fn build_quota_request(&self, sub: &SubscriptionAccount) -> Option<QuotaRequest> {
        let team_raw = sub.team_id.trim();
        let team = if team_raw.is_empty()
            || team_raw.contains('/')
            || team_raw.contains('\\')
            || team_raw.contains("..")
        {
            String::new()
        } else {
            encode_path_segment(team_raw)
        };
        let mut url = sub.quota_endpoint.trim().to_string();
        if url.is_empty() {
            if !self.allows_builtin_quota_endpoint(sub) {
                return None;
            }
            url = if team.is_empty() {
                "https://api.x.ai/v1/api-key".to_string()
            } else {
                format!(
                    "https://management-api.x.ai/v1/billing/teams/{}/prepaid/balance",
                    team
                )
            };
        } else if url.contains("{team_id}") {
            url = url.replace("{team_id}", &team);
        }
        Some(QuotaRequest::get(url).bearer(&sub.api_key))
    }

    fn parse_quota_response(&self, _status: u16, body: &str) -> Result<QuotaSnapshot, String> {
        let root: Value =
            serde_json::from_str(body).map_err(|_| "响应不是有效 JSON".to_string())?;
        let data = if root.get("data").map(|d| d.is_object()).unwrap_or(false) {
            &root["data"]
        } else {
            &root
        };
        let mut snap = QuotaSnapshot::now();

        if data.get("total").is_some()
            || data.get("remaining_balance").is_some()
            || data.get("val").is_some()
        {
            let total_val = data.get("total").cloned().unwrap_or(json!(null));
            let mut usd = if total_val.is_object() {
                let inverted = js_num_or(total_val.get("val").unwrap_or(&json!(0)), 0.0);
                -inverted / 100.0
            } else if let Some(t) = js_num(&total_val) {
                t / 100.0
            } else if let Some(rb) = data.get("remaining_balance").and_then(js_num) {
                rb / 100.0
            } else {
                let cents = js_num_or(data.get("val").unwrap_or(&json!(0)), 0.0);
                -cents / 100.0
            };
            if usd.abs() < 0.005 {
                usd = 0.0;
            }
            snap.balances.push(BalanceBucket {
                label: Some("预付余额".into()),
                currency: Currency::Usd,
                kind: BalanceKind::Available { amount: usd },
                components: vec![],
                expires_at_ms: None,
            });

            if let Some(changes) = data.get("changes").and_then(|c| c.as_array()) {
                if let Some(latest) = changes.first() {
                    let origin = latest
                        .get("change_origin")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim();
                    let cents = js_num_or(
                        latest
                            .get("amount")
                            .and_then(|a| a.get("val"))
                            .unwrap_or(&json!(0)),
                        0.0,
                    );
                    let amount_usd = -cents / 100.0;
                    let mut summary = format!(
                        "{}{:.2}",
                        if amount_usd >= 0.0 { "+$" } else { "-$" },
                        amount_usd.abs()
                    );
                    if !origin.is_empty() {
                        summary.push_str(&format!(" ({})", origin));
                    }
                    snap.extras.push(QuotaExtra {
                        label: "最近变动".into(),
                        value: summary,
                    });
                }
            }
            return Ok(snap);
        }

        if data.get("api_key_id").is_some() || data.get("team_id").is_some() {
            let blocked = data
                .get("api_key_blocked")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
                || data
                    .get("team_blocked")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                || data
                    .get("api_key_disabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
            snap.balances.push(BalanceBucket {
                label: None,
                currency: Currency::Usd,
                kind: BalanceKind::KeyStatus {
                    active: !blocked,
                    text: if blocked { "Key 受限" } else { "Key 有效" }.to_string(),
                },
                components: vec![],
                expires_at_ms: None,
            });
            if blocked {
                snap.status = AccountQuotaStatus::Disabled {
                    reason: "已禁用/受限".into(),
                };
            }
            if let Some(name) = data.get("name").and_then(|v| v.as_str()) {
                if !name.trim().is_empty() {
                    snap.extras.push(QuotaExtra {
                        label: "Key 名称".into(),
                        value: name.trim().into(),
                    });
                }
            }
            if let Some(team) = data.get("team_id").and_then(|v| v.as_str()) {
                if !team.trim().is_empty() {
                    snap.extras.push(QuotaExtra {
                        label: "Team ID".into(),
                        value: team.trim().into(),
                    });
                }
            }
            if let Some(acls) = data.get("acls").and_then(|v| v.as_array()) {
                let list: Vec<String> = acls
                    .iter()
                    .filter_map(|a| a.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect();
                if !list.is_empty() {
                    snap.extras.push(QuotaExtra {
                        label: "权限".into(),
                        value: list.join(", "),
                    });
                }
            }
            snap.extras.push(QuotaExtra {
                label: "余额提示".into(),
                value: "需配置 Team ID + Management Key 查询余额".into(),
            });
            return Ok(snap);
        }

        parse_generic_quota(body)
    }
}
