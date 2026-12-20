use crate::model::{ModelSpec, ProviderDescriptor, QuotaMode, SubscriptionAccount, WireProtocol};
use crate::providers::{
    default_build_upstream_request, has_header, Provider, QuotaRequest, UpstreamBuildCtx,
    UpstreamRequest,
};
use serde_json::Value;

pub struct OpenCodeProvider;

impl Provider for OpenCodeProvider {
    fn id(&self) -> &str {
        "opencode"
    }

    fn icon_file(&self) -> &str {
        "opencode.svg"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            id: "opencode".into(),
            display_name: "OpenCode".into(),
            icon_glyph: "▣".into(),
            supported_protocols: vec![
                "OpenAI Chat".into(),
                "OpenAI Responses".into(),
                "Anthropic".into(),
            ],
            quota_mode: "window".into(),
            default_endpoint: "https://opencode.ai/inference/go/openai/v1".into(),
            default_models: vec![
                ModelSpec::new(
                    "glm-5.4",
                    1000,
                    131,
                    &["text", "image", "pdf"],
                    &["low", "high", "max"],
                ),
                ModelSpec::new(
                    "kimi-k3.1-pro",
                    1048,
                    1048,
                    &["text", "image", "video"],
                    &["low", "high", "max"],
                ),
                ModelSpec::new(
                    "minimax-m4",
                    1000,
                    262,
                    &["text", "image"],
                    &["low", "medium", "high", "xhigh", "max"],
                ),
                ModelSpec::new(
                    "deepseek-v4.1-flash",
                    1000,
                    384,
                    &["text", "image"],
                    &["low", "high", "max"],
                ),
                ModelSpec::new(
                    "gpt-6-luna",
                    1050,
                    128,
                    &["text", "image", "pdf"],
                    &["none", "low", "medium", "high", "xhigh", "max"],
                ),
                ModelSpec::new(
                    "claude-haiku-5-5",
                    1000,
                    128,
                    &["text", "image", "pdf"],
                    &["none", "low", "medium", "high", "xhigh", "max"],
                ),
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

    fn default_endpoint_for_mode(&self, mode: QuotaMode) -> String {
        match mode {
            QuotaMode::Window => "https://opencode.ai/inference/go/openai/v1".to_string(),
            QuotaMode::Balance | QuotaMode::None => {
                "https://opencode.ai/inference/openai/v1".to_string()
            }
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
        let ep = ep_owned.trim_end_matches('/').to_string();
        if let Ok(parsed) = reqwest::Url::parse(&ep) {
            let is_opencode_host = parsed
                .host_str()
                .is_some_and(|h| h.eq_ignore_ascii_case("opencode.ai"));
            if is_opencode_host {
                let p = parsed.path().to_ascii_lowercase();
                if p.starts_with("/inference/go") || p.starts_with("/zen/go") {
                    return match protocol {
                        WireProtocol::Anthropic => {
                            "https://opencode.ai/inference/go/anthropic".to_string()
                        }
                        WireProtocol::OpenAiChat | WireProtocol::OpenAiResponses => {
                            "https://opencode.ai/inference/go/openai/v1".to_string()
                        }
                    };
                }
                if p.starts_with("/inference") || p.starts_with("/zen") {
                    return match protocol {
                        WireProtocol::Anthropic => {
                            "https://opencode.ai/inference/anthropic".to_string()
                        }
                        WireProtocol::OpenAiChat | WireProtocol::OpenAiResponses => {
                            "https://opencode.ai/inference/openai/v1".to_string()
                        }
                    };
                }
            }
        }
        if protocol == WireProtocol::Anthropic {
            return ep.strip_suffix("/v1").unwrap_or(&ep).to_string();
        }
        ep
    }

    fn build_upstream_request(&self, ctx: &UpstreamBuildCtx<'_>) -> UpstreamRequest {
        let base = self.resolve_endpoint(ctx.sub, ctx.upstream_protocol);
        let mut req = default_build_upstream_request(&base, ctx);

        let session = crate::providers::sanitize_ascii_session_id(ctx.session_id)
            .unwrap_or_else(|| format!("ses_{}", &uuid::Uuid::new_v4().simple().to_string()[..20]));
        req.headers.push(("x-opencode-session".into(), session));
        req.headers.push((
            "x-opencode-request".into(),
            format!("req_{}", &uuid::Uuid::new_v4().simple().to_string()[..20]),
        ));
        req.headers.push(("x-opencode-client".into(), "cli".into()));
        req.headers
            .push(("x-opencode-project".into(), "default".into()));
        // Prefer opencode user-agent if client didn't provide one
        if !ctx
            .client_headers
            .iter()
            .any(|(k, v)| k == "user-agent" && !v.is_empty())
        {
            req.headers
                .retain(|(k, _)| !k.eq_ignore_ascii_case("User-Agent"));
            req.headers
                .push(("User-Agent".into(), "opencode/2.0.0".into()));
        } else if !has_header(&req.headers, "User-Agent") {
            req.headers
                .push(("User-Agent".into(), "opencode/2.0.0".into()));
        }
        req
    }

    fn extract_vendor_cost(&self, usage_json: &Value) -> Option<f64> {
        usage_json
            .get("opencode")
            .and_then(|o| o.get("list_cost"))
            .and_then(|v| v.as_f64())
            .filter(|v| *v > 0.0)
            .or_else(|| {
                usage_json
                    .get("cost")
                    .and_then(|v| v.as_f64())
                    .filter(|v| *v > 0.0)
            })
    }

    fn official_hosts(&self) -> &'static [&'static str] {
        &["opencode.ai"]
    }

    fn build_quota_request(&self, sub: &SubscriptionAccount) -> Option<QuotaRequest> {
        let custom = sub.quota_endpoint.trim();
        if !custom.is_empty() {
            return Some(QuotaRequest::get(custom).bearer(&sub.api_key));
        }
        if !self.allows_builtin_quota_endpoint(sub) {
            return None;
        }
        let is_go_path = reqwest::Url::parse(sub.endpoint.trim()).ok().is_some_and(|u| {
            u.path()
                .split('/')
                .any(|seg| seg.eq_ignore_ascii_case("go"))
        });
        if sub.quota_mode == QuotaMode::Window || is_go_path {
            return Some(
                QuotaRequest::get("https://opencode.ai/inference/go/v1/usage").bearer(&sub.api_key),
            );
        }
        None
    }
}
