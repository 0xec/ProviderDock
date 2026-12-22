//! Gateway request pipeline.
//!
//! `handle_request` stays a thin orchestrator: route parsing and resolution
//! live in `ingress`, upstream body construction in `body`, response relaying
//! in `relay`, and usage/pricing accounting in `usage`.

mod body;
mod ingress;
mod relay;
mod thinking;
mod usage;

use crate::agents;
use crate::gateway::http::{write_simple, HttpHead, ParsedHttpRequest};
use crate::gateway::router::RouteResolution;
use crate::gateway::GatewayHost;
use crate::modelsdev::ModelsDev;
use crate::net_guard::sanitize_url_for_log;
use crate::protocol::{codec_for, ProtocolCodec};
use crate::providers::UpstreamBuildCtx;
use serde_json::Value;
use std::sync::Arc;
use std::time::Instant;
use tokio::net::TcpStream;

fn is_allowed_host_header(host: &str, allow_lan: bool) -> bool {
    let trimmed = host.trim().to_ascii_lowercase();
    let (host_only, port_part) = if trimmed.starts_with('[') {
        match trimmed.find(']') {
            Some(end) => {
                let h = &trimmed[..=end];
                let rest = &trimmed[end + 1..];
                if rest.is_empty() {
                    (h, None)
                } else if let Some(p) = rest.strip_prefix(':') {
                    (h, Some(p))
                } else {
                    return false;
                }
            }
            None => return false,
        }
    } else if let Some((h, p)) = trimmed.split_once(':') {
        (h, Some(p))
    } else {
        (trimmed.as_str(), None)
    };
    if let Some(p) = port_part {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    if matches!(host_only, "127.0.0.1" | "localhost" | "[::1]") {
        return true;
    }
    if !allow_lan {
        return false;
    }
    if host_only.ends_with(".local") {
        return true;
    }
    let ip_str = host_only
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host_only);
    if let Ok(ip) = ip_str.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
            std::net::IpAddr::V6(v6) => {
                let seg0 = v6.segments()[0];
                // Loopback (::1), unique local (fc00::/7), or link-local (fe80::/10).
                v6.is_loopback() || (seg0 & 0xfe00) == 0xfc00 || (seg0 & 0xffc0) == 0xfe80
            }
        };
    }
    false
}

fn is_forbidden_simple_content_type(ct: &str) -> bool {
    let media = ct
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        media.as_str(),
        "text/plain" | "application/x-www-form-urlencoded" | "multipart/form-data" | "text/html"
    )
}

fn is_safe_upstream_suffix(path: &str) -> bool {
    let path_only = path.split('?').next().unwrap_or(path);
    if path.contains('\\') || path.contains('#') || path.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return false;
    }
    let path_lower = path_only.to_ascii_lowercase();
    if path_lower.contains("%2f") || path_lower.contains("%5c") || path_lower.contains("%00") {
        return false;
    }
    for seg in path_only.split('/') {
        let seg_lower = seg.to_ascii_lowercase();
        let decoded_dot = seg_lower.replace("%2e", ".");
        if seg == ".." || decoded_dot == ".." {
            return false;
        }
    }
    true
}

pub(crate) enum Preflight {
    Continue,
    Respond { status: u16, body: &'static str },
}

/// Validate the request head (Host, Origin, Content-Type, auth) before any body
/// bytes are read, so unauthenticated clients cannot make the gateway buffer
/// large payloads.
pub(crate) fn preflight(head: &HttpHead, app: &dyn GatewayHost) -> Preflight {
    let allow_lan = app.allow_lan();
    if !head
        .host
        .as_deref()
        .is_some_and(|h| is_allowed_host_header(h, allow_lan))
    {
        return Preflight::Respond {
            status: 403,
            body: r#"{"error":"invalid Host header"}"#,
        };
    }
    if head.path == "/health" {
        return Preflight::Respond {
            status: 200,
            body: r#"{"status":"ok","service":"providerdock-gateway"}"#,
        };
    }
    if head.origin.as_deref().is_some_and(|o| !o.trim().is_empty()) {
        return Preflight::Respond {
            status: 403,
            body: r#"{"error":"cross-origin requests are forbidden"}"#,
        };
    }
    if head.declares_body() {
        if let Some(ref ct) = head.content_type {
            if is_forbidden_simple_content_type(ct) {
                return Preflight::Respond {
                    status: 415,
                    body: r#"{"error":"unsupported Content-Type"}"#,
                };
            }
        }
    }
    if let Some(expected) = app.expected_auth_token() {
        let provided = head.auth_token.as_deref().unwrap_or("");
        if expected.is_empty()
            || !crate::gateway_auth::constant_time_eq(provided.as_bytes(), expected.as_bytes())
        {
            return Preflight::Respond {
                status: 401,
                body: r#"{"error":"unauthorized"}"#,
            };
        }
    }
    Preflight::Continue
}

pub async fn handle_request(
    mut socket: TcpStream,
    req: ParsedHttpRequest,
    app: Arc<dyn GatewayHost>,
    models_dev: Arc<ModelsDev>,
    http_client: reqwest::Client,
) {
    // Host header is mandatory: rejecting its absence keeps HTTP/1.0 or
    // header-dropping clients from bypassing the DNS-rebinding check.
    let allow_lan = app.allow_lan();
    if !req
        .host
        .as_deref()
        .is_some_and(|h| is_allowed_host_header(h, allow_lan))
    {
        write_simple(
            &mut socket,
            403,
            br#"{"error":"invalid Host header"}"#,
            "application/json",
        )
        .await;
        return;
    }
    if req.path == "/health" {
        write_simple(
            &mut socket,
            200,
            br#"{"status":"ok","service":"providerdock-gateway"}"#,
            "application/json",
        )
        .await;
        return;
    }

    // Security gates: block browser CSRF, DNS rebinding, and unauthenticated local access.
    if req.origin.as_deref().is_some_and(|o| !o.trim().is_empty()) {
        write_simple(
            &mut socket,
            403,
            br#"{"error":"cross-origin requests are forbidden"}"#,
            "application/json",
        )
        .await;
        return;
    }
    if !req.body.is_empty() {
        if let Some(ref ct) = req.content_type {
            if is_forbidden_simple_content_type(ct) {
                write_simple(
                    &mut socket,
                    415,
                    br#"{"error":"unsupported Content-Type"}"#,
                    "application/json",
                )
                .await;
                return;
            }
        }
    }
    if let Some(expected) = app.expected_auth_token() {
        let provided = req.auth_token.as_deref().unwrap_or("");
        if expected.is_empty()
            || !crate::gateway_auth::constant_time_eq(provided.as_bytes(), expected.as_bytes())
        {
            write_simple(
                &mut socket,
                401,
                br#"{"error":"unauthorized"}"#,
                "application/json",
            )
            .await;
            return;
        }
    }

    // 1. Route prefix `/route/<agent_id>/<upstream_suffix>` and the Agent handler.
    let (agent_id, upstream_suffix) = ingress::split_route_path(&req.path);
    if !is_safe_upstream_suffix(&upstream_suffix) {
        write_simple(
            &mut socket,
            400,
            br#"{"error":"invalid request path"}"#,
            "application/json",
        )
        .await;
        return;
    }
    let agent = agents::registry().get_or_default(&agent_id);
    let (subs, plans) = app.routing_snapshot();
    let agent_plan = plans.iter().find(|p| p.agent_id == agent_id);

    // 2. Let the Agent intercept local endpoints (`/v1/models`, `/count_tokens`, etc.).
    if let Some(local) =
        agent.handle_local_endpoint(&req.method, &upstream_suffix, &req.body, &subs, agent_plan)
    {
        write_simple(&mut socket, local.status, &local.body, local.content_type).await;
        return;
    }

    // 3. Parse the body and resolve the Subscription + Provider route.
    let req_json: Value = if req.body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&req.body).unwrap_or(Value::Null)
    };
    let incoming_model = req_json
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let session_seed = ingress::session_seed(
        agent.as_ref(),
        &agent_id,
        &req.headers,
        &req_json,
        &req.body,
    );
    let incoming_protocol = agent.detect_ingress_protocol(&upstream_suffix);
    let incoming_codec = codec_for(incoming_protocol);
    let route = ingress::resolve(
        agent.as_ref(),
        &agent_id,
        &subs,
        &plans,
        agent_plan,
        &incoming_model,
        incoming_protocol,
        &req_json,
        req.body.len(),
    );

    let model_id = if route.model_id.is_empty() {
        incoming_model.clone()
    } else {
        route.model_id.clone()
    };

    let (sub, provider) = match (&route.sub, &route.provider) {
        (Some(s), Some(p)) if !s.endpoint.is_empty() && route.found => (s.clone(), p.clone()),
        _ => {
            write_protocol_error(
                &mut socket,
                incoming_codec,
                502,
                "No active subscription route found for model",
            )
            .await;
            return;
        }
    };

    // 4/5. Ingress adjustments and upstream body construction.
    let prepared = match body::prepare(
        req_json,
        &req.body,
        agent.as_ref(),
        &sub,
        provider.as_ref(),
        &route,
        &model_id,
        &upstream_suffix,
        incoming_protocol,
        &http_client,
    )
    .await
    {
        Ok(prepared) => prepared,
        Err(e) => {
            write_protocol_error(&mut socket, incoming_codec, e.status, &e.message).await;
            return;
        }
    };

    // 7. Build and dispatch the upstream HTTP request via Providers.
    let upstream_req = provider.build_upstream_request(&UpstreamBuildCtx {
        sub: &sub,
        method: &req.method,
        client_headers: &req.headers,
        session_id: &session_seed,
        upstream_path: &prepared.upstream_suffix,
        body: &prepared.out_body_bytes,
        upstream_protocol: prepared.upstream_protocol,
    });

    if let Err(e) = crate::net_guard::validate_http_endpoint_url(&upstream_req.url, "上游地址") {
        crate::logger::warn(
            "providerdock.gateway",
            &format!("Rejected unsafe upstream endpoint: {}", e),
        );
        write_protocol_error(
            &mut socket,
            incoming_codec,
            502,
            &format!("upstream endpoint rejected: {}", e),
        )
        .await;
        return;
    }

    log_forwarding(
        &req,
        &route,
        &agent_id,
        &sub.name,
        &incoming_model,
        &model_id,
        prepared.incoming_protocol,
        prepared.upstream_protocol,
        prepared.needs_translation,
        prepared.req_is_stream,
        &upstream_req.url,
    );

    let start = Instant::now();
    let resp = match send_upstream(&http_client, &upstream_req).await {
        Ok(resp) => resp,
        Err(e) => {
            let safe_err = e.without_url();
            crate::logger::warn(
                "providerdock.gateway",
                &format!("Upstream request failed: {}", safe_err),
            );
            write_protocol_error(
                &mut socket,
                incoming_codec,
                502,
                &format!("upstream request failed: {}", safe_err),
            )
            .await;
            return;
        }
    };

    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_string();
    let ct_lower = content_type.to_lowercase();
    let is_sse_content_type = ct_lower.contains("event-stream") || ct_lower.contains("text/stream");
    let is_json_content_type = ct_lower.contains("application/json");
    let looks_stream = if is_json_content_type && !is_sse_content_type {
        false
    } else {
        prepared.req_is_stream || is_sse_content_type
    };

    let relay = relay::Relay {
        app: app.as_ref(),
        models_dev: &models_dev,
        route: &route,
        model_id: &model_id,
        incoming_model: &incoming_model,
        session_id: &session_seed,
        thinking_effort: &prepared.thinking_effort,
        provider: provider.as_ref(),
        incoming_protocol: prepared.incoming_protocol,
        upstream_protocol: prepared.upstream_protocol,
        needs_translation: prepared.needs_translation,
        status,
        start,
        request_body: &prepared.out_body_bytes,
    };

    // 8. Relay the response: translated stream, passthrough stream, or buffered.
    if prepared.needs_translation && status < 400 && looks_stream {
        relay.translated_stream(&mut socket, resp).await;
    } else if looks_stream && status < 400 {
        relay.passthrough_stream(&mut socket, resp).await;
    } else {
        relay.buffered(&mut socket, resp).await;
    }
}

async fn write_protocol_error(
    socket: &mut TcpStream,
    codec: &dyn ProtocolCodec,
    status: u16,
    message: &str,
) {
    let err = codec.encode_error(status, message);
    write_simple(
        socket,
        status,
        &serde_json::to_vec(&err).unwrap_or_default(),
        "application/json",
    )
    .await;
}

async fn send_upstream(
    http_client: &reqwest::Client,
    upstream_req: &crate::providers::UpstreamRequest,
) -> Result<reqwest::Response, reqwest::Error> {
    let method = reqwest::Method::from_bytes(upstream_req.method.as_bytes()).unwrap_or(
        if upstream_req.post {
            reqwest::Method::POST
        } else {
            reqwest::Method::GET
        },
    );
    let mut builder = http_client.request(method.clone(), &upstream_req.url);
    if !upstream_req.body.is_empty()
        || (method != reqwest::Method::GET && method != reqwest::Method::HEAD)
    {
        builder = builder.body(upstream_req.body.clone());
    }
    for (k, v) in &upstream_req.headers {
        builder = builder.header(k, v);
    }
    builder.send().await
}

#[allow(clippy::too_many_arguments)]
fn log_forwarding(
    req: &ParsedHttpRequest,
    route: &RouteResolution,
    agent_id: &str,
    sub_name: &str,
    incoming_model: &str,
    model_id: &str,
    incoming_protocol: crate::model::WireProtocol,
    upstream_protocol: crate::model::WireProtocol,
    needs_translation: bool,
    req_is_stream: bool,
    upstream_url: &str,
) {
    let redirect_note = if route.probe_redirected {
        format!(" probeRedirected={}->{}", route.original_model, model_id)
    } else {
        String::new()
    };
    crate::logger::info(
        "providerdock.gateway",
        &format!(
            "Forwarding: {} {} agent={} sub={} model={}->{} stream={} mode={}->{:?} upstream={}{}",
            req.method,
            sanitize_url_for_log(&req.path),
            agent_id,
            sub_name,
            incoming_model,
            model_id,
            req_is_stream,
            if needs_translation {
                format!("{:?}", incoming_protocol)
            } else {
                "passthrough".into()
            },
            upstream_protocol,
            sanitize_url_for_log(upstream_url),
            redirect_note
        ),
    );
}
