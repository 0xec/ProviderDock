use crate::model::{ModelSpec, ProviderDescriptor, SubscriptionAccount, WireProtocol};
use crate::providers::quota_common::{
    js_num_or, parse_generic_quota, parse_reset_value, pct_clamp,
};
use crate::providers::{
    default_build_upstream_request, Provider, QuotaRequest, UpstreamBuildCtx, UpstreamRequest,
};
use crate::quota::*;
use serde_json::{json, Value};

fn sanitize_command_session_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() <= 256 && trimmed.bytes().all(|b| (0x20..=0x7E).contains(&b)) {
        return Some(trimmed.to_string());
    }
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(trimmed.as_bytes());
    let hex: String = h.finalize().iter().map(|b| format!("{:02x}", b)).collect();
    Some(format!("ses_{}", &hex[..20]))
}

pub struct CommandProvider;

impl Provider for CommandProvider {
    fn id(&self) -> &str {
        "command"
    }

    fn icon_file(&self) -> &str {
        "openai.svg"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: "command".into(),
            display_name: "Command Code".into(),
            icon_glyph: "⌘".into(),
            supported_protocols: vec!["OpenAI".into(), "Anthropic".into()],
            quota_mode: "window".into(),
            default_endpoint: "https://api.commandcode.ai/provider/v1".into(),
            default_models: vec![
                ModelSpec::new(
                    "gpt-5-codex",
                    200,
                    32,
                    &["text", "image"],
                    &["low", "medium", "high", "xhigh"],
                ),
                ModelSpec::new("gpt-4.1", 128, 16, &["text", "image"], &[]),
            ],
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
        model_id: &str,
    ) -> WireProtocol {
        if incoming == WireProtocol::Anthropic
            && !model_id.to_lowercase().starts_with("claude")
        {
            WireProtocol::OpenAiChat
        } else if incoming != WireProtocol::Anthropic
            && crate::providers::endpoint_looks_anthropic(&sub.endpoint)
        {
            WireProtocol::Anthropic
        } else {
            incoming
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
            return ep.strip_suffix("/v1").unwrap_or(ep).to_string();
        }
        ep.to_string()
    }

    fn build_upstream_request(&self, ctx: &UpstreamBuildCtx<'_>) -> UpstreamRequest {
        let base = self.resolve_endpoint(ctx.sub, ctx.upstream_protocol);
        let mut req = default_build_upstream_request(&base, ctx);

        let session = sanitize_command_session_id(ctx.session_id)
            .or_else(|| {
                ctx.client_headers
                    .iter()
                    .find(|(k, _)| k.eq_ignore_ascii_case("commandcode-session-id"))
                    .and_then(|(_, v)| sanitize_command_session_id(v))
            })
            .unwrap_or_else(|| format!("ses_{}", &uuid::Uuid::new_v4().simple().to_string()[..20]));
        req.headers.push(("CommandCode-Session-Id".into(), session));
        req
    }

    fn official_hosts(&self) -> &'static [&'static str] {
        &["api.commandcode.ai"]
    }

    fn build_quota_request(&self, sub: &SubscriptionAccount) -> Option<QuotaRequest> {
        let url = if sub.quota_endpoint.trim().is_empty() {
            if !self.allows_builtin_quota_endpoint(sub) {
                return None;
            }
            "https://api.commandcode.ai/alpha/billing/credits"
        } else {
            sub.quota_endpoint.trim()
        };
        Some(
            QuotaRequest::get(url)
                .bearer(&sub.api_key)
                .header("x-command-code-version", "1.0.0")
                .header("x-cli-environment", "desktop"),
        )
    }

    fn parse_quota_response(&self, _status: u16, body: &str) -> Result<QuotaSnapshot, String> {
        let root: Value =
            serde_json::from_str(body).map_err(|_| "响应不是有效 JSON".to_string())?;
        let mut snap = QuotaSnapshot::now();

        let window_limits = root.get("windowLimits").cloned().unwrap_or(json!({}));
        for (key, period) in [
            ("fiveHour", WindowPeriod::FiveHour),
            ("weekly", WindowPeriod::Weekly),
            ("monthly", WindowPeriod::Monthly),
        ] {
            let value = window_limits.get(key).cloned().unwrap_or(json!({}));
            let cap = js_num_or(value.get("cap").unwrap_or(&json!(0)), 0.0);
            let used = js_num_or(value.get("used").unwrap_or(&json!(0)), 0.0);
            let exceeded = value
                .get("exceeded")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if cap <= 0.0 && !exceeded {
                continue;
            }
            let percent = if cap > 0.0 {
                pct_clamp(100 - (used / cap * 100.0).round() as i64)
            } else {
                0
            };
            let reset = parse_reset_value(value.get("resetAt").unwrap_or(&json!(null)));
            let rw = RateWindow::new(period, percent, reset)
                .with_quantity(QuotaQuantity::new(
                    used,
                    cap,
                    (cap - used).max(0.0),
                    QuotaUnit::Usd,
                ))
                .with_exceeded(exceeded);
            snap.windows.push(rw);
        }

        if let Some(credits) = root.get("credits").and_then(|c| c.as_object()) {
            if !credits.is_empty() {
                let monthly = js_num_or(credits.get("monthlyCredits").unwrap_or(&json!(0)), 0.0);
                let purchased =
                    js_num_or(credits.get("purchasedCredits").unwrap_or(&json!(0)), 0.0);
                let free = js_num_or(credits.get("freeCredits").unwrap_or(&json!(0)), 0.0);

                let mut components = vec![];
                if purchased > 0.0 {
                    components.push(BalanceComponent {
                        label: "充值额度".into(),
                        amount: purchased,
                        currency: Currency::Usd,
                    });
                }
                if free > 0.0 {
                    components.push(BalanceComponent {
                        label: "赠送额度".into(),
                        amount: free,
                        currency: Currency::Usd,
                    });
                }
                if credits.contains_key("monthlyCredits")
                    || monthly > 0.0
                    || purchased > 0.0
                    || free > 0.0
                {
                    let (label, primary_amount) = if monthly > 0.0 {
                        ("月度剩余", monthly)
                    } else if purchased + free > 0.0 {
                        ("可用余额", purchased + free)
                    } else {
                        ("月度剩余", monthly)
                    };
                    snap.balances.push(BalanceBucket {
                        label: Some(label.into()),
                        currency: Currency::Usd,
                        kind: BalanceKind::Available {
                            amount: primary_amount,
                        },
                        components,
                        expires_at_ms: None,
                    });
                }
                if credits
                    .get("belowThreshold")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    snap.extras.push(QuotaExtra {
                        label: "额度预警".into(),
                        value: "低于阈值".into(),
                    });
                }
            }
        }

        let sandbox_access = root
            .get("sandboxAccess")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let sandbox_minutes = root.get("sandboxMinutes").cloned().unwrap_or(json!({}));
        if sandbox_minutes
            .as_object()
            .map(|o| !o.is_empty())
            .unwrap_or(false)
            || sandbox_access
        {
            let used_mins =
                js_num_or(sandbox_minutes.get("usedMinutes").unwrap_or(&json!(0)), 0.0) as i64;
            let limit_mins = js_num_or(
                sandbox_minutes.get("limitMinutes").unwrap_or(&json!(0)),
                0.0,
            ) as i64;
            let overage = js_num_or(sandbox_minutes.get("overageUsd").unwrap_or(&json!(0)), 0.0);
            if limit_mins > 0 || used_mins > 0 || overage > 0.0 {
                let mut text = format!("{} / {} 分钟", used_mins, limit_mins);
                if overage > 0.0 {
                    text.push_str(&format!(" (超额 ${:.2})", overage));
                }
                snap.extras.push(QuotaExtra {
                    label: "沙盒时长".into(),
                    value: text,
                });
            } else if sandbox_access {
                snap.extras.push(QuotaExtra {
                    label: "沙盒权限".into(),
                    value: "已开通".into(),
                });
            }
        }

        if snap.has_data() {
            Ok(snap)
        } else {
            parse_generic_quota(body)
        }
    }
}
