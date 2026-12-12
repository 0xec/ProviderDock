pub mod command;
pub mod custom;
pub mod deepseek;
pub mod external;
pub mod glm;
pub mod grok;
pub mod mimo;
pub mod minimax;
pub mod opencode;
pub mod quota_common;
pub mod stepfun;

use crate::model::{ProviderDescriptor, QuotaMode, SubscriptionAccount, WireProtocol};
use crate::quota::QuotaSnapshot;
use futures_util::future::BoxFuture;
use serde_json::Value;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Debug)]
pub struct QuotaRequest {
    pub url: String,
    pub post: bool,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

impl QuotaRequest {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            post: false,
            headers: vec![("Accept".into(), "application/json".into())],
            body: None,
        }
    }

    pub fn post_json(url: impl Into<String>, body: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            post: true,
            headers: vec![
                ("Accept".into(), "application/json".into()),
                ("Content-Type".into(), "application/json".into()),
            ],
            body: Some(body.into()),
        }
    }

    pub fn bearer(mut self, api_key: &str) -> Self {
        if !api_key.trim().is_empty() {
            self.headers.push((
                "Authorization".into(),
                format!("Bearer {}", strip_bearer(api_key)),
            ));
        }
        self
    }

    pub fn header(mut self, k: impl Into<String>, v: impl Into<String>) -> Self {
        let val = v.into();
        if !val.is_empty() {
            self.headers.push((k.into(), val));
        }
        self
    }
}

pub struct QuotaFetchCtx<'a> {
    pub sub: &'a SubscriptionAccount,
    pub client: &'a reqwest::Client,
}

#[derive(Clone, Debug)]
pub struct UpstreamRequest {
    pub url: String,
    pub post: bool,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

pub struct UpstreamBuildCtx<'a> {
    pub sub: &'a SubscriptionAccount,
    pub client_headers: &'a [(String, String)],
    pub session_id: &'a str,
    pub upstream_path: &'a str,
    pub body: &'a [u8],
    pub upstream_protocol: WireProtocol,
}

/// Core Provider abstraction.
///
/// Adding a new provider only requires creating a new struct implementing `Provider`
/// and registering it in `ProviderRegistry::init` — no other backend modules need edits.
pub trait Provider: Send + Sync {
    fn id(&self) -> &str;
    fn descriptor(&self) -> ProviderDescriptor;
    fn icon_file(&self) -> &str;

    fn supported_protocols(&self) -> Vec<WireProtocol> {
        let mut out = vec![];
        for label in &self.descriptor().supported_protocols {
            if let Some(p) = WireProtocol::from_label(label) {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        if out.is_empty() {
            out.push(WireProtocol::OpenAiChat);
        }
        out
    }

    /// Resolve which wire protocol should be used to talk to this provider's upstream API.
    fn resolve_upstream_protocol(
        &self,
        sub: &SubscriptionAccount,
        incoming: WireProtocol,
        _model_id: &str,
    ) -> WireProtocol {
        // Explicit single-protocol configuration on the subscription takes precedence.
        if let Some(configured) = WireProtocol::from_label(&sub.protocol) {
            // Only override if the user explicitly configured a single protocol label
            // (not a multi-protocol display string like "OpenAI / Anthropic").
            if !sub.protocol.contains('/') {
                return configured;
            }
        }
        let supported = self.supported_protocols();
        if supported.contains(&incoming) {
            // Endpoint hint override for Anthropic-specific endpoints
            if incoming != WireProtocol::Anthropic
                && sub.endpoint.to_lowercase().contains("anthropic")
                && supported.contains(&WireProtocol::Anthropic)
            {
                return WireProtocol::Anthropic;
            }
            return incoming;
        }
        // Fallback to provider's first supported protocol
        supported
            .into_iter()
            .next()
            .unwrap_or(WireProtocol::OpenAiChat)
    }

    /// Default inference endpoint for a given quota mode (e.g. Window/Plan vs Balance).
    fn default_endpoint_for_mode(&self, _mode: QuotaMode) -> String {
        self.descriptor().default_endpoint
    }

    /// Resolve the base endpoint URL for a given wire protocol (used by both Gateway and direct Agent setup).
    fn resolve_endpoint(&self, sub: &SubscriptionAccount, protocol: WireProtocol) -> String {
        let ep = sub.endpoint.trim().trim_end_matches('/').to_string();
        let ep = if ep.is_empty() {
            self.default_endpoint_for_mode(sub.quota_mode)
        } else {
            ep
        };
        if protocol == WireProtocol::Anthropic {
            if let Some(stripped) = ep.strip_suffix("/v1") {
                return stripped.to_string();
            }
            if ep.is_empty() {
                return "https://api.anthropic.com".to_string();
            }
        }
        ep
    }

    /// Build the concrete upstream HTTP request (URL, auth headers, vendor headers, body).
    fn build_upstream_request(&self, ctx: &UpstreamBuildCtx<'_>) -> UpstreamRequest {
        let base = self.resolve_endpoint(ctx.sub, ctx.upstream_protocol);
        default_build_upstream_request(&base, ctx)
    }

    /// Optional vendor-specific cost extraction from a usage JSON object (e.g., OpenCode `opencode.list_cost`).
    fn extract_vendor_cost(&self, _usage_json: &Value) -> Option<f64> {
        None
    }

    /// Build a single HTTP request to query quota. Simple providers implement this + `parse_quota_response`.
    fn build_quota_request(&self, sub: &SubscriptionAccount) -> Option<QuotaRequest> {
        let url = sub.quota_endpoint.trim();
        if url.is_empty() {
            None
        } else {
            Some(QuotaRequest::get(url).bearer(&sub.api_key))
        }
    }

    /// Parse raw quota response body into the unified `QuotaSnapshot`.
    fn parse_quota_response(&self, _status: u16, body: &str) -> Result<QuotaSnapshot, String> {
        quota_common::parse_generic_quota(body)
    }

    /// Full async quota fetch entry point.
    ///
    /// Default implementation runs `build_quota_request -> HTTP -> parse_quota_response`.
    /// Complex providers (multi-step HTTP, OAuth token exchange, fallback endpoints) can override this directly.
    fn fetch_quota<'a>(
        &'a self,
        ctx: &'a QuotaFetchCtx<'a>,
    ) -> BoxFuture<'a, Result<QuotaSnapshot, String>> {
        Box::pin(async move {
            let sub = ctx.sub;
            if sub.api_key.trim().is_empty() {
                return Err("未配置 API Key".into());
            }
            let req = self
                .build_quota_request(sub)
                .filter(|r| !r.url.trim().is_empty())
                .ok_or_else(|| "该 Provider 未配置额度查询接口".to_string())?;

            let mut builder = if req.post {
                ctx.client
                    .post(&req.url)
                    .body(req.body.clone().unwrap_or_default())
            } else {
                ctx.client.get(&req.url)
            };
            builder = builder.timeout(std::time::Duration::from_secs(15));
            for (k, v) in &req.headers {
                builder = builder.header(k, v);
            }

            crate::logger::info(
                "providerdock.quota",
                &format!(
                    "Quota request: sub={} ({}) provider={} method={} url={}",
                    sub.name,
                    sub.id,
                    sub.provider_id,
                    if req.post { "POST" } else { "GET" },
                    req.url
                ),
            );

            let resp = builder.send().await.map_err(|e| e.to_string())?;
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();

            crate::logger::info(
                "providerdock.quota",
                &format!(
                    "Quota response: sub={} httpStatus={} body={}",
                    sub.name,
                    status.as_u16(),
                    body.chars().take(2048).collect::<String>()
                ),
            );

            if !status.is_success() {
                let snippet: String = body.chars().take(160).collect();
                return Err(format!("HTTP {}: {}", status.as_u16(), snippet));
            }

            match self.parse_quota_response(status.as_u16(), &body) {
                Ok(snap) => Ok(snap),
                Err(err) if err == "未识别的额度响应结构" => Err(format!(
                    "未识别的额度响应: {}",
                    body.chars().take(120).collect::<String>()
                )),
                Err(err) => Err(err),
            }
        })
    }
}

// ---------- Registry ----------

pub struct ProviderRegistry {
    providers: Vec<Arc<dyn Provider>>,
}

impl ProviderRegistry {
    fn init() -> Self {
        let mut providers: Vec<Arc<dyn Provider>> = vec![
            Arc::new(opencode::OpenCodeProvider),
            Arc::new(deepseek::DeepSeekProvider),
            Arc::new(stepfun::StepFunProvider),
            Arc::new(command::CommandProvider),
            Arc::new(grok::GrokProvider),
            Arc::new(glm::GlmProvider),
            Arc::new(minimax::MiniMaxProvider),
            Arc::new(mimo::MimoProvider),
            Arc::new(custom::CustomProvider),
        ];

        for ext in external::load_external_providers() {
            if !providers.iter().any(|p| p.id() == ext.id()) {
                providers.push(ext);
            }
        }

        Self { providers }
    }

    pub fn all(&self) -> &[Arc<dyn Provider>] {
        &self.providers
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Provider>> {
        self.providers.iter().find(|p| p.id() == id).cloned()
    }

    pub fn icon_file_for(&self, id: &str) -> Option<&str> {
        self.providers
            .iter()
            .find(|p| p.id() == id)
            .map(|p| p.icon_file())
    }
}

pub fn registry() -> &'static ProviderRegistry {
    static REG: OnceLock<ProviderRegistry> = OnceLock::new();
    REG.get_or_init(ProviderRegistry::init)
}

// ---------- Shared HTTP helpers ----------

pub fn strip_bearer(token: &str) -> String {
    let t = token.trim();
    if t.len() >= 7 && t.as_bytes()[..7].eq_ignore_ascii_case(b"Bearer ") {
        t[7..].trim().to_string()
    } else {
        t.to_string()
    }
}

fn endpoint_ends_with_version_segment(ep: &str) -> bool {
    let Some(seg) = ep.rsplit('/').next() else {
        return false;
    };
    let bytes = seg.as_bytes();
    bytes.len() >= 2
        && (bytes[0] == b'v' || bytes[0] == b'V')
        && bytes[1..].iter().all(|b| b.is_ascii_digit())
}

pub fn join_endpoint_path(endpoint: &str, path: &str) -> String {
    let ep = endpoint.trim_end_matches('/');
    let mut p = path.to_string();
    let path_has_v1_prefix = p == "/v1" || p.starts_with("/v1/");
    if path_has_v1_prefix && endpoint_ends_with_version_segment(ep) {
        p = p[3..].to_string();
    }
    if !p.starts_with('/') {
        p.insert(0, '/');
    }
    format!("{}{}", ep, p)
}

pub fn has_header(headers: &[(String, String)], name: &str) -> bool {
    headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
}

pub fn default_build_upstream_request(
    base_endpoint: &str,
    ctx: &UpstreamBuildCtx<'_>,
) -> UpstreamRequest {
    let mut req = UpstreamRequest {
        url: join_endpoint_path(base_endpoint, ctx.upstream_path),
        post: !ctx.body.is_empty(),
        headers: vec![
            ("Content-Type".into(), "application/json".into()),
            ("Accept".into(), "application/json".into()),
        ],
        body: ctx.body.to_vec(),
    };

    let forwarded = [
        ("accept", "Accept"),
        ("anthropic-beta", "anthropic-beta"),
        (
            "anthropic-dangerous-direct-browser-access",
            "anthropic-dangerous-direct-browser-access",
        ),
        ("anthropic-version", "anthropic-version"),
        ("user-agent", "User-Agent"),
        ("x-app", "x-app"),
    ];
    for (from, to) in forwarded {
        if let Some((_, v)) = ctx.client_headers.iter().find(|(k, _)| k == from) {
            if !v.is_empty() {
                if to.eq_ignore_ascii_case("Accept") {
                    req.headers
                        .retain(|(k, _)| !k.eq_ignore_ascii_case("Accept"));
                }
                req.headers.push((to.to_string(), v.clone()));
            }
        }
    }

    if !ctx.sub.api_key.is_empty() {
        let token = strip_bearer(&ctx.sub.api_key);
        if ctx.upstream_protocol == WireProtocol::Anthropic {
            req.headers.push(("x-api-key".into(), token.clone()));
            req.headers
                .push(("Authorization".into(), format!("Bearer {}", token)));
            if !has_header(&req.headers, "anthropic-version") {
                req.headers
                    .push(("anthropic-version".into(), "2023-06-01".into()));
            }
        } else {
            req.headers
                .push(("Authorization".into(), format!("Bearer {}", token)));
        }
    }

    if !has_header(&req.headers, "User-Agent") {
        req.headers
            .push(("User-Agent".into(), "providerdock/1.0".into()));
    }
    req
}
