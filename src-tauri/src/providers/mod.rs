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
    pub method: String,
    pub post: bool,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

pub struct UpstreamBuildCtx<'a> {
    pub sub: &'a SubscriptionAccount,
    pub method: &'a str,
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
                && endpoint_looks_anthropic(&sub.endpoint)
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

    /// Official API hosts for this provider. A built-in quota URL (used when
    /// `quota_endpoint` is empty) may only carry the stored API key when the
    /// subscription's inference endpoint is empty or on one of these hosts.
    fn official_hosts(&self) -> &'static [&'static str] {
        &[]
    }

    /// Whether the provider's hardcoded quota URL may be used for `sub`
    /// without sending the stored API key to a host the user did not configure.
    fn allows_builtin_quota_endpoint(&self, sub: &SubscriptionAccount) -> bool {
        endpoint_matches_official_hosts(sub, self.official_hosts())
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
            validate_quota_url(&req.url)?;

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
                    crate::gateway::pipeline::sanitize_url_for_log(&req.url)
                ),
            );

            let resp = builder.send().await.map_err(|e| e.without_url().to_string())?;
            let status = resp.status();
            let body = read_quota_body_bounded(resp, 2 * 1024 * 1024).await?;

            crate::logger::info(
                "providerdock.quota",
                &format!(
                    "Quota response: sub={} httpStatus={} bytes={}",
                    sub.name,
                    status.as_u16(),
                    body.len()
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
    let ep = endpoint.trim().trim_end_matches('/');
    let mut p = path.to_string();
    let (ep_no_query, ep_query) = match ep.split_once('?') {
        Some((base, q)) => (base.trim_end_matches('/'), Some(q)),
        None => (ep, None),
    };
    let path_has_v1_prefix = p == "/v1" || p.starts_with("/v1/");
    if path_has_v1_prefix && endpoint_ends_with_version_segment(ep_no_query) {
        p = p[3..].to_string();
    }
    if !p.starts_with('/') {
        p.insert(0, '/');
    }
    match ep_query {
        Some(q) if !p.contains('?') => format!("{}{}?{}", ep_no_query, p, q),
        Some(q) => format!("{}{}&{}", ep_no_query, p, q),
        None => format!("{}{}", ep_no_query, p),
    }
}

pub fn endpoint_looks_anthropic(endpoint: &str) -> bool {
    reqwest::Url::parse(endpoint.trim())
        .ok()
        .is_some_and(|u| {
            u.host_str()
                .is_some_and(|h| h.to_ascii_lowercase().contains("anthropic"))
                || u.path().to_ascii_lowercase().contains("/anthropic")
        })
}

/// True when `sub.endpoint` is empty (provider default) or an HTTPS URL whose
/// host is exactly one of `official_hosts` (no credentials, no look-alike
/// suffix hosts). Custom/relay endpoints return false so built-in quota URLs
/// are never called with that subscription's API key.
pub fn endpoint_matches_official_hosts(
    sub: &SubscriptionAccount,
    official_hosts: &[&str],
) -> bool {
    let raw = sub.endpoint.trim();
    if raw.is_empty() {
        return true;
    }
    let Ok(parsed) = reqwest::Url::parse(raw) else {
        return false;
    };
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    official_hosts
        .iter()
        .any(|official| host == official.to_ascii_lowercase())
}

pub fn validate_quota_url(url: &str) -> Result<(), String> {
    let parsed = reqwest::Url::parse(url.trim()).map_err(|e| format!("额度接口 URL 无效: {e}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("额度接口 URL 不允许包含凭据".into());
    }
    let is_loopback = parsed.host_str().is_some_and(|h| {
        matches!(
            h.to_ascii_lowercase().as_str(),
            "127.0.0.1" | "localhost" | "[::1]"
        )
    });
    if parsed.scheme() == "https" || (parsed.scheme() == "http" && is_loopback) {
        Ok(())
    } else {
        Err("额度接口 URL 必须使用 https://（仅本地回环地址允许 http://）".into())
    }
}

pub async fn read_quota_body_bounded(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<String, String> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err("额度响应体超出大小限制".into());
        }
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.without_url().to_string())? {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err("额度响应体超出大小限制".into());
        }
        out.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

pub fn sanitize_ascii_session_id(raw: &str) -> Option<String> {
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

pub fn has_header(headers: &[(String, String)], name: &str) -> bool {
    headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
}

pub fn default_build_upstream_request(
    base_endpoint: &str,
    ctx: &UpstreamBuildCtx<'_>,
) -> UpstreamRequest {
    let resolved_method = if ctx.method.trim().is_empty() {
        if ctx.body.is_empty() {
            "GET"
        } else {
            "POST"
        }
    } else {
        ctx.method.trim()
    };
    let is_post = resolved_method.eq_ignore_ascii_case("POST");
    let mut req = UpstreamRequest {
        url: join_endpoint_path(base_endpoint, ctx.upstream_path),
        method: resolved_method.to_ascii_uppercase(),
        post: is_post,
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
