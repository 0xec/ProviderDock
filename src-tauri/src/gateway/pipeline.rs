use crate::agents;
use crate::gateway::http::{
    finish_chunked, write_chunk, write_chunked_head, write_simple, ParsedHttpRequest,
};
use crate::gateway::router::{resolve_route, RouteResolution};
use crate::modelsdev::ModelsDev;
use crate::protocol::ir::CanonicalStreamEvent;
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
    let mut req_json: Value = serde_json::from_slice(&req.body).unwrap_or(json!({}));
    let incoming_model = req_json
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    let route = resolve_route(&subs, &plans, agent.as_ref(), &agent_id, &incoming_model);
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

    if req_json.is_object() {
        agent.on_ingress_request(&mut req_json, incoming_protocol);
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
    let out_body: Vec<u8> = if needs_translation {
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
                        serde_json::to_vec(&encoded).unwrap_or_else(|_| req.body.clone())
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
        && incoming_codec.patch_passthrough_request(&mut req_json, &model_id, default_max_out)
    {
        serde_json::to_vec(&req_json).unwrap_or_else(|_| req.body.clone())
    } else {
        req.body.clone()
    };

    // 6. Derive session seed (Agent-aware header extraction + deterministic fallback).
    let session_seed = agent
        .extract_session_id(&req.headers, &req_json)
        .unwrap_or_else(|| {
            let seed = derive_session_seed(&req.body);
            format!("ses_{}", &sha_hex(&format!("{}:{}", agent_id, seed))[..20])
        });

    // 7. Build and dispatch upstream HTTP request via Provider.
    let upstream_req = provider.build_upstream_request(&UpstreamBuildCtx {
        sub: &sub,
        client_headers: &req.headers,
        session_id: &session_seed,
        upstream_path: &upstream_suffix,
        body: &out_body,
        upstream_protocol,
    });

    crate::logger::info(
        "aisub.gateway",
        &format!(
            "Forwarding: {} {} agent={} sub={} model={}->{} stream={} mode={}->{:?} upstream={}",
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
            upstream_req.url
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
            crate::logger::warn("aisub.gateway", &format!("Upstream request failed: {}", e));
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

    let looks_stream = req_is_stream
        || content_type.contains("event-stream")
        || content_type.contains("text/stream");

    // 8a. Cross-protocol streaming: UpstreamCodec::StreamDecoder -> CanonicalStreamEvent -> IncomingCodec::StreamEncoder
    if needs_translation && !is_http_error && looks_stream {
        let mut headers_sent = false;
        let mut raw_acc = Vec::new();
        let mut sse_parser = SseParser::default();
        let mut decoder = upstream_codec.create_stream_decoder(&model_id);
        let mut encoder = incoming_codec.create_stream_encoder(&model_id);
        let mut stream = resp.bytes_stream();
        let mut ttft_ms: i64 = -1;
        let mut captured_usage = Usage::default();

        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(c) => c,
                Err(_) => break,
            };
            if ttft_ms < 0 {
                ttft_ms = start.elapsed().as_millis() as i64;
            }
            raw_acc.extend_from_slice(&chunk);
            if !headers_sent {
                headers_sent = true;
                write_chunked_head(&mut socket, status, "text/event-stream").await;
            }
            for (ev_name, data) in sse_parser.push_bytes(&chunk) {
                for canonical_ev in decoder.push_sse_event(ev_name.as_deref(), &data) {
                    capture_stream_usage(&canonical_ev, &mut captured_usage);
                    for frame in encoder.encode_event(&canonical_ev) {
                        write_chunk(&mut socket, &frame).await;
                    }
                }
            }
            let _ = socket.flush().await;
        }

        if !headers_sent {
            write_chunked_head(&mut socket, status, "text/event-stream").await;
        }
        for (ev_name, data) in sse_parser.flush() {
            for canonical_ev in decoder.push_sse_event(ev_name.as_deref(), &data) {
                capture_stream_usage(&canonical_ev, &mut captured_usage);
                for frame in encoder.encode_event(&canonical_ev) {
                    write_chunk(&mut socket, &frame).await;
                }
            }
        }
        for canonical_ev in decoder.finish() {
            capture_stream_usage(&canonical_ev, &mut captured_usage);
            for frame in encoder.encode_event(&canonical_ev) {
                write_chunk(&mut socket, &frame).await;
            }
        }
        for frame in encoder.finish() {
            write_chunk(&mut socket, &frame).await;
        }
        finish_chunked(&mut socket).await;

        let vendor_extractor = |u: &Value| provider.extract_vendor_cost(u);
        let fallback_usage = protocol::extract_usage_with_vendor(&raw_acc, Some(&vendor_extractor));
        captured_usage.merge_usage(&fallback_usage);
        record_usage(
            &app,
            &models_dev,
            &route,
            &model_id,
            &incoming_model,
            captured_usage,
            status,
            false,
            start,
            ttft_ms,
            true,
            String::new(),
        );
        return;
    }

    // 8b. Same-protocol streaming passthrough (zero loss, zero re-encoding)
    if looks_stream && !is_http_error {
        let resp_ct = if content_type.contains("event-stream") {
            "text/event-stream"
        } else {
            "application/json"
        };
        write_chunked_head(&mut socket, status, resp_ct).await;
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
            write_chunk(&mut socket, &chunk).await;
            let _ = socket.flush().await;
        }
        finish_chunked(&mut socket).await;

        let vendor_extractor = |u: &Value| provider.extract_vendor_cost(u);
        let usage = protocol::extract_usage_with_vendor(&acc, Some(&vendor_extractor));
        record_usage(
            &app,
            &models_dev,
            &route,
            &model_id,
            &incoming_model,
            usage,
            status,
            false,
            start,
            ttft_ms,
            true,
            String::new(),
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
    usage: Usage,
    status: u16,
    is_http_error: bool,
    start: Instant,
    ttft_ms: i64,
    is_stream: bool,
    error_body: String,
) {
    let total_ms = (start.elapsed().as_millis() as i64).max(1);
    let ttft = if ttft_ms >= 0 { ttft_ms } else { total_ms };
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
