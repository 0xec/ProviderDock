//! Bridge transport state machine: Streamable HTTP and Legacy SSE dispatch.

use super::jsonrpc::{
    is_jsonrpc_response, is_valid_jsonrpc_object, jsonrpc_error, response_matches_request,
    InboundMessage, RequestIdKey,
};
use super::registry::{RegisteredRequest, RequestRegistry};
use super::stdout::StdoutWriter;
use super::DEFAULT_MAX_FRAME_BYTES;
use crate::agents::mcp_bridge_config::BridgeRuntimeConfig;
use crate::net_guard::sanitize_reqwest_url;
use crate::ops::mcp_transport::{
    compact_snippet, read_http_bytes_bounded, same_origin, sanitize_reqwest_error, SseBuffer,
    CONNECT_TIMEOUT,
};
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, CONTENT_TYPE};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWrite;
use tokio::sync::{watch, Mutex, RwLock};
use tokio::task::AbortHandle;

#[derive(Clone)]
pub(super) enum TransportState {
    Undecided,
    LegacySsePending,
    StreamableHttp {
        session_id: Option<String>,
        protocol_version: Option<String>,
    },
    LegacySse {
        endpoint_url: reqwest::Url,
        protocol_version: Option<String>,
        sse_alive: Arc<AtomicBool>,
    },
}

enum StreamableOutcome {
    Handled,
    FallbackEligible(String),
}

pub(super) struct BridgeContext<W> {
    pub(super) client: reqwest::Client,
    pub(super) config: BridgeRuntimeConfig,
    pub(super) request_timeout: Duration,
    pub(super) stdout: Arc<StdoutWriter<W>>,
    pub(super) registry: Arc<RequestRegistry>,
    pub(super) state: RwLock<TransportState>,
    pub(super) init_gate: Mutex<()>,
    pub(super) shutdown_tx: watch::Sender<bool>,
    pub(super) background_aborts: Mutex<Vec<AbortHandle>>,
}

impl<W: AsyncWrite + Unpin + Send + 'static> BridgeContext<W> {
    pub(super) async fn abort_background_tasks(&self) {
        let aborts = {
            let mut guard = self.background_aborts.lock().await;
            std::mem::take(&mut *guard)
        };
        for handle in aborts {
            handle.abort();
        }
    }

    pub(super) async fn handle_message(
        self: &Arc<Self>,
        msg: InboundMessage,
        req_handle: Option<RegisteredRequest>,
    ) {
        let fast_state = self.state.read().await.clone();
        match fast_state {
            TransportState::StreamableHttp {
                session_id,
                protocol_version,
            } => {
                let _ = self
                    .dispatch_streamable_http(
                        &msg,
                        req_handle.as_ref(),
                        session_id,
                        protocol_version,
                        false,
                    )
                    .await;
            }
            TransportState::LegacySse {
                endpoint_url,
                protocol_version,
                sse_alive,
            } => {
                self.dispatch_legacy_sse(
                    &msg,
                    req_handle.as_ref(),
                    &endpoint_url,
                    protocol_version,
                    &sse_alive,
                )
                .await;
            }
            TransportState::Undecided | TransportState::LegacySsePending => {
                self.handle_with_init_gate(&msg, req_handle.as_ref()).await;
            }
        }

        if let (Some((key, _)), Some(req)) = (msg.request_id(), req_handle.as_ref()) {
            self.registry.remove_if_matching(key, &req.cancelled).await;
        }
    }

    async fn handle_with_init_gate(
        self: &Arc<Self>,
        msg: &InboundMessage,
        req_handle: Option<&RegisteredRequest>,
    ) {
        let _gate = self.init_gate.lock().await;
        let current = self.state.read().await.clone();
        match current {
            TransportState::StreamableHttp {
                session_id,
                protocol_version,
            } => {
                drop(_gate);
                let _ = self
                    .dispatch_streamable_http(msg, req_handle, session_id, protocol_version, false)
                    .await;
            }
            TransportState::LegacySse {
                endpoint_url,
                protocol_version,
                sse_alive,
            } => {
                drop(_gate);
                self.dispatch_legacy_sse(
                    msg,
                    req_handle,
                    &endpoint_url,
                    protocol_version,
                    &sse_alive,
                )
                .await;
            }
            TransportState::Undecided => {
                let allow_fallback = msg.is_initialize();
                match self
                    .dispatch_streamable_http(msg, req_handle, None, None, allow_fallback)
                    .await
                {
                    StreamableOutcome::Handled => {}
                    StreamableOutcome::FallbackEligible(reason) => {
                        eprintln!(
                            "[mcp-bridge] {} Streamable HTTP 返回 {}，回退到 Legacy SSE",
                            sanitize_reqwest_url(&self.config.url),
                            reason
                        );
                        match self.connect_legacy_sse().await {
                            Ok((endpoint_url, sse_alive)) => {
                                *self.state.write().await = TransportState::LegacySse {
                                    endpoint_url: endpoint_url.clone(),
                                    protocol_version: None,
                                    sse_alive: sse_alive.clone(),
                                };
                                drop(_gate);
                                self.dispatch_legacy_sse(
                                    msg,
                                    req_handle,
                                    &endpoint_url,
                                    None,
                                    &sse_alive,
                                )
                                .await;
                            }
                            Err(sse_err) => {
                                self.emit_request_error(
                                    req_handle,
                                    format!("{} / {}", reason, sse_err),
                                )
                                .await;
                            }
                        }
                    }
                }
            }
            TransportState::LegacySsePending => match self.connect_legacy_sse().await {
                Ok((endpoint_url, sse_alive)) => {
                    *self.state.write().await = TransportState::LegacySse {
                        endpoint_url: endpoint_url.clone(),
                        protocol_version: None,
                        sse_alive: sse_alive.clone(),
                    };
                    drop(_gate);
                    self.dispatch_legacy_sse(msg, req_handle, &endpoint_url, None, &sse_alive)
                        .await;
                }
                Err(sse_err) => {
                    self.emit_request_error(req_handle, sse_err).await;
                }
            },
        }
    }

    async fn emit_request_error(&self, req_handle: Option<&RegisteredRequest>, message: String) {
        let Some(req) = req_handle else {
            return;
        };
        if req.try_claim() {
            let err_val = jsonrpc_error(req.id_value.clone(), -32000, message);
            let _ = self.stdout.write_json(&err_val).await;
        }
    }

    async fn update_streamable_state(
        &self,
        new_session_id: Option<String>,
        new_protocol_version: Option<String>,
    ) {
        let mut guard = self.state.write().await;
        match &mut *guard {
            TransportState::Undecided => {
                *guard = TransportState::StreamableHttp {
                    session_id: new_session_id,
                    protocol_version: new_protocol_version,
                };
            }
            TransportState::StreamableHttp {
                session_id,
                protocol_version,
            } => {
                if let Some(sid) = new_session_id {
                    *session_id = Some(sid);
                }
                if let Some(pv) = new_protocol_version {
                    *protocol_version = Some(pv);
                }
            }
            _ => {}
        }
    }

    async fn update_protocol_version(&self, pv: String) {
        let mut guard = self.state.write().await;
        match &mut *guard {
            TransportState::StreamableHttp {
                protocol_version, ..
            }
            | TransportState::LegacySse {
                protocol_version, ..
            } => {
                *protocol_version = Some(pv);
            }
            TransportState::Undecided => {
                *guard = TransportState::StreamableHttp {
                    session_id: None,
                    protocol_version: Some(pv),
                };
            }
            TransportState::LegacySsePending => {}
        }
    }

    fn build_post_headers(
        &self,
        session_id: Option<&str>,
        protocol_version: Option<&str>,
    ) -> HeaderMap {
        let mut map = self.config.headers.clone();
        map.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        map.insert(
            ACCEPT,
            HeaderValue::from_static("application/json, text/event-stream"),
        );
        if let Some(sid) = session_id {
            if let Ok(val) = HeaderValue::from_str(sid) {
                map.insert("mcp-session-id", val);
            }
        }
        if let Some(pv) = protocol_version {
            if let Ok(val) = HeaderValue::from_str(pv) {
                map.insert("mcp-protocol-version", val);
            }
        }
        map
    }

    async fn dispatch_streamable_http(
        &self,
        msg: &InboundMessage,
        req_handle: Option<&RegisteredRequest>,
        session_id: Option<String>,
        protocol_version: Option<String>,
        allow_fallback: bool,
    ) -> StreamableOutcome {
        let headers = self.build_post_headers(session_id.as_deref(), protocol_version.as_deref());
        let send_fut = self
            .client
            .post(self.config.url.clone())
            .headers(headers)
            .json(msg.raw_value())
            .send();

        let mut shutdown_rx = self.shutdown_tx.subscribe();
        let resp = tokio::select! {
            _ = shutdown_rx.changed() => return StreamableOutcome::Handled,
            res = tokio::time::timeout(self.request_timeout, send_fut) => {
                match res {
                    Ok(Ok(r)) => r,
                    Ok(Err(e)) => {
                        let summary = format!("请求失败: {}", sanitize_reqwest_error(e));
                        eprintln!("[mcp-bridge] {} {}", sanitize_reqwest_url(&self.config.url), summary);
                        self.emit_request_error(req_handle, summary).await;
                        return StreamableOutcome::Handled;
                    }
                    Err(_) => {
                        self.emit_request_error(req_handle, "请求超时".into()).await;
                        return StreamableOutcome::Handled;
                    }
                }
            }
        };

        let status = resp.status();
        let code = status.as_u16();
        let resp_session = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        if allow_fallback && matches!(code, 400 | 404 | 405 | 415 | 501) {
            return StreamableOutcome::FallbackEligible(format!("HTTP {}", code));
        }

        if !status.is_success() {
            let snippet = match tokio::time::timeout(
                Duration::from_secs(5),
                read_http_bytes_bounded(resp, 64 * 1024),
            )
            .await
            {
                Ok(Ok(bytes)) => compact_snippet(&String::from_utf8_lossy(&bytes)),
                _ => String::new(),
            };
            let summary = if snippet.is_empty() {
                format!("服务端返回 HTTP {}", code)
            } else {
                format!("HTTP {}: {}", code, snippet)
            };
            eprintln!(
                "[mcp-bridge] {} {}",
                sanitize_reqwest_url(&self.config.url),
                summary
            );
            self.emit_request_error(req_handle, summary).await;
            return StreamableOutcome::Handled;
        }

        // Successful HTTP response locks in Streamable HTTP mode.
        self.update_streamable_state(resp_session, None).await;

        if code == 202 || code == 204 {
            if req_handle.is_some() {
                self.emit_request_error(
                    req_handle,
                    format!("服务端返回 HTTP {} 但未提供 JSON-RPC 响应", code),
                )
                .await;
            }
            return StreamableOutcome::Handled;
        }

        let is_sse = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|ct| ct.to_ascii_lowercase().contains("text/event-stream"))
            .unwrap_or(false);

        if is_sse {
            self.consume_streamable_sse(resp, msg, req_handle).await;
            return StreamableOutcome::Handled;
        }

        let body_bytes = tokio::select! {
            _ = shutdown_rx.changed() => return StreamableOutcome::Handled,
            res = tokio::time::timeout(self.request_timeout, read_http_bytes_bounded(resp, DEFAULT_MAX_FRAME_BYTES)) => {
                match res {
                    Ok(Ok(b)) => b,
                    Ok(Err(e)) => {
                        self.emit_request_error(req_handle, format!("读取响应失败: {}", e)).await;
                        return StreamableOutcome::Handled;
                    }
                    Err(_) => {
                        self.emit_request_error(req_handle, "读取响应超时".into()).await;
                        return StreamableOutcome::Handled;
                    }
                }
            }
        };

        let text = String::from_utf8_lossy(&body_bytes);
        let trimmed = text.trim();
        if trimmed.is_empty() {
            self.emit_request_error(req_handle, "服务端返回空响应体".into())
                .await;
            return StreamableOutcome::Handled;
        }

        match serde_json::from_str::<Value>(trimmed) {
            Ok(val) if is_valid_jsonrpc_object(&val) => {
                self.maybe_record_init_protocol(msg, &val).await;
                if is_jsonrpc_response(&val) {
                    // Never forward stray responses for messages with no pending request.
                    if let Some(req) = req_handle {
                        if !response_matches_request(&val, req) {
                            self.emit_request_error(
                                Some(req),
                                "服务端返回了不匹配的 JSON-RPC 响应".into(),
                            )
                            .await;
                            return StreamableOutcome::Handled;
                        }
                        if !req.try_claim() {
                            return StreamableOutcome::Handled;
                        }
                        let _ = self.stdout.write_json(&val).await;
                    }
                } else if req_handle.is_none_or(|r| !r.is_cancelled()) {
                    // Server-initiated notifications / requests remain forwardable.
                    let _ = self.stdout.write_json(&val).await;
                }
            }
            _ => {
                self.emit_request_error(req_handle, "服务端未返回有效 JSON-RPC 2.0 响应".into())
                    .await;
            }
        }

        StreamableOutcome::Handled
    }

    async fn consume_streamable_sse(
        &self,
        mut resp: reqwest::Response,
        msg: &InboundMessage,
        req_handle: Option<&RegisteredRequest>,
    ) {
        let mut sse = SseBuffer::default();
        let mut shutdown_rx = self.shutdown_tx.subscribe();
        let deadline = tokio::time::Instant::now() + self.request_timeout;

        loop {
            let chunk = if req_handle.is_some() {
                tokio::select! {
                    _ = shutdown_rx.changed() => return,
                    _ = tokio::time::sleep_until(deadline) => {
                        self.emit_request_error(req_handle, "读取流式响应超时".into()).await;
                        return;
                    }
                    c = resp.chunk() => c,
                }
            } else {
                tokio::select! {
                    _ = shutdown_rx.changed() => return,
                    c = resp.chunk() => c,
                }
            };
            match chunk {
                Ok(Some(bytes)) => {
                    let events = match sse.push_bytes(&bytes) {
                        Ok(evs) => evs,
                        Err(e) => {
                            self.emit_request_error(req_handle, e).await;
                            return;
                        }
                    };
                    for (_ev, data) in events {
                        let trimmed = data.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
                            continue;
                        };
                        if !is_valid_jsonrpc_object(&val) {
                            continue;
                        }
                        self.maybe_record_init_protocol(msg, &val).await;
                        if is_jsonrpc_response(&val) {
                            match req_handle {
                                Some(req) => {
                                    if req.is_cancelled() {
                                        return;
                                    }
                                    if !response_matches_request(&val, req) {
                                        continue;
                                    }
                                    if !req.try_claim() {
                                        continue;
                                    }
                                }
                                None => continue,
                            }
                        } else if let Some(req) = req_handle {
                            if req.is_cancelled() {
                                return;
                            }
                        }
                        if self.stdout.write_json(&val).await.is_err() {
                            return;
                        }
                    }
                }
                Ok(None) => {
                    if let Some(req) = req_handle {
                        if !req.is_cancelled() {
                            self.emit_request_error(
                                Some(req),
                                "SSE 流在返回响应前已关闭".into(),
                            )
                            .await;
                        }
                    }
                    return;
                }
                Err(e) => {
                    self.emit_request_error(
                        req_handle,
                        format!("读取 SSE 响应失败: {}", sanitize_reqwest_error(e)),
                    )
                    .await;
                    return;
                }
            }
        }
    }

    async fn maybe_record_init_protocol(&self, msg: &InboundMessage, resp_val: &Value) {
        if !msg.is_initialize() {
            return;
        }
        if let Some(pv) = resp_val
            .get("result")
            .and_then(|r| r.get("protocolVersion"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.update_protocol_version(pv.to_string()).await;
        }
    }

    async fn connect_legacy_sse(
        self: &Arc<Self>,
    ) -> Result<(reqwest::Url, Arc<AtomicBool>), String> {
        let mut shutdown_rx = self.shutdown_tx.subscribe();
        let req = self
            .client
            .get(self.config.url.clone())
            .headers(self.config.headers.clone())
            .header(ACCEPT, "text/event-stream");
        let send_res = tokio::select! {
            _ = shutdown_rx.changed() => return Err("桥接器已关闭".into()),
            r = tokio::time::timeout(CONNECT_TIMEOUT, req.send()) => r,
        };
        let mut sse_resp = send_res
            .map_err(|_| "SSE 连接超时".to_string())?
            .map_err(|e| format!("SSE 连接失败: {}", sanitize_reqwest_error(e)))?;

        let status = sse_resp.status();
        let code = status.as_u16();
        if !status.is_success() {
            return Err(format!("SSE 端点返回 HTTP {}", code));
        }

        let ct = sse_resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        if !ct.contains("text/event-stream") {
            return Err("服务端未返回 text/event-stream 响应".into());
        }

        let mut sse = SseBuffer::default();
        let mut endpoint_url: Option<reqwest::Url> = None;
        let mut buffered_events: Vec<(String, String)> = Vec::new();
        let mut buffered_bytes: usize = 0;

        let connect_deadline = tokio::time::sleep(CONNECT_TIMEOUT);
        tokio::pin!(connect_deadline);

        while endpoint_url.is_none() {
            let chunk = tokio::select! {
                _ = shutdown_rx.changed() => return Err("桥接器已关闭".into()),
                _ = &mut connect_deadline => return Err("等待 Legacy SSE endpoint 超时".into()),
                c = sse_resp.chunk() => c,
            };
            match chunk {
                Ok(Some(bytes)) => {
                    let events = sse.push_bytes(&bytes)?;
                    for (ev, data) in events {
                        if endpoint_url.is_none() && ev == "endpoint" {
                            let ep = data.trim();
                            if !ep.is_empty() {
                                let resolved =
                                    self.config.url.join(ep).map_err(|e| {
                                        format!("解析 SSE endpoint 地址失败: {}", e)
                                    })?;
                                if !same_origin(&self.config.url, &resolved) {
                                    return Err("Legacy SSE endpoint 跨域，已拒绝".into());
                                }
                                endpoint_url = Some(resolved);
                            }
                        } else {
                            buffered_bytes = buffered_bytes.saturating_add(ev.len()).saturating_add(data.len());
                            if buffered_events.len() >= 1024 || buffered_bytes > 4 * 1024 * 1024 {
                                return Err("Legacy SSE 初始化前缓冲事件过多，已拒绝".into());
                            }
                            buffered_events.push((ev, data));
                        }
                    }
                }
                Ok(None) => return Err("SSE 连接在发送 endpoint 事件前已关闭".into()),
                Err(e) => return Err(format!("读取 SSE 事件失败: {}", sanitize_reqwest_error(e))),
            }
        }

        let endpoint_url = endpoint_url.expect("endpoint_url verified non-none");
        let sse_alive = Arc::new(AtomicBool::new(true));
        let alive_bg = sse_alive.clone();
        let ctx_bg = self.clone();
        let mut shutdown_bg = self.shutdown_tx.subscribe();
        let base_url_log = sanitize_reqwest_url(&self.config.url);

        let join = tokio::spawn(async move {
            for (_ev, data) in buffered_events {
                if !ctx_bg.handle_legacy_sse_event(&data).await {
                    alive_bg.store(false, Ordering::Release);
                    ctx_bg
                        .registry
                        .fail_all_pending(&ctx_bg.stdout, "stdout 写入失败")
                        .await;
                    return;
                }
            }

            loop {
                let chunk = tokio::select! {
                    _ = shutdown_bg.changed() => {
                        alive_bg.store(false, Ordering::Release);
                        return;
                    }
                    c = sse_resp.chunk() => c,
                };
                match chunk {
                    Ok(Some(bytes)) => match sse.push_bytes(&bytes) {
                        Ok(events) => {
                            for (_ev, data) in events {
                                if !ctx_bg.handle_legacy_sse_event(&data).await {
                                    alive_bg.store(false, Ordering::Release);
                                    ctx_bg
                                        .registry
                                        .fail_all_pending(&ctx_bg.stdout, "stdout 写入失败")
                                        .await;
                                    return;
                                }
                            }
                        }
                        Err(e) => {
                            eprintln!("[mcp-bridge] {} {}", base_url_log, e);
                            alive_bg.store(false, Ordering::Release);
                            ctx_bg.registry.fail_all_pending(&ctx_bg.stdout, &e).await;
                            return;
                        }
                    },
                    Ok(None) => {
                        alive_bg.store(false, Ordering::Release);
                        ctx_bg
                            .registry
                            .fail_all_pending(&ctx_bg.stdout, "Legacy SSE 数据流已关闭")
                            .await;
                        return;
                    }
                    Err(e) => {
                        let msg = format!("Legacy SSE 数据流中断: {}", sanitize_reqwest_error(e));
                        eprintln!("[mcp-bridge] {} {}", base_url_log, msg);
                        alive_bg.store(false, Ordering::Release);
                        ctx_bg.registry.fail_all_pending(&ctx_bg.stdout, &msg).await;
                        return;
                    }
                }
            }
        });

        self.background_aborts
            .lock()
            .await
            .push(join.abort_handle());
        Ok((endpoint_url, sse_alive))
    }

    async fn handle_legacy_sse_event(&self, data: &str) -> bool {
        let trimmed = data.trim();
        if trimmed.is_empty() {
            return true;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            return true;
        };
        if !is_valid_jsonrpc_object(&val) {
            return true;
        }

        let is_response = val.get("method").is_none()
            && (val.get("result").is_some() || val.get("error").is_some());
        if is_response {
            let Some(id_key) = val.get("id").and_then(RequestIdKey::from_value) else {
                return true;
            };
            let Some((is_init, entry)) = self.registry.try_claim_by_id(&id_key).await else {
                // Already claimed by POST or cancelled by client.
                return true;
            };
            if is_init {
                if let Some(pv) = val
                    .get("result")
                    .and_then(|r| r.get("protocolVersion"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    self.update_protocol_version(pv.to_string()).await;
                }
            }
            let write_ok = self.stdout.write_json(&val).await.is_ok();
            self.registry.notify_done(&entry).await;
            return write_ok;
        }

        self.stdout.write_json(&val).await.is_ok()
    }

    async fn dispatch_legacy_sse(
        &self,
        msg: &InboundMessage,
        req_handle: Option<&RegisteredRequest>,
        endpoint_url: &reqwest::Url,
        protocol_version: Option<String>,
        sse_alive: &Arc<AtomicBool>,
    ) {
        if !sse_alive.load(Ordering::Acquire) {
            self.emit_request_error(req_handle, "Legacy SSE 连接已断开".into())
                .await;
            return;
        }

        let headers = self.build_post_headers(None, protocol_version.as_deref());
        let send_fut = self
            .client
            .post(endpoint_url.clone())
            .headers(headers)
            .json(msg.raw_value())
            .send();

        let mut shutdown_rx = self.shutdown_tx.subscribe();
        let post_resp = tokio::select! {
            _ = shutdown_rx.changed() => return,
            res = tokio::time::timeout(self.request_timeout, send_fut) => {
                match res {
                    Ok(Ok(r)) => r,
                    Ok(Err(e)) => {
                        self.emit_request_error(
                            req_handle,
                            format!("发送 Legacy SSE 请求失败: {}", sanitize_reqwest_error(e)),
                        )
                        .await;
                        return;
                    }
                    Err(_) => {
                        self.emit_request_error(req_handle, "发送 Legacy SSE 请求超时".into())
                            .await;
                        return;
                    }
                }
            }
        };

        let post_status = post_resp.status();
        let post_code = post_status.as_u16();
        if !post_status.is_success() {
            let snippet = match tokio::time::timeout(
                Duration::from_secs(5),
                read_http_bytes_bounded(post_resp, 64 * 1024),
            )
            .await
            {
                Ok(Ok(bytes)) => compact_snippet(&String::from_utf8_lossy(&bytes)),
                _ => String::new(),
            };
            let summary = if snippet.is_empty() {
                format!("服务端返回 HTTP {}", post_code)
            } else {
                format!("HTTP {}: {}", post_code, snippet)
            };
            self.emit_request_error(req_handle, summary).await;
            return;
        }

        let post_ct = post_resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        if post_ct.contains("text/event-stream") {
            self.consume_streamable_sse(post_resp, msg, req_handle)
                .await;
            return;
        }

        if post_code != 202 && post_code != 204 {
            if let Ok(Ok(bytes)) =
                tokio::time::timeout(
                    self.request_timeout,
                    read_http_bytes_bounded(post_resp, DEFAULT_MAX_FRAME_BYTES),
                )
                .await
            {
                let text = String::from_utf8_lossy(&bytes);
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                        if is_valid_jsonrpc_object(&val) {
                            self.maybe_record_init_protocol(msg, &val).await;
                            if is_jsonrpc_response(&val) {
                                match req_handle {
                                    Some(req) if response_matches_request(&val, req) => {
                                        if req.try_claim() {
                                            let _ = self.stdout.write_json(&val).await;
                                        }
                                    }
                                    Some(_) => {
                                        self.emit_request_error(
                                            req_handle,
                                            "服务端返回了不匹配的 JSON-RPC 响应".into(),
                                        )
                                        .await;
                                        return;
                                    }
                                    None => {}
                                }
                            } else {
                                let _ = self.stdout.write_json(&val).await;
                            }
                            if req_handle.is_some_and(|r| r.responded.load(Ordering::Acquire)) {
                                return;
                            }
                        }
                    }
                }
            }
        }

        let Some(req) = req_handle else {
            return;
        };
        if req.responded.load(Ordering::Acquire) || req.is_cancelled() {
            return;
        }

        let done_rx = req.done_rx.lock().await.take();
        if let Some(rx) = done_rx {
            tokio::select! {
                _ = shutdown_rx.changed() => {}
                res = tokio::time::timeout(self.request_timeout, rx) => {
                    if res.is_err() {
                        self.emit_request_error(Some(req), "等待 Legacy SSE 响应超时".into()).await;
                    }
                }
            }
        }
    }
}
