//! Response relay: cross-protocol streaming, same-protocol passthrough, and
//! buffered (non-streaming) responses.

use crate::gateway::http::{finish_chunked, write_chunk, write_chunked_head, write_simple};
use crate::gateway::router::RouteResolution;
use crate::modelsdev::ModelsDev;
use crate::protocol::ir::{merge_usage_value, CanonicalStreamEvent};
use crate::protocol::{codec_for, extract_usage_with_vendor, SseParser, Usage};
use crate::gateway::GatewayHost;
use crate::providers::Provider;
use futures_util::StreamExt;
use serde_json::Value;
use std::sync::Arc;
use std::time::Instant;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

pub(super) struct Relay<'a> {
    pub app: &'a dyn GatewayHost,
    pub models_dev: &'a Arc<ModelsDev>,
    pub route: &'a RouteResolution,
    pub model_id: &'a str,
    pub incoming_model: &'a str,
    pub session_id: &'a str,
    pub thinking_effort: &'a str,
    pub provider: &'a dyn Provider,
    pub incoming_protocol: crate::model::WireProtocol,
    pub upstream_protocol: crate::model::WireProtocol,
    pub needs_translation: bool,
    pub status: u16,
    pub start: Instant,
    pub request_body: &'a [u8],
}

const MAX_USAGE_TAIL_BYTES: usize = 256 * 1024;
const MAX_BUFFERED_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

fn append_capped_tail(buf: &mut Vec<u8>, chunk: &[u8]) {
    if chunk.len() >= MAX_USAGE_TAIL_BYTES {
        buf.clear();
        buf.extend_from_slice(&chunk[chunk.len() - MAX_USAGE_TAIL_BYTES..]);
        return;
    }
    let overflow = buf
        .len()
        .saturating_add(chunk.len())
        .saturating_sub(MAX_USAGE_TAIL_BYTES);
    if overflow > 0 {
        buf.drain(0..overflow);
    }
    buf.extend_from_slice(chunk);
}

async fn read_response_bytes_bounded(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(format!("upstream response exceeds {max_bytes} byte limit"));
        }
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("upstream response read failed: {}", e.without_url()))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("upstream response exceeds {max_bytes} byte limit"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

impl Relay<'_> {
    /// Cross-protocol streaming: UpstreamCodec::StreamDecoder -> CanonicalStreamEvent
    /// -> IncomingCodec::StreamEncoder.
    pub(super) async fn translated_stream(&self, socket: &mut TcpStream, resp: reqwest::Response) {
        let incoming_codec = codec_for(self.incoming_protocol);
        let upstream_codec = codec_for(self.upstream_protocol);
        let status = self.status;

        let mut headers_sent = false;
        let mut raw_acc = Vec::new();
        let mut sse_parser = SseParser::default();
        let mut decoder = upstream_codec.create_stream_decoder(self.model_id);
        let mut encoder = incoming_codec.create_stream_encoder(self.model_id);
        let mut stream = resp.bytes_stream();
        let mut ttft_ms: i64 = -1;
        let mut first_content_ms: i64 = -1;
        let mut chunk_count: usize = 0;
        let mut content_event_count: usize = 0;
        let mut has_reasoning_stream = false;
        let mut captured_usage = Usage::default();
        let mut stream_estimated_tokens: f64 = 0.0;
        let mut last_token_at = self.start;
        let mut client_disconnected = false;
        let mut stream_err: Option<String> = None;

        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(c) => c,
                Err(e) => {
                    stream_err = Some(format!("upstream stream interrupted: {}", e.without_url()));
                    break;
                }
            };
            if ttft_ms < 0 {
                ttft_ms = self.start.elapsed().as_millis() as i64;
            }
            chunk_count += 1;
            append_capped_tail(&mut raw_acc, &chunk);
            if !headers_sent {
                headers_sent = true;
                write_chunked_head(socket, status, "text/event-stream").await;
            }
            for (ev_name, data) in sse_parser.push_bytes(&chunk) {
                for canonical_ev in decoder.push_sse_event(ev_name.as_deref(), &data) {
                    let delta_text = match &canonical_ev {
                        CanonicalStreamEvent::ThinkingDelta { text, .. } if !text.is_empty() => {
                            has_reasoning_stream = true;
                            content_event_count += 1;
                            if first_content_ms < 0 {
                                first_content_ms = self.start.elapsed().as_millis() as i64;
                            }
                            Some(text.as_str())
                        }
                        CanonicalStreamEvent::TextDelta { text, .. } if !text.is_empty() => {
                            content_event_count += 1;
                            if first_content_ms < 0 {
                                first_content_ms = self.start.elapsed().as_millis() as i64;
                            }
                            Some(text.as_str())
                        }
                        CanonicalStreamEvent::ToolCallArgsDelta { partial_json, .. }
                            if !partial_json.is_empty() =>
                        {
                            content_event_count += 1;
                            if first_content_ms < 0 {
                                first_content_ms = self.start.elapsed().as_millis() as i64;
                            }
                            Some(partial_json.as_str())
                        }
                        _ => None,
                    };
                    if let Some(s) = delta_text {
                        crate::window::record_live_taskbar_tokens(
                            crate::window::estimate_stream_tokens(s),
                        );
                        let est = crate::token_speed::estimate_text_tokens(s);
                        if est > 0.0 {
                            let now = Instant::now();
                            let gap = now.saturating_duration_since(last_token_at);
                            last_token_at = now;
                            stream_estimated_tokens += est;
                            self.app.record_stream_tokens(est, gap);
                        }
                    }
                    capture_stream_usage(&canonical_ev, &mut captured_usage);
                    for frame in encoder.encode_event(&canonical_ev) {
                        if !write_chunk(socket, &frame).await {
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
                        socket,
                        502,
                        &serde_json::to_vec(&err_body).unwrap_or_default(),
                        "application/json",
                    )
                    .await;
                } else {
                    for frame in encoder.encode_event(&CanonicalStreamEvent::Error {
                        message: err_msg.clone(),
                    }) {
                        let _ = write_chunk(socket, &frame).await;
                    }
                    // Close socket abruptly without clean 0-chunk so client detects truncation.
                    let _ = socket.shutdown().await;
                }
            } else {
                if !headers_sent {
                    write_chunked_head(socket, status, "text/event-stream").await;
                }
                for (ev_name, data) in sse_parser.flush() {
                    for canonical_ev in decoder.push_sse_event(ev_name.as_deref(), &data) {
                        record_canonical_delta_tokens(
                            self.app,
                            &canonical_ev,
                            &mut last_token_at,
                            &mut stream_estimated_tokens,
                        );
                        capture_stream_usage(&canonical_ev, &mut captured_usage);
                        for frame in encoder.encode_event(&canonical_ev) {
                            let _ = write_chunk(socket, &frame).await;
                        }
                    }
                }
                for canonical_ev in decoder.finish() {
                    record_canonical_delta_tokens(
                        self.app,
                        &canonical_ev,
                        &mut last_token_at,
                        &mut stream_estimated_tokens,
                    );
                    capture_stream_usage(&canonical_ev, &mut captured_usage);
                    for frame in encoder.encode_event(&canonical_ev) {
                        let _ = write_chunk(socket, &frame).await;
                    }
                }
                for frame in encoder.finish() {
                    let _ = write_chunk(socket, &frame).await;
                }
                finish_chunked(socket).await;
            }
        }

        let vendor_extractor = |u: &Value| self.provider.extract_vendor_cost(u);
        let fallback_usage = extract_usage_with_vendor(&raw_acc, Some(&vendor_extractor));
        captured_usage.merge_usage(&fallback_usage);
        let (log_status, log_is_err, log_err_body) = match stream_err {
            Some(msg) => (502u16, true, msg),
            None => (status, false, String::new()),
        };
        let effective_ttft = if first_content_ms >= 0 {
            first_content_ms
        } else {
            ttft_ms
        };
        let effective_chunks = if content_event_count > 0 {
            content_event_count
        } else {
            chunk_count
        };
        super::usage::record_usage(
            self.app,
            self.models_dev,
            self.route,
            self.model_id,
            self.incoming_model,
            self.session_id,
            self.thinking_effort,
            captured_usage,
            log_status,
            log_is_err,
            self.start,
            effective_ttft,
            true,
            effective_chunks,
            has_reasoning_stream,
            stream_estimated_tokens > 0.0,
            log_err_body,
            if log_is_err {
                super::usage::format_body(self.request_body)
            } else {
                String::new()
            },
        );
    }

    /// Same-protocol streaming passthrough (zero loss, zero re-encoding).
    pub(super) async fn passthrough_stream(&self, socket: &mut TcpStream, resp: reqwest::Response) {
        let status = self.status;
        let is_sse_content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .map(|v| {
                let lower = v.to_lowercase();
                lower.contains("event-stream") || lower.contains("text/stream")
            })
            .unwrap_or(false);
        let resp_ct = if is_sse_content_type {
            "text/event-stream"
        } else {
            "application/json"
        };
        write_chunked_head(socket, status, resp_ct).await;
        let mut stream = resp.bytes_stream();
        let mut acc = Vec::new();
        let mut sse_parser = SseParser::default();
        let mut ttft_ms: i64 = -1;
        let mut first_content_ms: i64 = -1;
        let mut chunk_count: usize = 0;
        let mut has_reasoning_stream = false;
        let mut client_disconnected = false;
        let mut stream_err: Option<String> = None;
        let vendor_extractor = |u: &Value| self.provider.extract_vendor_cost(u);
        // Accumulate usage per SSE event as it arrives. Re-parsing only the tail
        // at the end would lose input/cache usage carried in early events
        // (e.g. Anthropic `message_start`) once a long stream exceeds the tail cap.
        let mut usage_acc = Usage::default();
        let mut stream_estimated_tokens: f64 = 0.0;
        let mut last_token_at = self.start;
        while let Some(chunk) = stream.next().await {
            let chunk = match chunk {
                Ok(c) => c,
                Err(e) => {
                    stream_err = Some(format!("upstream stream interrupted: {}", e.without_url()));
                    break;
                }
            };
            let now_ms = self.start.elapsed().as_millis() as i64;
            if ttft_ms < 0 {
                ttft_ms = now_ms;
            }
            for (_ev, data) in sse_parser.push_bytes(&chunk) {
                let trimmed = data.trim();
                if !trimmed.is_empty() && trimmed != "[DONE]" {
                    if let Ok(obj) = serde_json::from_str::<Value>(trimmed) {
                        merge_usage_value(&mut usage_acc, &obj, Some(&vendor_extractor));
                        let est = crate::token_speed::estimate_sse_json_tokens(&obj);
                        if est > 0.0 {
                            crate::window::record_live_taskbar_tokens(est);
                            let now = Instant::now();
                            let gap = now.saturating_duration_since(last_token_at);
                            last_token_at = now;
                            stream_estimated_tokens += est;
                            self.app.record_stream_tokens(est, gap);
                        }
                    }
                }
                if !has_reasoning_stream && chunk_has_reasoning_delta(&data) {
                    has_reasoning_stream = true;
                }
                if first_content_ms < 0 && chunk_has_content_delta(&data) {
                    first_content_ms = now_ms;
                }
            }
            chunk_count += 1;
            append_capped_tail(&mut acc, &chunk);
            if !write_chunk(socket, &chunk).await || socket.flush().await.is_err() {
                client_disconnected = true;
                break;
            }
        }
        for (_ev, data) in sse_parser.flush() {
            let trimmed = data.trim();
            if !trimmed.is_empty() && trimmed != "[DONE]" {
                if let Ok(obj) = serde_json::from_str::<Value>(trimmed) {
                    merge_usage_value(&mut usage_acc, &obj, Some(&vendor_extractor));
                    let est = crate::token_speed::estimate_sse_json_tokens(&obj);
                    if est > 0.0 {
                        crate::window::record_live_taskbar_tokens(est);
                        let now = Instant::now();
                        let gap = now.saturating_duration_since(last_token_at);
                        last_token_at = now;
                        stream_estimated_tokens += est;
                        self.app.record_stream_tokens(est, gap);
                    }
                }
            }
            if !has_reasoning_stream && chunk_has_reasoning_delta(&data) {
                has_reasoning_stream = true;
            }
            if first_content_ms < 0 && chunk_has_content_delta(&data) {
                first_content_ms = self.start.elapsed().as_millis() as i64;
            }
        }
        if !client_disconnected {
            if stream_err.is_some() {
                // Close abruptly without terminal 0-chunk so client detects premature EOF.
                let _ = socket.shutdown().await;
            } else {
                finish_chunked(socket).await;
            }
        }

        // Tail fallback covers non-SSE JSON bodies that were streamed as one chunk.
        let tail_usage = extract_usage_with_vendor(&acc, Some(&vendor_extractor));
        usage_acc.merge_usage(&tail_usage);
        let usage = usage_acc;
        let (log_status, log_is_err, log_err_body) = match stream_err {
            Some(msg) => (502u16, true, msg),
            None => (status, false, String::new()),
        };
        let effective_ttft = if first_content_ms >= 0 {
            first_content_ms
        } else {
            ttft_ms
        };
        super::usage::record_usage(
            self.app,
            self.models_dev,
            self.route,
            self.model_id,
            self.incoming_model,
            self.session_id,
            self.thinking_effort,
            usage,
            log_status,
            log_is_err,
            self.start,
            effective_ttft,
            true,
            chunk_count,
            has_reasoning_stream,
            stream_estimated_tokens > 0.0,
            log_err_body,
            if log_is_err {
                super::usage::format_body(self.request_body)
            } else {
                String::new()
            },
        );
    }

    /// Non-streaming (and HTTP error) responses.
    pub(super) async fn buffered(&self, socket: &mut TcpStream, resp: reqwest::Response) {
        let status = self.status;
        let mut out_status = status;
        let mut is_http_error = status >= 400;
        let bytes = match read_response_bytes_bounded(resp, MAX_BUFFERED_RESPONSE_BYTES).await {
            Ok(b) => b,
            Err(err_msg) => {
                let incoming_codec = codec_for(self.incoming_protocol);
                let body = serde_json::to_vec(&incoming_codec.encode_error(502, &err_msg))
                    .unwrap_or_default();
                write_simple(socket, 502, &body, "application/json").await;
                let total_ms = self.start.elapsed().as_millis() as i64;
                super::usage::record_usage(
                    self.app,
                    self.models_dev,
                    self.route,
                    self.model_id,
                    self.incoming_model,
                    self.session_id,
                    self.thinking_effort,
                    Usage::default(),
                    502,
                    true,
                    self.start,
                    total_ms,
                    false,
                    0,
                    false,
                    false,
                    err_msg,
                    super::usage::format_body(self.request_body),
                );
                return;
            }
        };
        let vendor_extractor = |u: &Value| self.provider.extract_vendor_cost(u);
        let mut usage = extract_usage_with_vendor(&bytes, Some(&vendor_extractor));

        let final_body = if self.needs_translation && is_http_error {
            // Cross-protocol clients expect errors in their own wire format.
            let incoming_codec = codec_for(self.incoming_protocol);
            let msg = extract_upstream_error_message(&bytes)
                .unwrap_or_else(|| format!("upstream returned HTTP {}", out_status));
            serde_json::to_vec(&incoming_codec.encode_error(out_status, &msg)).unwrap_or_default()
        } else if self.needs_translation {
            let incoming_codec = codec_for(self.incoming_protocol);
            let upstream_codec = codec_for(self.upstream_protocol);
            match serde_json::from_slice::<Value>(&bytes) {
                Ok(v) => match upstream_codec.decode_response(&v) {
                    Ok(mut canonical) => {
                        if !self.model_id.is_empty() {
                            canonical.model = self.model_id.to_string();
                        }
                        usage.merge_usage(&canonical.usage);
                        match incoming_codec.encode_response(&canonical) {
                            Ok(encoded) => serde_json::to_vec(&encoded).unwrap_or_default(),
                            Err(e) => {
                                out_status = e.status;
                                is_http_error = true;
                                serde_json::to_vec(
                                    &incoming_codec.encode_error(e.status, &e.message),
                                )
                                .unwrap_or_default()
                            }
                        }
                    }
                    Err(e) => {
                        out_status = 502;
                        is_http_error = true;
                        serde_json::to_vec(&incoming_codec.encode_error(
                            502,
                            &format!("upstream response could not be translated: {}", e.message),
                        ))
                        .unwrap_or_default()
                    }
                },
                Err(_) => {
                    out_status = 502;
                    is_http_error = true;
                    serde_json::to_vec(&incoming_codec.encode_error(
                        502,
                        "upstream response is not valid JSON",
                    ))
                    .unwrap_or_default()
                }
            }
        } else {
            bytes.to_vec()
        };

        write_simple(socket, out_status, &final_body, "application/json").await;

        let total_ms = self.start.elapsed().as_millis() as i64;
        let error_body = if is_http_error {
            if status >= 400 {
                super::usage::format_body(&bytes)
            } else {
                super::usage::format_body(&final_body)
            }
        } else {
            String::new()
        };
        let request_body = if is_http_error {
            super::usage::format_body(self.request_body)
        } else {
            String::new()
        };
        super::usage::record_usage(
            self.app,
            self.models_dev,
            self.route,
            self.model_id,
            self.incoming_model,
            self.session_id,
            self.thinking_effort,
            usage,
            out_status,
            is_http_error,
            self.start,
            total_ms,
            false,
            0,
            false,
            false,
            error_body,
            request_body,
        );
    }
}

/// Best-effort extraction of an error message from an upstream error body
/// (OpenAI `{"error":{"message":...}}`, Anthropic `{"type":"error","error":{...}}`,
/// plain `{"message":...}` or `{"error":"..."}`).
fn extract_upstream_error_message(bytes: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    if let Some(err) = value.get("error") {
        if let Some(message) = err.get("message").and_then(|m| m.as_str()) {
            return Some(message.to_string());
        }
        if let Some(message) = err.as_str() {
            return Some(message.to_string());
        }
    }
    value
        .get("message")
        .and_then(|m| m.as_str())
        .map(str::to_string)
}

fn chunk_has_reasoning_delta(text: &str) -> bool {
    text.contains("\"thinking_delta\"")
        || text.contains("reasoning_summary_text.delta")
        || text.contains("reasoning_text.delta")
        || (text.contains("\"reasoning_content\"")
            && !text.contains("\"reasoning_content\":null")
            && !text.contains("\"reasoning_content\": null")
            && !text.contains("\"reasoning_content\":\"\"")
            && !text.contains("\"reasoning_content\": \"\""))
}

fn chunk_has_content_delta(text: &str) -> bool {
    chunk_has_reasoning_delta(text)
        || text.contains("\"text_delta\"")
        || text.contains("\"input_json_delta\"")
        || text.contains("output_text.delta")
        || text.contains("function_call_arguments.delta")
        || (text.contains("\"delta\"")
            && (text.contains("\"content\"") || text.contains("\"tool_calls\"")))
}

fn record_canonical_delta_tokens(
    app: &dyn GatewayHost,
    ev: &CanonicalStreamEvent,
    last_token_at: &mut Instant,
    stream_estimated_tokens: &mut f64,
) {
    let text = match ev {
        CanonicalStreamEvent::ThinkingDelta { text, .. } if !text.is_empty() => Some(text.as_str()),
        CanonicalStreamEvent::TextDelta { text, .. } if !text.is_empty() => Some(text.as_str()),
        CanonicalStreamEvent::ToolCallArgsDelta { partial_json, .. }
            if !partial_json.is_empty() =>
        {
            Some(partial_json.as_str())
        }
        _ => None,
    };
    if let Some(s) = text {
        let est = crate::token_speed::estimate_text_tokens(s);
        if est > 0.0 {
            let now = Instant::now();
            let gap = now.saturating_duration_since(*last_token_at);
            *last_token_at = now;
            *stream_estimated_tokens += est;
            app.record_stream_tokens(est, gap);
        }
    }
}

fn capture_stream_usage(ev: &CanonicalStreamEvent, acc: &mut Usage) {
    match ev {
        CanonicalStreamEvent::UsageUpdate(u) => acc.merge_usage(u),
        CanonicalStreamEvent::MessageEnd { usage: Some(u), .. } => acc.merge_usage(u),
        _ => {}
    }
}
