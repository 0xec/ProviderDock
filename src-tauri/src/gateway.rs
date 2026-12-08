use crate::model::*;
use crate::modelsdev::ModelsDev;
use crate::protocol::{self, estimate_cost, Pricing};
use crate::providers::{builtin_providers, Provider};
use crate::state::AppState;
use futures_util::StreamExt;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

pub struct Gateway {
    pub running: AtomicBool,
    pub port: std::sync::atomic::AtomicU16,
}

impl Gateway {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            running: AtomicBool::new(false),
            port: std::sync::atomic::AtomicU16::new(0),
        })
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn start(self: &Arc<Self>, port: u16, app: AppState, models_dev: Arc<ModelsDev>) -> bool {
        if self.is_running() {
            return true;
        }
        self.running.store(true, Ordering::SeqCst);
        self.port.store(port, Ordering::SeqCst);
        crate::logger::info("aisub.gateway", &format!("Gateway starting on 127.0.0.1:{}", port));
        let gw = self.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("gateway runtime");
            rt.block_on(async move {
                run_server(port, gw, app, models_dev).await
            });
        });
        true
    }

    pub fn stop(&self) {
        if !self.is_running() {
            return;
        }
        self.running.store(false, Ordering::SeqCst);
        crate::logger::info("aisub.gateway", "Gateway stopping");
    }
}

struct RouteResolution {
    found: bool,
    agent_id: String,
    sub: Option<SubscriptionAccount>,
    model_id: String,
    model_spec: ModelSpec,
    provider: Option<Provider>,
}

fn parse_client_headers(raw: &str) -> Vec<(String, String)> {
    let excluded = [
        "authorization", "connection", "content-length", "content-type", "cookie", "host",
        "keep-alive", "proxy-authorization", "proxy-authenticate", "te", "trailer",
        "transfer-encoding", "upgrade",
    ];
    let mut out = vec![];
    for line in raw.split('\n').skip(1) {
        let line = line.trim();
        if let Some(colon) = line.find(':') {
            let name = line[..colon].trim().to_lowercase();
            if excluded.contains(&name.as_str()) {
                continue;
            }
            out.push((name, line[colon + 1..].trim().to_string()));
        }
    }
    out
}

fn agent_public_model_id(agent_id: &str, index: usize, model_id: &str) -> String {
    if agent_id == "claude-desktop" {
        return crate::agents::claude_desktop_alias_public(index, model_id);
    }
    model_id.to_string()
}

fn resolve_route(
    subs: &[SubscriptionAccount],
    plans: &[AgentConfigPlan],
    agent_id: &str,
    model_id: &str,
) -> RouteResolution {
    let mut target_sub_id = String::new();
    let mut resolved_model = model_id.to_string();
    let mut normalized = model_id.to_string();
    if normalized.to_lowercase().ends_with("[1m]") {
        normalized.truncate(normalized.len() - 4);
    }

    for p in plans {
        if p.agent_id != agent_id {
            continue;
        }
        let ordered = ordered_bindings_default_first(p);
        for (i, b) in ordered.iter().enumerate() {
            let alias = agent_public_model_id(agent_id, i, &b.model_id);
            if alias.eq_ignore_ascii_case(&normalized) || b.model_id == normalized {
                target_sub_id = b.sub_id.clone();
                resolved_model = b.model_id.clone();
                break;
            }
        }
        if target_sub_id.is_empty() {
            for b in &p.bindings {
                if b.model_id == normalized {
                    target_sub_id = b.sub_id.clone();
                    resolved_model = b.model_id.clone();
                    break;
                }
            }
        }
        if target_sub_id.is_empty() {
            target_sub_id = p.default_binding.sub_id.clone();
            if !p.default_binding.model_id.is_empty() {
                resolved_model = p.default_binding.model_id.clone();
            }
        }
        break;
    }

    for s in subs {
        if s.id == target_sub_id || (target_sub_id.is_empty() && !s.endpoint.is_empty()) {
            let model_spec = s
                .models
                .iter()
                .find(|m| m.id == resolved_model)
                .cloned()
                .unwrap_or_else(|| ModelSpec::new(&resolved_model, 200, 16, &["text"], &[]));
            let provider = crate::providers::all_providers().into_iter().find(|p| p.desc.id == s.provider_id);
            return RouteResolution {
                found: true,
                agent_id: agent_id.to_string(),
                sub: Some(s.clone()),
                model_id: resolved_model,
                model_spec,
                provider,
            };
        }
    }
    RouteResolution {
        found: false,
        agent_id: agent_id.to_string(),
        sub: None,
        model_id: resolved_model,
        model_spec: ModelSpec::new("", 200, 16, &["text"], &[]),
        provider: None,
    }
}

fn derive_session_seed(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    if let Ok(obj) = serde_json::from_str::<Value>(&text) {
        if let Some(key) = obj.get("prompt_cache_key").and_then(|v| v.as_str()) {
            if !key.trim().is_empty() {
                return format!("cache_key:{}", key.trim());
            }
        }
        if let Some(messages) = obj.get("messages").and_then(|m| m.as_array()) {
            for m in messages {
                if m.get("role").and_then(|r| r.as_str()) == Some("user") {
                    if let Some(c) = m.get("content") {
                        if let Some(s) = c.as_str() {
                            if !s.is_empty() {
                                return s.to_string();
                            }
                        } else if let Some(arr) = c.as_array() {
                            return serde_json::to_string(arr).unwrap_or_default();
                        }
                    }
                }
            }
        }
        if let Some(input) = obj.get("input") {
            if let Some(s) = input.as_str() {
                if !s.is_empty() {
                    return s.to_string();
                }
            } else if let Some(arr) = input.as_array() {
                for item in arr {
                    if item.get("role").and_then(|r| r.as_str()) == Some("user") {
                        if let Some(s) = item.get("content").and_then(|c| c.as_str()) {
                            if !s.is_empty() {
                                return s.to_string();
                            }
                        }
                    }
                }
            }
        }
    }
    text.to_string()
}

fn sha_hex(input: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(input.as_bytes());
    h.finalize().iter().map(|b| format!("{:02x}", b)).collect()
}

async fn run_server(port: u16, gw: Arc<Gateway>, app: AppState, models_dev: Arc<ModelsDev>) {
    use tokio::io::AsyncReadExt;
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        Err(e) => {
            crate::logger::warn(
                "aisub.gateway",
                &format!("Gateway failed to listen on {}: {}", port, e),
            );
            gw.running.store(false, Ordering::SeqCst);
            return;
        }
    };
    loop {
        if !gw.is_running() {
            break;
        }
        let accept = tokio::time::timeout(std::time::Duration::from_millis(400), listener.accept()).await;
        let (mut socket, _addr) = match accept {
            Ok(Ok(v)) => v,
            _ => continue,
        };
        let app = app.clone();
        let md = models_dev.clone();
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let mut header_end = None;
            let mut content_length = 0usize;
            loop {
                let mut chunk = [0u8; 8192];
                let n = match socket.read(&mut chunk).await {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(_) => return,
                };
                buf.extend_from_slice(&chunk[..n]);
                if header_end.is_none() {
                    if let Some(pos) = find_subsequence(&buf, b"\r\n\r\n") {
                        header_end = Some(pos);
                        let head = String::from_utf8_lossy(&buf[..pos]);
                        for line in head.split('\n') {
                            let l = line.trim().to_lowercase();
                            if let Some(rest) = l.strip_prefix("content-length:") {
                                content_length = rest.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                }
                if let Some(pos) = header_end {
                    if buf.len() >= pos + 4 + content_length {
                        break;
                    }
                }
            }
            if let Some(pos) = header_end {
                let request = buf[..(pos + 4 + content_length).min(buf.len())].to_vec();
                handle_request(socket, request, pos, app, md).await;
            }
        });
    }
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

async fn write_simple(
    socket: &mut tokio::net::TcpStream,
    status: u16,
    body: &[u8],
    content_type: &str,
) {
    use tokio::io::AsyncWriteExt;
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        status,
        if status >= 400 { "Error" } else { "OK" },
        content_type,
        body.len()
    );
    let _ = socket.write_all(head.as_bytes()).await;
    let _ = socket.write_all(body).await;
    let _ = socket.flush().await;
    let _ = socket.shutdown().await;
}

async fn handle_request(
    mut socket: tokio::net::TcpStream,
    raw: Vec<u8>,
    header_end: usize,
    app: AppState,
    models_dev: Arc<ModelsDev>,
) {
    use tokio::io::AsyncWriteExt;
    let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
    let lines: Vec<&str> = head.split('\n').collect();
    if lines.is_empty() {
        return;
    }
    let req_line: Vec<&str> = lines[0].trim().split(' ').collect();
    if req_line.len() < 2 {
        return;
    }
    let method = req_line[0];
    let full_path = req_line[1];
    let body = &raw[header_end + 4..];

    if full_path == "/health" {
        write_simple(
            &mut socket,
            200,
            br#"{"status":"ok","service":"ai-sub-switch-gateway"}"#,
            "application/json",
        )
        .await;
        return;
    }

    let mut agent_id = "opencode".to_string();
    let mut upstream_suffix = full_path.to_string();
    if let Some(rest) = full_path.strip_prefix("/route/") {
        if let Some(slash) = rest.find('/') {
            agent_id = rest[..slash].to_string();
            upstream_suffix = rest[slash..].to_string();
        }
    }

    let (subs, plans) = match app.router.read() {
        Ok(r) => (r.subs.clone(), r.plans.clone()),
        Err(_) => (vec![], vec![]),
    };

    if method == "GET"
        && (upstream_suffix == "/v1/models"
            || upstream_suffix == "/models"
            || upstream_suffix.starts_with("/v1/models?"))
    {
        let mut data = vec![];
        for p in &plans {
            if p.agent_id != agent_id {
                continue;
            }
            let ordered = ordered_bindings_default_first(p);
            for (i, b) in ordered.iter().enumerate() {
                let mut sub_name = b.sub_id.clone();
                for s in &subs {
                    if s.id == b.sub_id {
                        sub_name = s.name.clone();
                        break;
                    }
                }
                let exposed = agent_public_model_id(&agent_id, i, &b.model_id);
                data.push(json!({
                    "id": exposed,
                    "object": "model",
                    "type": "model",
                    "display_name": format!("{} / {}", sub_name, b.model_id),
                    "owned_by": sub_name,
                }));
            }
            break;
        }
        let body = serde_json::to_vec(&json!({"object": "list", "data": data, "has_more": false}))
            .unwrap_or_default();
        write_simple(&mut socket, 200, &body, "application/json").await;
        return;
    }

    if method == "POST" && upstream_suffix.contains("/count_tokens") {
        let est = (body.len() / 4).max(1);
        let body = serde_json::to_vec(&json!({"input_tokens": est})).unwrap_or_default();
        write_simple(&mut socket, 200, &body, "application/json").await;
        return;
    }

    let client_headers = parse_client_headers(&head);
    let mut req_json: Value = serde_json::from_slice(body).unwrap_or(json!({}));
    let incoming_model = req_json
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let route = resolve_route(&subs, &plans, &agent_id, &incoming_model);
    let model_id = if route.model_id.is_empty() {
        incoming_model.clone()
    } else {
        route.model_id.clone()
    };

    let (sub, provider) = match (&route.sub, &route.provider) {
        (Some(s), Some(p)) if !s.endpoint.is_empty() && route.found => (s.clone(), p.clone()),
        _ => {
            let err = br#"{"error":{"message":"No active subscription route found for model"}}"#;
            let head = format!(
                "HTTP/1.1 502 Bad Gateway\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                err.len()
            );
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket.write_all(err).await;
            let _ = socket.shutdown().await;
            return;
        }
    };

    let mut body_modified = false;
    if !req_json.is_null() && !model_id.is_empty() && model_id != incoming_model {
        req_json["model"] = json!(model_id);
        body_modified = true;
    }
    if req_json.is_object()
        && !upstream_suffix.contains("/responses")
        && req_json.get("max_tokens").is_none()
        && req_json.get("max_completion_tokens").is_none()
        && req_json.get("max_output_tokens").is_none()
        && route.model_spec.max_output_tokens_k > 0
    {
        req_json["max_tokens"] = json!(route.model_spec.max_output_tokens_k * 1000);
        body_modified = true;
    }

    let incoming_protocol = if upstream_suffix.contains("/messages") {
        ApiProtocol::Anthropic
    } else {
        ApiProtocol::OpenAi
    };
    let session_seed = client_headers
        .iter()
        .find(|(k, _)| k == "x-opencode-session")
        .map(|(_, v)| v.clone())
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| {
            let alt = client_headers
                .iter()
                .find(|(k, _)| k == "x-session-id")
                .map(|(_, v)| v.clone())
                .filter(|v| !v.trim().is_empty());
            let seed = alt.unwrap_or_else(|| derive_session_seed(body));
            format!("ses_{}", &sha_hex(&format!("{}:{}", agent_id, seed))[..20])
        });

    let upstream_protocol = provider.upstream_protocol(&sub, incoming_protocol, &model_id);
    let translate_to_anthropic = incoming_protocol == ApiProtocol::OpenAi
        && upstream_protocol == ApiProtocol::Anthropic
        && upstream_suffix.contains("/chat/completions");
    let translate_anth_to_openai = incoming_protocol == ApiProtocol::Anthropic
        && upstream_protocol == ApiProtocol::OpenAi
        && req_json.is_object();
    let req_is_stream = req_json.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);

    if translate_to_anthropic && req_json.is_object() {
        req_json = protocol::translate_openai_to_anthropic_request(&req_json);
        upstream_suffix = "/v1/messages".into();
        body_modified = true;
    } else if translate_anth_to_openai {
        protocol::normalize_anthropic_messages(&mut req_json);
        req_json = protocol::translate_anthropic_to_openai_request(&req_json);
        upstream_suffix = "/v1/chat/completions".into();
        body_modified = true;
    } else if upstream_suffix.contains("/messages") && req_json.is_object() {
        if protocol::normalize_anthropic_messages(&mut req_json) {
            body_modified = true;
        }
    } else if upstream_suffix.contains("/chat/completions")
        && req_is_stream
        && req_json.get("stream_options").is_none()
    {
        req_json["stream_options"] = json!({"include_usage": true});
        body_modified = true;
    }

    let out_body = if body_modified {
        serde_json::to_vec(&req_json).unwrap_or_else(|_| body.to_vec())
    } else {
        body.to_vec()
    };

    let upstream_req = provider.build_upstream_request(
        &sub,
        &client_headers,
        &session_seed,
        &upstream_suffix,
        &out_body,
        upstream_protocol,
    );

    crate::logger::info(
        "aisub.gateway",
        &format!(
            "Forwarding: {} {} agent={} sub={} model={}->{} stream={} translate={} upstream={}",
            method,
            full_path,
            agent_id,
            sub.name,
            incoming_model,
            model_id,
            req_is_stream,
            if translate_to_anthropic {
                "openai->anthropic"
            } else if translate_anth_to_openai {
                "anthropic->openai"
            } else {
                "passthrough"
            },
            upstream_req.url
        ),
    );

    let client = reqwest::Client::new();
    let mut builder = if upstream_req.post {
        client.post(&upstream_req.url).body(upstream_req.body.clone())
    } else {
        client.get(&upstream_req.url)
    };
    for (k, v) in &upstream_req.headers {
        builder = builder.header(k, v);
    }
    let start = Instant::now();
    let resp = match builder.send().await {
        Ok(r) => r,
        Err(e) => {
            crate::logger::warn("aisub.gateway", &format!("Upstream request failed: {}", e));
            let err = json!({"error": {"message": format!("upstream request failed: {}", e)}});
            write_simple(
                &mut socket,
                502,
                &serde_json::to_vec(&err).unwrap_or_default(),
                "application/json",
            )
            .await;
            return;
        }
    };

    let status = resp.status().as_u16();
    let is_http_error = status >= 400;
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_string();

    let convert_stream = translate_anth_to_openai && !is_http_error && req_is_stream;

    if convert_stream {
        let mut headers_sent = false;
        let mut acc = Vec::new();
        let mut sse_buf = Vec::new();
        let mut translator = AnthropicStreamTranslator::new(&model_id);
        let mut stream = resp.bytes_stream();
        let mut ttft_ms: i64 = -1;
        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(c) => c,
                Err(_) => break,
            };
            if ttft_ms < 0 {
                ttft_ms = start.elapsed().as_millis() as i64;
            }
            acc.extend_from_slice(&chunk);
            if !headers_sent {
                headers_sent = true;
                let head = format!(
                    "HTTP/1.1 {} OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                    status
                );
                let _ = socket.write_all(head.as_bytes()).await;
            }
            sse_buf.extend_from_slice(&chunk);
            while let Some(nl) = sse_buf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = sse_buf.drain(..=nl).collect();
                let line_str = String::from_utf8_lossy(&line).trim().to_string();
                if !line_str.starts_with("data:") {
                    continue;
                }
                let payload = line_str[5..].trim().to_string();
                if payload.is_empty() || payload == "[DONE]" {
                    continue;
                }
                if let Ok(obj) = serde_json::from_str::<Value>(&payload) {
                    for ev in translator.process(&obj) {
                        write_chunk(&mut socket, &ev).await;
                    }
                }
            }
            let _ = socket.flush().await;
        }
        for ev in translator.finish() {
            write_chunk(&mut socket, &ev).await;
        }
        let _ = socket.write_all(b"0\r\n\r\n").await;
        let _ = socket.flush().await;
        let _ = socket.shutdown().await;
        record_usage(&app, &models_dev, &route, &model_id, &incoming_model, &acc, status, is_http_error, start, ttft_ms, true, String::new());
        return;
    }

    let looks_stream = req_is_stream
        || content_type.contains("event-stream")
        || content_type.contains("text/stream");

    if looks_stream {
        let head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            status,
            if is_http_error { "Error" } else { "OK" },
            if content_type.contains("event-stream") { "text/event-stream" } else { "application/json" }
        );
        let _ = socket.write_all(head.as_bytes()).await;
        let mut stream = resp.bytes_stream();
        let mut acc = Vec::new();
        let mut ttft_ms: i64 = -1;
        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(c) => c,
                Err(_) => break,
            };
            if ttft_ms < 0 {
                ttft_ms = start.elapsed().as_millis() as i64;
            }
            acc.extend_from_slice(&chunk);
            let framed = format!("{:x}\r\n", chunk.len());
            let _ = socket.write_all(framed.as_bytes()).await;
            let _ = socket.write_all(&chunk).await;
            let _ = socket.write_all(b"\r\n").await;
            let _ = socket.flush().await;
        }
        let _ = socket.write_all(b"0\r\n\r\n").await;
        let _ = socket.flush().await;
        let _ = socket.shutdown().await;
        record_usage(&app, &models_dev, &route, &model_id, &incoming_model, &acc, status, is_http_error, start, ttft_ms, true, String::new());
        return;
    }

    let bytes = resp.bytes().await.unwrap_or_default();
    let final_body = if translate_anth_to_openai && !is_http_error {
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(json!({}));
        serde_json::to_vec(&protocol::translate_anthropic_to_openai_response(&v, &model_id))
            .unwrap_or_default()
    } else {
        bytes.to_vec()
    };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        status,
        if is_http_error { "Error" } else { "OK" },
        final_body.len()
    );
    let _ = socket.write_all(head.as_bytes()).await;
    let _ = socket.write_all(&final_body).await;
    let _ = socket.flush().await;
    let _ = socket.shutdown().await;

    let total_ms = start.elapsed().as_millis() as i64;
    let error_body = if is_http_error {
        format_error_body(&bytes)
    } else {
        String::new()
    };
    record_usage(
        &app, &models_dev, &route, &model_id, &incoming_model, &bytes, status, is_http_error,
        start, total_ms, false, error_body,
    );
}

async fn write_chunk(socket: &mut tokio::net::TcpStream, data: &[u8]) {
    use tokio::io::AsyncWriteExt;
    if data.is_empty() {
        return;
    }
    let framed = format!("{:x}\r\n", data.len());
    let _ = socket.write_all(framed.as_bytes()).await;
    let _ = socket.write_all(data).await;
    let _ = socket.write_all(b"\r\n").await;
}

fn format_error_body(raw: &[u8]) -> String {
    let trimmed = String::from_utf8_lossy(raw).trim().to_string();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(v) = serde_json::from_str::<Value>(&trimmed) {
        return serde_json::to_string_pretty(&v).unwrap_or(trimmed);
    }
    if trimmed.len() > 16384 {
        return format!("{}\n... [truncated]", &trimmed[..16384]);
    }
    trimmed
}

#[allow(clippy::too_many_arguments)]
fn record_usage(
    app: &AppState,
    models_dev: &Arc<ModelsDev>,
    route: &RouteResolution,
    model_id: &str,
    incoming_model: &str,
    payload: &[u8],
    status: u16,
    is_http_error: bool,
    start: Instant,
    ttft_ms: i64,
    is_stream: bool,
    error_body: String,
) {
    let total_ms = (start.elapsed().as_millis() as i64).max(1);
    let ttft = if ttft_ms >= 0 { ttft_ms } else { total_ms };
    let usage = protocol::extract_usage(payload);
    let gen_sec = if is_stream {
        ((total_ms - if ttft_ms >= 0 { ttft_ms } else { 0 }) as f64 / 1000.0).max(0.1)
    } else {
        (total_ms as f64 / 1000.0).max(0.1)
    };
    let tps = if usage.output_tokens > 0 {
        (usage.output_tokens as f64 / gen_sec).round() as i64
    } else {
        0
    };
    let total_input = protocol::total_input_tokens(&usage);
    let hit_pct = protocol::cache_hit_percent(&usage);

    let mut pricing = Pricing {
        has_pricing: route.model_spec.has_pricing,
        input: route.model_spec.input_cost_per_m,
        output: route.model_spec.output_cost_per_m,
        cache_read: route.model_spec.cache_read_cost_per_m,
        cache_write: route.model_spec.cache_write_cost_per_m,
    };
    if !pricing.has_pricing {
        let looked = models_dev
            .lookup(model_id)
            .or_else(|| if incoming_model.is_empty() { None } else { models_dev.lookup(incoming_model) });
        if let Some(found) = looked {
            pricing = Pricing {
                has_pricing: found.has_pricing,
                input: found.input_cost_per_m,
                output: found.output_cost_per_m,
                cache_read: found.cache_read_cost_per_m,
                cache_write: found.cache_write_cost_per_m,
            };
        }
    }
    let est_cost = estimate_cost(&usage, &pricing);

    if usage.input_tokens > 0 || usage.output_tokens > 0 || !model_id.is_empty() || is_http_error {
        let now = chrono::Local::now();
        let sub_name = route
            .sub
            .as_ref()
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let speed = if is_http_error {
            "—".to_string()
        } else {
            format!("≈{} tok/s", tps)
        };
        let entry = json!({
            "date": now.format("%Y-%m-%d").to_string(),
            "time": now.format("%H:%M:%S").to_string(),
            "agent": route.agent_id.clone(),
            "sub": sub_name,
            "model": if model_id.is_empty() { "-".to_string() } else { model_id.to_string() },
            "cost": format!("${:.4}", est_cost),
            "input": total_input.to_string(),
            "output": usage.output_tokens.to_string(),
            "cache": usage.cache_read_tokens.to_string(),
            "cachePct": format!("{:.1}%", hit_pct),
            "speed": speed,
            "ttft": format!("≈{:.1}s", ttft as f64 / 1000.0),
            "status": status,
            "errorBody": error_body,
        });
        app.record_usage(entry);
    }
    crate::logger::info(
        "aisub.gateway",
        &format!(
            "Completed: agent={} model={} httpStatus={} totalMs={} ttftMs={} in={} out={} cacheRead={} error={}",
            route.agent_id,
            model_id,
            status,
            total_ms,
            ttft_ms,
            usage.input_tokens,
            usage.output_tokens,
            usage.cache_read_tokens,
            is_http_error
        ),
    );
}

struct AnthropicStreamTranslator {
    model_id: String,
    msg_started: bool,
    next_block: i32,
    active_text: i32,
    active_thinking: i32,
    tool_blocks: std::collections::HashMap<i64, i32>,
    stop_reason: String,
    out_tokens: i64,
}

impl AnthropicStreamTranslator {
    fn new(model_id: &str) -> Self {
        Self {
            model_id: model_id.to_string(),
            msg_started: false,
            next_block: 0,
            active_text: -1,
            active_thinking: -1,
            tool_blocks: std::collections::HashMap::new(),
            stop_reason: "end_turn".into(),
            out_tokens: 0,
        }
    }

    fn event(name: &str, payload: Value) -> Vec<u8> {
        format!("event: {}\ndata: {}\n\n", name, payload).into_bytes()
    }

    fn process(&mut self, obj: &Value) -> Vec<Vec<u8>> {
        let mut out = vec![];
        if !self.msg_started {
            self.msg_started = true;
            out.push(Self::event(
                "message_start",
                json!({
                    "type": "message_start",
                    "message": {
                        "id": obj.get("id").and_then(|v| v.as_str()).unwrap_or("msg_proxy"),
                        "type": "message",
                        "role": "assistant",
                        "content": [],
                        "model": self.model_id,
                        "stop_reason": null,
                        "stop_sequence": null,
                        "usage": {"input_tokens": 0, "output_tokens": 0}
                    }
                }),
            ));
        }
        if let Some(u) = obj.get("usage") {
            if let Some(o) = u.get("completion_tokens").and_then(|v| v.as_i64()) {
                self.out_tokens = o;
            }
        }
        let choices = match obj.get("choices").and_then(|c| c.as_array()) {
            Some(c) if !c.is_empty() => c,
            _ => return out,
        };
        let ch = &choices[0];
        let delta = ch.get("delta").cloned().unwrap_or(json!({}));
        let reasoning = delta
            .get("reasoning_content")
            .and_then(|v| v.as_str())
            .or_else(|| delta.get("reasoning").and_then(|v| v.as_str()))
            .unwrap_or("");
        if !reasoning.is_empty() {
            if self.active_thinking < 0 {
                self.active_thinking = self.next_block;
                self.next_block += 1;
                out.push(Self::event(
                    "content_block_start",
                    json!({
                        "type": "content_block_start",
                        "index": self.active_thinking,
                        "content_block": {"type": "thinking", "thinking": ""}
                    }),
                ));
            }
            out.push(Self::event(
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": self.active_thinking,
                    "delta": {"type": "thinking_delta", "thinking": reasoning}
                }),
            ));
        }
        let text = delta.get("content").and_then(|v| v.as_str()).unwrap_or("");
        if !text.is_empty() {
            if self.active_thinking >= 0 {
                out.push(Self::event(
                    "content_block_stop",
                    json!({"type": "content_block_stop", "index": self.active_thinking}),
                ));
                self.active_thinking = -1;
            }
            if self.active_text < 0 {
                self.active_text = self.next_block;
                self.next_block += 1;
                out.push(Self::event(
                    "content_block_start",
                    json!({
                        "type": "content_block_start",
                        "index": self.active_text,
                        "content_block": {"type": "text", "text": ""}
                    }),
                ));
            }
            out.push(Self::event(
                "content_block_delta",
                json!({
                    "type": "content_block_delta",
                    "index": self.active_text,
                    "delta": {"type": "text_delta", "text": text}
                }),
            ));
        }
        if let Some(tcs) = delta.get("tool_calls").and_then(|v| v.as_array()) {
            if self.active_thinking >= 0 {
                out.push(Self::event(
                    "content_block_stop",
                    json!({"type": "content_block_stop", "index": self.active_thinking}),
                ));
                self.active_thinking = -1;
            }
            if self.active_text >= 0 {
                out.push(Self::event(
                    "content_block_stop",
                    json!({"type": "content_block_stop", "index": self.active_text}),
                ));
                self.active_text = -1;
            }
            for tc in tcs {
                let idx = tc.get("index").and_then(|v| v.as_i64()).unwrap_or(0);
                let f = tc.get("function").cloned().unwrap_or(json!({}));
                if !self.tool_blocks.contains_key(&idx) {
                    let blk = self.next_block;
                    self.next_block += 1;
                    self.tool_blocks.insert(idx, blk);
                    out.push(Self::event(
                        "content_block_start",
                        json!({
                            "type": "content_block_start",
                            "index": blk,
                            "content_block": {
                                "type": "tool_use",
                                "id": tc.get("id").and_then(|v| v.as_str()).map(|s| s.to_string()).unwrap_or_else(|| format!("toolu_{}", blk)),
                                "name": f.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                                "input": {}
                            }
                        }),
                    ));
                }
                if let Some(args) = f.get("arguments").and_then(|v| v.as_str()) {
                    if !args.is_empty() {
                        let blk = *self.tool_blocks.get(&idx).unwrap();
                        out.push(Self::event(
                            "content_block_delta",
                            json!({
                                "type": "content_block_delta",
                                "index": blk,
                                "delta": {"type": "input_json_delta", "partial_json": args}
                            }),
                        ));
                    }
                }
            }
        }
        if let Some(fr) = ch.get("finish_reason").and_then(|v| v.as_str()) {
            if fr == "tool_calls" {
                self.stop_reason = "tool_use".into();
            } else if fr == "length" {
                self.stop_reason = "max_tokens".into();
            }
        }
        out
    }

    fn finish(&mut self) -> Vec<Vec<u8>> {
        let mut out = vec![];
        if !self.msg_started {
            return out;
        }
        if self.active_thinking >= 0 {
            out.push(Self::event(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": self.active_thinking}),
            ));
        }
        if self.active_text >= 0 {
            out.push(Self::event(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": self.active_text}),
            ));
        }
        let mut idxs: Vec<i32> = self.tool_blocks.values().cloned().collect();
        idxs.sort();
        for i in idxs {
            out.push(Self::event(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": i}),
            ));
        }
        out.push(Self::event(
            "message_delta",
            json!({
                "type": "message_delta",
                "delta": {"stop_reason": self.stop_reason, "stop_sequence": null},
                "usage": {"output_tokens": self.out_tokens}
            }),
        ));
        out.push(Self::event("message_stop", json!({"type": "message_stop"})));
        out
    }
}

#[allow(dead_code)]
fn _map_unused() -> Map<String, Value> {
    Map::new()
}
