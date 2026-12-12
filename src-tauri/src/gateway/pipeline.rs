use crate::agents;
use crate::gateway::background_probe::{classify_probe, ProbeKind};
use crate::gateway::http::{
    finish_chunked, write_chunk, write_chunked_head, write_simple, ParsedHttpRequest,
};
use crate::gateway::remote_image;
use crate::gateway::router::{resolve_route, RouteResolution};
use crate::modelsdev::ModelsDev;
use crate::protocol::ir::{self as effort_log, CanonicalStreamEvent};
use crate::protocol::{self, codec_for, estimate_cost, Pricing, SseParser, Usage};
use crate::providers::UpstreamBuildCtx;
use crate::state::AppState;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Instant;
use tokio::io::AsyncWriteExt;

pub async fn handle_request(
    mut socket: tokio::net::TcpStream,
    req: ParsedHttpRequest,
    app: AppState,
    models_dev: Arc<ModelsDev>,
    http_client: reqwest::Client,
) {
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

    // 1. Parse route prefix `/route/<agent_id>/<upstream_suffix>` and resolve Agent handler.
    let mut agent_id = "opencode".to_string();
    let mut upstream_suffix = req.path.clone();
    if let Some(rest) = req.path.strip_prefix("/route/") {
        if let Some(slash) = rest.find('/') {
            agent_id = rest[..slash].to_string();
            upstream_suffix = rest[slash..].to_string();
        }
    }

    let agent = agents::registry().get_or_default(&agent_id);
    let (subs, plans) = match app.router.read() {
        Ok(r) => (r.subs.clone(), r.plans.clone()),
        Err(_) => (vec![], vec![]),
    };
    let agent_plan = plans.iter().find(|p| p.agent_id == agent_id);

    // 2. Let the Agent intercept local endpoints (`/v1/models`, `/count_tokens`, etc.).
    if let Some(local) =
        agent.handle_local_endpoint(&req.method, &upstream_suffix, &req.body, &subs, agent_plan)
    {
        write_simple(&mut socket, local.status, &local.body, local.content_type).await;
        return;
    }

    // 3. Parse JSON body and resolve Subscription + Provider route.
    let has_body = !req.body.is_empty();
    let mut req_json: Value = if has_body {
        serde_json::from_slice(&req.body).unwrap_or(Value::Null)
    } else {
        Value::Null
    };
    let incoming_model = req_json
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    // 3a. Derive session seed first（Agent-aware header extraction + deterministic fallback）：
    //     会话级模型锁定需要它作为键，故提前到路由解析之前。
    let session_seed = agent
        .extract_session_id(&req.headers, &req_json)
        .unwrap_or_else(|| {
            let seed = derive_session_seed(&req.body);
            format!("ses_{}", &sha_hex(&format!("{}:{}", agent_id, seed))[..20])
        });

    // 3b. 会话级模型锁定：每 512 次请求顺带过期清理，防止长期运行内存增长。
    static REQ_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let req_no = REQ_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // Mutex 中毒（其他线程 panic）时退回无锁定的原行为，绝不让网关因此拒绝服务。
    // 锁只在同步段内持有，避免 guard 跨 await 导致 future 非 Send。
    let mut route = {
        let mut guard = app.session_lock.lock().ok();
        if let Some(g) = guard.as_deref_mut() {
            if req_no.is_multiple_of(512) {
                g.prune(now_secs);
            }
            let _ = &g;
        }
        resolve_route(
            &subs,
            &plans,
            agent.as_ref(),
            &agent_id,
            &incoming_model,
            guard.as_deref_mut(),
            Some(&session_seed),
            now_secs,
        )
    };
    // 客户端后台通道识别（第二道防线，公共逻辑见 background_probe 模块）：
    // 普通后台探针（无工具定义的小 body 请求）改道到该 Agent 的默认绑定；
    // 网关健康检查保留按请求模型解析出的路由，避免默认绑定上游拒绝探针。
    if let Some(kind) = classify_probe(&req_json, req.body.len()) {
        match kind {
            ProbeKind::ToollessSmallRequest => {
                if let Some(plan) = agent_plan {
                    let redirected = crate::gateway::background_probe::redirect_to_default_binding(
                        &mut route,
                        &agent_id,
                        &incoming_model,
                        &subs,
                        &plan.default_binding.sub_id,
                        &plan.default_binding.model_id,
                    );
                    if redirected {
                        crate::logger::info(
                            "providerdock.gateway",
                            &format!(
                                "Probe redirect: model={} -> {} (agent={})",
                                incoming_model, route.model_id, agent_id
                            ),
                        );
                    }
                }
            }
            ProbeKind::GatewayHealthCheck => {
                crate::logger::info(
                    "providerdock.gateway",
                    &format!(
                        "Health probe kept on model={} -> {} (agent={})",
                        incoming_model, route.model_id, agent_id
                    ),
                );
            }
        }
    }

    let model_id = if route.model_id.is_empty() {
        incoming_model.clone()
    } else {
        route.model_id.clone()
    };

    let incoming_protocol = agent.detect_ingress_protocol(&upstream_suffix);
    let incoming_codec = codec_for(incoming_protocol);

    let (sub, provider) = match (&route.sub, &route.provider) {
        (Some(s), Some(p)) if !s.endpoint.is_empty() && route.found => (s.clone(), p.clone()),
        _ => {
            let err =
                incoming_codec.encode_error(502, "No active subscription route found for model");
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

    // 4. Determine upstream protocol & allow Agent ingress adjustments.
    let upstream_protocol = provider.resolve_upstream_protocol(&sub, incoming_protocol, &model_id);
    let upstream_codec = codec_for(upstream_protocol);
    let needs_translation = incoming_protocol != upstream_protocol && req_json.is_object();

    let mut ingress_modified = false;
    if req_json.is_object() {
        let before = req_json.clone();
        agent.on_ingress_request(&mut req_json, incoming_protocol);
        ingress_modified = req_json != before;
    }

    let req_is_stream = req_json
        .get("stream")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let default_max_out = if route.model_spec.max_output_tokens_k > 0 {
        Some(route.model_spec.max_output_tokens_k as i64 * 1000)
    } else {
        None
    };

    // 5. Prepare upstream body:
    //    - Same protocol: lossless Fast-Path passthrough with minimal patching.
    //    - Cross protocol: IncomingCodec -> CanonicalRequest IR -> UpstreamCodec.
    let mut out_body: Value = if needs_translation {
        match incoming_codec.decode_request(&req_json) {
            Ok(mut canonical) => {
                if !model_id.is_empty() {
                    canonical.model = model_id.clone();
                }
                if canonical.max_output_tokens.is_none() {
                    canonical.max_output_tokens = default_max_out;
                }
                match upstream_codec.encode_request(&canonical) {
                    Ok(encoded) => {
                        upstream_suffix = upstream_codec.default_path().to_string();
                        encoded
                    }
                    Err(e) => {
                        let err = incoming_codec.encode_error(e.status, &e.message);
                        write_simple(
                            &mut socket,
                            e.status,
                            &serde_json::to_vec(&err).unwrap_or_default(),
                            "application/json",
                        )
                        .await;
                        return;
                    }
                }
            }
            Err(e) => {
                let err = incoming_codec.encode_error(e.status, &e.message);
                write_simple(
                    &mut socket,
                    e.status,
                    &serde_json::to_vec(&err).unwrap_or_default(),
                    "application/json",
                )
                .await;
                return;
            }
        }
    } else if req_json.is_object()
        && (incoming_codec.patch_passthrough_request(&mut req_json, &model_id, default_max_out)
            || ingress_modified)
    {
        req_json.clone()
    } else {
        serde_json::from_slice(&req.body).unwrap_or(Value::Null)
    };
    // 5b. Images referenced by URL (OpenAI `image_url`, Anthropic `source`)
    //     cannot reach many upstreams: self-hosted model servers have no route to arbitrary
    //     hosts and Google Files URIs need API-key auth. The upstream then silently answers
    //     "I don't see any image", so inline the bytes here. Unresolved references are logged,
    //     never dropped quietly.
    let img_report =
        remote_image::hydrate_request_images(&http_client, &mut out_body, Some(&sub.api_key)).await;
    if out_body.is_object() {
        let mut empty = vec![];
        remote_image::find_empty_image_parts(&out_body, &mut empty);
        if !empty.is_empty() {
            crate::logger::warn(
                "providerdock.gateway",
                &format!(
                    "Request carries image parts with no payload: {}",
                    empty.join("; ")
                ),
            );
        }
    }
    if img_report.inlined > 0 {
        crate::logger::info(
            "providerdock.gateway",
            &format!(
                "Inlined {} remote image(s) as base64 before forwarding",
                img_report.inlined
            ),
        );
    }
    for why in &img_report.unresolved {
        crate::logger::warn(
            "providerdock.gateway",
            &format!("Could not inline remote image: {why}"),
        );
    }
    // Serialize once for dispatch. If the body never parsed as JSON, forward the original bytes
    // rather than a lossy re-serialization.
    let out_body_bytes = if out_body.is_null() {
        req.body.clone()
    } else {
        serde_json::to_vec(&out_body).unwrap_or_else(|_| req.body.clone())
    };

    // Per-request "thinking effort in/out" line — one reason beyond the usual Forwarding line: a
    // conversion can silently lose the effort (Anthropic only takes `thinking.budget_tokens`).
    effort_log::log_effort_round(
        &effort_log::read_incoming(&req_json),
        &effort_log::read_outgoing(&out_body),
    );

    // 7. Build and dispatch upstream HTTP request via Provider.
    let upstream_req = provider.build_upstream_request(&UpstreamBuildCtx {
        sub: &sub,
        client_headers: &req.headers,
        session_id: &session_seed,
        upstream_path: &upstream_suffix,
        body: &out_body_bytes,
        upstream_protocol,
    });

    let redirect_note = if route.session_redirected {
        format!(
            " sessionRedirected={}->{}",
            route.original_model, model_id
        )
    } else {
        String::new()
    };
    crate::logger::info(
        "providerdock.gateway",
        &format!(
            "Forwarding: {} {} agent={} sub={} model={}->{} stream={} mode={}->{:?} upstream={}{}",
            req.method,
            req.path,
            agent_id,
            sub.name,
            incoming_model,
            model_id,
            req_is_stream,
            if needs_translation {
                format!("{:?}", incoming_protocol)
            } else {
                "passthrough".into()
            },
            upstream_protocol,
            upstream_req.url,
            redirect_note
        ),
    );

    let mut builder = if upstream_req.post {
        http_client
            .post(&upstream_req.url)
            .body(upstream_req.body.clone())
    } else {
        http_client.get(&upstream_req.url)
    };
    for (k, v) in &upstream_req.headers {
        builder = builder.header(k, v);
    }

    let start = Instant::now();
    let resp = match builder.send().await {
        Ok(r) => r,
        Err(e) => {
            crate::logger::warn("providerdock.gateway", &format!("Upstream request failed: {}", e));
            let err = incoming_codec.encode_error(502, &format!("upstream request failed: {}", e));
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

    let ct_lower = content_type.to_lowercase();
    let is_sse_content_type =
        ct_lower.contains("event-stream") || ct_lower.contains("text/stream");
    let is_json_content_type = ct_lower.contains("application/json");
    let looks_stream = if is_json_content_type && !is_sse_content_type {
        false
    } else {
        req_is_stream || is_sse_content_type
    };

    // 8a. Cross-protocol streaming: UpstreamCodec::StreamDecoder -> CanonicalStreamEvent -> IncomingCodec::StreamEncoder
    if needs_translation && !is_http_error && looks_stream {
        let mut headers_sent = false;
        let mut raw_acc = Vec::new();
        let mut sse_parser = SseParser::default();
        let mut decoder = upstream_codec.create_stream_decoder(&model_id);
        let mut encoder = incoming_codec.create_stream_encoder(&model_id);
        let mut stream = resp.bytes_stream();
        let mut ttft_ms: i64 = -1;
        let mut chunk_count: usize = 0;
        let mut captured_usage = Usage::default();
        let mut client_disconnected = false;
        let mut stream_err: Option<String> = None;

        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(c) => c,
                Err(e) => {
                    stream_err = Some(format!("upstream stream interrupted: {}", e));
                    break;
                }
            };
            if ttft_ms < 0 {
                ttft_ms = start.elapsed().as_millis() as i64;
            }
            chunk_count += 1;
            raw_acc.extend_from_slice(&chunk);
            if !headers_sent {
                headers_sent = true;
                write_chunked_head(&mut socket, status, "text/event-stream").await;
            }
            for (ev_name, data) in sse_parser.push_bytes(&chunk) {
                for canonical_ev in decoder.push_sse_event(ev_name.as_deref(), &data) {
                    capture_stream_usage(&canonical_ev, &mut captured_usage);
                    for frame in encoder.encode_event(&canonical_ev) {
                        if !write_chunk(&mut socket, &frame).await {
                            client_disconnected = true;
                            break;
                        }
                    }
                    if client_disconnected {
                        break;
                    }
                }
                if client_disconnected {
                    break;
                }
            }
            if client_disconnected {
                break;
            }
            if socket.flush().await.is_err() {
                client_disconnected = true;
                break;
            }
        }

        if !client_disconnected {
            if let Some(ref err_msg) = stream_err {
                if !headers_sent {
                    let err_body = incoming_codec.encode_error(502, err_msg);
                    write_simple(
                        &mut socket,
                        502,
                        &serde_json::to_vec(&err_body).unwrap_or_default(),
                        "application/json",
                    )
                    .await;
                } else {
                    for frame in encoder.encode_event(&CanonicalStreamEvent::Error {
                        message: err_msg.clone(),
                    }) {
                        let _ = write_chunk(&mut socket, &frame).await;
                    }
                    // Close socket abruptly without clean 0-chunk so client detects truncation.
                    let _ = socket.shutdown().await;
                }
            } else {
                if !headers_sent {
                    write_chunked_head(&mut socket, status, "text/event-stream").await;
                }
                for (ev_name, data) in sse_parser.flush() {
                    for canonical_ev in decoder.push_sse_event(ev_name.as_deref(), &data) {
                        capture_stream_usage(&canonical_ev, &mut captured_usage);
                        for frame in encoder.encode_event(&canonical_ev) {
                            let _ = write_chunk(&mut socket, &frame).await;
                        }
                    }
                }
                for canonical_ev in decoder.finish() {
                    capture_stream_usage(&canonical_ev, &mut captured_usage);
                    for frame in encoder.encode_event(&canonical_ev) {
                        let _ = write_chunk(&mut socket, &frame).await;
                    }
                }
                for frame in encoder.finish() {
                    let _ = write_chunk(&mut socket, &frame).await;
                }
                finish_chunked(&mut socket).await;
            }
        }

        let vendor_extractor = |u: &Value| provider.extract_vendor_cost(u);
        let fallback_usage = protocol::extract_usage_with_vendor(&raw_acc, Some(&vendor_extractor));
        captured_usage.merge_usage(&fallback_usage);
        let (log_status, log_is_err, log_err_body) = match stream_err {
            Some(msg) => (502u16, true, msg),
            None => (status, false, String::new()),
        };
        record_usage(
            &app,
            &models_dev,
            &route,
            &model_id,
            &incoming_model,
            captured_usage,
            log_status,
            log_is_err,
            start,
            ttft_ms,
            true,
            chunk_count,
            log_err_body,
        );
        return;
    }

    // 8b. Same-protocol streaming passthrough (zero loss, zero re-encoding)
    if looks_stream && !is_http_error {
        let resp_ct = if is_sse_content_type {
            "text/event-stream"
        } else {
            "application/json"
        };
        write_chunked_head(&mut socket, status, resp_ct).await;
        let mut stream = resp.bytes_stream();
        let mut acc = Vec::new();
        let mut ttft_ms: i64 = -1;
        let mut chunk_count: usize = 0;
        let mut client_disconnected = false;
        let mut stream_err: Option<String> = None;
        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(c) => c,
                Err(e) => {
                    stream_err = Some(format!("upstream stream interrupted: {}", e));
                    break;
                }
            };
            if ttft_ms < 0 {
                ttft_ms = start.elapsed().as_millis() as i64;
            }
            chunk_count += 1;
            acc.extend_from_slice(&chunk);
            if !write_chunk(&mut socket, &chunk).await || socket.flush().await.is_err() {
                client_disconnected = true;
                break;
            }
        }
        if !client_disconnected {
            if stream_err.is_some() {
                // Close abruptly without terminal 0-chunk so client detects premature EOF.
                let _ = socket.shutdown().await;
            } else {
                finish_chunked(&mut socket).await;
            }
        }

        let vendor_extractor = |u: &Value| provider.extract_vendor_cost(u);
        let usage = protocol::extract_usage_with_vendor(&acc, Some(&vendor_extractor));
        let (log_status, log_is_err, log_err_body) = match stream_err {
            Some(msg) => (502u16, true, msg),
            None => (status, false, String::new()),
        };
        record_usage(
            &app,
            &models_dev,
            &route,
            &model_id,
            &incoming_model,
            usage,
            log_status,
            log_is_err,
            start,
            ttft_ms,
            true,
            chunk_count,
            log_err_body,
        );
        return;
    }

    // 8c. Non-streaming (and HTTP error) handling
    let bytes = resp.bytes().await.unwrap_or_default();
    let vendor_extractor = |u: &Value| provider.extract_vendor_cost(u);
    let mut usage = protocol::extract_usage_with_vendor(&bytes, Some(&vendor_extractor));

    let final_body = if needs_translation && !is_http_error {
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(v) => match upstream_codec.decode_response(&v) {
                Ok(mut canonical) => {
                    if !model_id.is_empty() {
                        canonical.model = model_id.clone();
                    }
                    usage.merge_usage(&canonical.usage);
                    match incoming_codec.encode_response(&canonical) {
                        Ok(encoded) => serde_json::to_vec(&encoded).unwrap_or_default(),
                        Err(e) => {
                            serde_json::to_vec(&incoming_codec.encode_error(e.status, &e.message))
                                .unwrap_or_default()
                        }
                    }
                }
                Err(_) => bytes.to_vec(),
            },
            Err(_) => bytes.to_vec(),
        }
    } else {
        bytes.to_vec()
    };

    write_simple(&mut socket, status, &final_body, "application/json").await;

    let total_ms = start.elapsed().as_millis() as i64;
    let error_body = if is_http_error {
        format_error_body(&bytes)
    } else {
        String::new()
    };
    record_usage(
        &app,
        &models_dev,
        &route,
        &model_id,
        &incoming_model,
        usage,
        status,
        is_http_error,
        start,
        total_ms,
        false,
        0,
        error_body,
    );
}

fn capture_stream_usage(ev: &CanonicalStreamEvent, acc: &mut Usage) {
    match ev {
        CanonicalStreamEvent::UsageUpdate(u) => acc.merge_usage(u),
        CanonicalStreamEvent::MessageEnd { usage: Some(u), .. } => acc.merge_usage(u),
        _ => {}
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

fn format_error_body(raw: &[u8]) -> String {
    let trimmed = String::from_utf8_lossy(raw).trim().to_string();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(v) = serde_json::from_str::<Value>(&trimmed) {
        return serde_json::to_string_pretty(&v).unwrap_or(trimmed);
    }
    if trimmed.len() > 16384 {
        let mut end = 16384;
        while end > 0 && !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        return format!("{}\n... [truncated]", &trimmed[..end]);
    }
    trimmed
}

/// Compute output tokens/sec.
///
/// For streaming responses, subtract TTFT only when multiple chunks arrived and
/// the post-TTFT window is at least 100ms; otherwise the stream was likely buffered
/// upstream or delivered in a single burst, so fall back to `total_ms`.
fn compute_tps(
    output_tokens: i64,
    total_ms: i64,
    ttft_ms: i64,
    is_stream: bool,
    chunk_count: usize,
) -> Option<i64> {
    if output_tokens <= 0 {
        return Some(0);
    }
    let total_ms = total_ms.max(1);
    let effective_ms = if is_stream && chunk_count > 1 && ttft_ms >= 0 && total_ms > ttft_ms {
        let gen_ms = total_ms - ttft_ms;
        if gen_ms >= 100 {
            gen_ms
        } else {
            total_ms
        }
    } else {
        total_ms
    };
    if effective_ms < 50 && output_tokens > 50 {
        return None;
    }
    let gen_sec = (effective_ms as f64 / 1000.0).max(0.05);
    Some((output_tokens as f64 / gen_sec).round() as i64)
}

#[allow(clippy::too_many_arguments)]
fn record_usage(
    app: &AppState,
    models_dev: &Arc<ModelsDev>,
    route: &RouteResolution,
    model_id: &str,
    incoming_model: &str,
    usage: Usage,
    status: u16,
    is_http_error: bool,
    start: Instant,
    ttft_ms: i64,
    is_stream: bool,
    chunk_count: usize,
    error_body: String,
) {
    let total_ms = (start.elapsed().as_millis() as i64).max(1);
    let ttft = if ttft_ms >= 0 { ttft_ms } else { total_ms };
    let tps = compute_tps(usage.output_tokens, total_ms, ttft_ms, is_stream, chunk_count);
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
        if models_dev.cached_count() > 0 && models_dev.is_stale() {
            let md = models_dev.clone();
            tokio::spawn(async move {
                let _ = md.ensure_fresh().await;
            });
        }
        let sub_prov = route.sub.as_ref().map(|s| s.provider_id.as_str()).unwrap_or("");
        let looked = if !sub_prov.is_empty() {
            models_dev
                .lookup_for_provider(sub_prov, model_id)
                .map(|(_, m)| m)
                .or_else(|| {
                    if incoming_model.is_empty() {
                        None
                    } else {
                        models_dev.lookup_for_provider(sub_prov, incoming_model).map(|(_, m)| m)
                    }
                })
        } else {
            models_dev.lookup(model_id).or_else(|| {
                if incoming_model.is_empty() {
                    None
                } else {
                    models_dev.lookup(incoming_model)
                }
            })
        };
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

    // Context accounting: the advertised window against what this call cost, so a long session's
    // growth is visible per request instead of only when the chat itself compacts.
    if let Some(report) =
        effort_log::context_report(usage.input_tokens, usage.output_tokens, route.model_spec.context_limit_k)
    {
        crate::logger::info("providerdock.gateway", &format!("Context: {}", report));
    }

    if usage.input_tokens > 0 || usage.output_tokens > 0 || !model_id.is_empty() || is_http_error {
        let now = chrono::Local::now();
        let sub_name = route
            .sub
            .as_ref()
            .map(|s| s.name.clone())
            .unwrap_or_default();
        let speed = if is_http_error {
            "—".to_string()
        } else if let Some(tps) = tps {
            format!("≈{} tok/s", tps)
        } else {
            "—".to_string()
        };
        let entry = json!({
            "date": now.format("%Y-%m-%d").to_string(),
            "time": now.format("%H:%M:%S").to_string(),
            "tsMs": now.timestamp_millis(),
            "source": "gateway",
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
        "providerdock.gateway",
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

#[cfg(test)]
mod tests {
    use super::compute_tps;

    #[test]
    fn normal_streaming_subtracts_ttft() {
        // 5.2s total, 1.2s TTFT => 4.0s generation => 200 / 4.0 = 50 tok/s
        assert_eq!(compute_tps(200, 5200, 1200, true, 40), Some(50));
    }

    #[test]
    fn single_chunk_streaming_falls_back_to_total_ms() {
        // Upstream buffered whole SSE into 1 chunk: 8.0s total, 7.995s TTFT => use 8.0s => 150 tok/s
        assert_eq!(compute_tps(1200, 8000, 7995, true, 1), Some(150));
    }

    #[test]
    fn burst_multi_chunk_streaming_falls_back_to_total_ms() {
        // Multiple chunks flushed within 10ms after 8s wait => use 8.0s => 150 tok/s
        assert_eq!(compute_tps(1200, 8000, 7990, true, 3), Some(150));
    }

    #[test]
    fn non_streaming_uses_total_ms() {
        assert_eq!(compute_tps(400, 4000, 4000, false, 0), Some(100));
    }

    #[test]
    fn instant_cached_response_returns_none() {
        assert_eq!(compute_tps(1500, 10, 10, false, 0), None);
    }

    #[test]
    fn zero_output_tokens_returns_zero() {
        assert_eq!(compute_tps(0, 1000, 500, true, 1), Some(0));
    }
}
