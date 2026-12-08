use crate::model::{ModelSpec, ProviderDescriptor, SubscriptionAccount, WireProtocol};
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
            supported_protocols: vec!["OpenAI".into(), "Anthropic".into()],
            quota_mode: "window".into(),
            default_endpoint: "https://opencode.ai/zen/go/v1".into(),
            default_models: vec![
                ModelSpec::new("deepseek-chat", 128, 8, &["text"], &[]),
                ModelSpec::new(
                    "glm-4.7",
                    200,
                    16,
                    &["text", "image", "pdf"],
                    &["low", "medium", "high"],
                ),
                ModelSpec::new(
                    "claude-sonnet-4",
                    200,
                    16,
                    &["text", "image", "pdf"],
                    &["low", "medium", "high"],
                ),
            ],
            remote_catalog: [
                "deepseek-chat",
                "deepseek-reasoner",
                "glm-4.7",
                "glm-4.7-flash",
                "claude-sonnet-4",
                "claude-opus-4",
                "qwen3-coder-480b",
                "kimi-k2-thinking",
                "gpt-5-codex",
                "gemini-2.5-pro",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        }
    }

    fn resolve_endpoint(&self, sub: &SubscriptionAccount, protocol: WireProtocol) -> String {
        if protocol == WireProtocol::Anthropic
            && sub.endpoint.to_lowercase().contains("opencode.ai/zen/go")
        {
            return "https://opencode.ai/inference/go/anthropic".to_string();
        }
        let ep = sub.endpoint.trim().trim_end_matches('/').to_string();
        if protocol == WireProtocol::Anthropic {
            return ep.strip_suffix("/v1").unwrap_or(&ep).to_string();
        }
        ep
    }

    fn build_upstream_request(&self, ctx: &UpstreamBuildCtx<'_>) -> UpstreamRequest {
        let base = self.resolve_endpoint(ctx.sub, ctx.upstream_protocol);
        let mut req = default_build_upstream_request(&base, ctx);

        let session = if ctx.session_id.trim().is_empty() {
            format!("ses_{}", &uuid::Uuid::new_v4().simple().to_string()[..20])
        } else {
            ctx.session_id.trim().to_string()
        };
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
                .push(("User-Agent".into(), "opencode/1.2.0".into()));
        } else if !has_header(&req.headers, "User-Agent") {
            req.headers
                .push(("User-Agent".into(), "opencode/1.2.0".into()));
        }
        req
    }

    fn extract_vendor_cost(&self, usage_json: &Value) -> Option<f64> {
        usage_json
            .get("opencode")
            .and_then(|o| o.get("list_cost"))
            .and_then(|v| v.as_f64())
            .filter(|v| *v > 0.0)
    }

    fn build_quota_request(&self, sub: &SubscriptionAccount) -> Option<QuotaRequest> {
        let url = if sub.quota_endpoint.trim().is_empty() {
            "https://opencode.ai/zen/go/v1/usage"
        } else {
            sub.quota_endpoint.trim()
        };
        Some(QuotaRequest::get(url).bearer(&sub.api_key))
    }
}
