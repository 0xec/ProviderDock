//! Built-in zero-dependency stdio <-> remote HTTP/SSE MCP bridge.
//!
//! Invoked via `ProviderDock mcp-bridge ...` so Claude Desktop (which only
//! accepts `stdio` command entries in `claude_desktop_config.json`) can connect
//! to remote Streamable HTTP or Legacy SSE MCP servers without Node/Python.

use crate::agents::mcp_bridge_config::{
    resolve_bridge_runtime_config, BridgeRuntimeConfig, BridgeTransportMode,
};
use crate::ops::mcp_probe::{compact_snippet, SseBuffer};
use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, CONTENT_TYPE};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{oneshot, watch, Mutex, RwLock};
use tokio::task::AbortHandle;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
const DEFAULT_MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

/// CLI entrypoint for `ProviderDock mcp-bridge ...`.
/// Must remain completely headless: never initializes Tauri, GUI, or SQLite.
pub fn run_cli(args: Vec<String>) -> i32 {
    let config = match resolve_bridge_runtime_config(&args, |k| std::env::var(k).ok()) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("[mcp-bridge] 参数配置错误: {}", e);
            return 2;
        }
    };

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("[mcp-bridge] 创建异步运行时失败: {}", e);
            return 1;
        }
    };

    match rt.block_on(run_bridge_with_io(
        config,
        tokio::io::stdin(),
        tokio::io::stdout(),
    )) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("[mcp-bridge] 运行异常退出: {}", e);
            1
        }
    }
}

pub(crate) async fn run_bridge_with_io<R, W>(
    config: BridgeRuntimeConfig,
    stdin: R,
    stdout: W,
) -> Result<(), String>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    run_bridge_with_io_and_limits(
        config,
        stdin,
        stdout,
        DEFAULT_REQUEST_TIMEOUT,
        DEFAULT_MAX_FRAME_BYTES,
    )
    .await
}

pub(crate) async fn run_bridge_with_io_and_limits<R, W>(
    config: BridgeRuntimeConfig,
    stdin: R,
    stdout: W,
    request_timeout: Duration,
    max_frame_bytes: usize,
) -> Result<(), String>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let client = build_http_client(&config.url)?;
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let stdout = Arc::new(StdoutWriter::new(stdout, shutdown_tx.clone()));
    let registry = Arc::new(RequestRegistry::default());

    let initial_state = match config.mode {
        BridgeTransportMode::Auto => TransportState::Undecided,
        BridgeTransportMode::Http => TransportState::StreamableHttp {
            session_id: None,
            protocol_version: None,
        },
        BridgeTransportMode::Sse => TransportState::LegacySsePending,
    };

    let ctx = Arc::new(BridgeContext {
        client,
        config,
        request_timeout,
        stdout: stdout.clone(),
        registry: registry.clone(),
        state: RwLock::new(initial_state),
        init_gate: Mutex::new(()),
        shutdown_tx: shutdown_tx.clone(),
        background_aborts: Mutex::new(Vec::new()),
    });

    let mut reader = BufReader::new(stdin);
    let mut run_error: Option<String> = None;

    loop {
        if *shutdown_rx.borrow() {
            run_error = stdout.take_error().await;
            break;
        }

        let read_res = tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    run_error = stdout.take_error().await;
                    break;
                }
                continue;
            }
            res = read_bounded_line(&mut reader, max_frame_bytes) => res,
        };

        match read_res {
            Ok(LineRead::Eof) => {
                break;
            }
            Ok(LineRead::TooLarge) => {
                let err_val = jsonrpc_error(
                    Value::Null,
                    -32700,
                    format!("请求帧大小超过上限（{} 字节）", max_frame_bytes),
                );
                if let Err(e) = stdout.write_json(&err_val).await {
                    run_error = Some(e);
                    break;
                }
            }
            Ok(LineRead::Line(raw_bytes)) => {
                let Ok(text) = std::str::from_utf8(&raw_bytes) else {
                    let err_val = jsonrpc_error(Value::Null, -32700, "请求不是有效 UTF-8");
                    if let Err(e) = stdout.write_json(&err_val).await {
                        run_error = Some(e);
                        break;
                    }
                    continue;
                };
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let parsed = match parse_jsonrpc_message(trimmed) {
                    Ok(msg) => msg,
                    Err(err_val) => {
                        if let Err(e) = stdout.write_json(&err_val).await {
                            run_error = Some(e);
                            break;
                        }
                        continue;
                    }
                };

                if let InboundMessage::Notification {
                    ref method,
                    ref raw,
                } = parsed
                {
                    if method == "notifications/cancelled" {
                        if let Some(cancel_key) = extract_cancelled_request_id(raw) {
                            registry.cancel_request(&cancel_key).await;
                        }
                    }
                }

                let ctx_task = ctx.clone();
                let reg_key = match &parsed {
                    InboundMessage::Request {
                        id_key, id_value, ..
                    } => Some((id_key.clone(), id_value.clone())),
                    _ => None,
                };
                let entry_handle = if let Some((ref id_key, ref id_value)) = reg_key {
                    Some(
                        registry
                            .register(id_key.clone(), id_value.clone(), parsed.is_initialize())
                            .await,
                    )
                } else {
                    None
                };

                let join_handle = tokio::spawn(async move {
                    ctx_task.handle_message(parsed, entry_handle).await;
                });

                if let Some((id_key, _)) = reg_key {
                    registry
                        .attach_abort(&id_key, join_handle.abort_handle())
                        .await;
                }
            }
            Err(e) => {
                run_error = Some(format!("读取 stdin 失败: {}", e));
                break;
            }
        }
    }

    let _ = shutdown_tx.send(true);
    registry.abort_all().await;
    ctx.abort_background_tasks().await;

    match run_error {
        Some(e) => Err(e),
        None => match stdout.take_error().await {
            Some(e) => Err(e),
            None => Ok(()),
        },
    }
}

pub(super) fn same_origin(a: &reqwest::Url, b: &reqwest::Url) -> bool {
    a.scheme().eq_ignore_ascii_case(b.scheme())
        && a.host_str()
            .zip(b.host_str())
            .is_some_and(|(ha, hb)| ha.eq_ignore_ascii_case(hb))
        && a.port_or_known_default() == b.port_or_known_default()
        && b.username().is_empty()
        && b.password().is_none()
}

fn sanitize_url_for_log(url: &reqwest::Url) -> String {
    let host = url.host_str().unwrap_or("<unknown>");
    match url.port() {
        Some(p) => format!("{}://{}:{}{}", url.scheme(), host, p, url.path()),
        None => format!("{}://{}{}", url.scheme(), host, url.path()),
    }
}

fn sanitize_reqwest_error(err: reqwest::Error) -> String {
    err.without_url().to_string()
}

pub(super) fn build_http_client(base_url: &reqwest::Url) -> Result<reqwest::Client, String> {
    let origin_url = base_url.clone();
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error(std::io::Error::other("too many redirects"));
        }
        if !same_origin(&origin_url, attempt.url()) {
            return attempt.error(std::io::Error::other("cross-origin redirect rejected"));
        }
        attempt.follow()
    });

    reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .redirect(policy)
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {}", sanitize_reqwest_error(e)))
}

pub(super) async fn read_http_bytes_bounded(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(format!("响应体超过 {} 字节限制", max_bytes));
        }
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("读取响应失败: {}", sanitize_reqwest_error(e)))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("响应体超过 {} 字节限制", max_bytes));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

pub(super) enum LineRead {
    Eof,
    TooLarge,
    Line(Vec<u8>),
}

pub(super) async fn read_bounded_line<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    max_bytes: usize,
) -> std::io::Result<LineRead> {
    let mut buf = Vec::new();
    let mut oversized = false;

    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            if oversized {
                return Ok(LineRead::TooLarge);
            }
            if buf.is_empty() {
                return Ok(LineRead::Eof);
            }
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(LineRead::Line(buf));
        }

        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if !oversized {
                if buf.len().saturating_add(pos) > max_bytes {
                    oversized = true;
                    buf.clear();
                } else {
                    buf.extend_from_slice(&available[..pos]);
                }
            }
            reader.consume(pos + 1);
            if oversized {
                return Ok(LineRead::TooLarge);
            }
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
            return Ok(LineRead::Line(buf));
        }

        let len = available.len();
        if !oversized {
            if buf.len().saturating_add(len) > max_bytes {
                oversized = true;
                buf.clear();
            } else {
                buf.extend_from_slice(available);
            }
        }
        reader.consume(len);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum RequestIdKey {
    String(String),
    Number(String),
}

impl RequestIdKey {
    fn from_value(v: &Value) -> Option<Self> {
        match v {
            Value::String(s) => Some(Self::String(s.clone())),
            Value::Number(n) => Some(Self::Number(n.to_string())),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
enum InboundMessage {
    Request {
        id_key: RequestIdKey,
        id_value: Value,
        method: String,
        raw: Value,
    },
    Notification {
        method: String,
        raw: Value,
    },
    ClientResponse {
        raw: Value,
    },
}

impl InboundMessage {
    fn is_initialize(&self) -> bool {
        matches!(self, Self::Request { method, .. } if method == "initialize")
    }

    fn request_id(&self) -> Option<(&RequestIdKey, &Value)> {
        match self {
            Self::Request {
                id_key, id_value, ..
            } => Some((id_key, id_value)),
            _ => None,
        }
    }

    fn raw_value(&self) -> &Value {
        match self {
            Self::Request { raw, .. }
            | Self::Notification { raw, .. }
            | Self::ClientResponse { raw } => raw,
        }
    }
}

fn jsonrpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        }
    })
}

fn is_valid_jsonrpc_object(val: &Value) -> bool {
    let Some(obj) = val.as_object() else {
        return false;
    };
    obj.get("jsonrpc").and_then(|v| v.as_str()) == Some("2.0")
}

fn parse_jsonrpc_message(trimmed: &str) -> Result<InboundMessage, Value> {
    let val: Value = serde_json::from_str(trimmed)
        .map_err(|_| jsonrpc_error(Value::Null, -32700, "JSON 解析失败"))?;
    let Some(obj) = val.as_object() else {
        return Err(jsonrpc_error(
            Value::Null,
            -32600,
            "仅支持单个 JSON-RPC 2.0 对象",
        ));
    };

    let raw_id = obj.get("id");
    let valid_id = raw_id.and_then(|v| RequestIdKey::from_value(v).map(|k| (k, v.clone())));
    let reply_id = valid_id
        .as_ref()
        .map(|(_, v)| v.clone())
        .unwrap_or(Value::Null);

    if obj.get("jsonrpc").and_then(|v| v.as_str()) != Some("2.0") {
        return Err(jsonrpc_error(
            reply_id,
            -32600,
            "缺少或无效的 jsonrpc 版本字段",
        ));
    }

    if raw_id.is_some() && valid_id.is_none() {
        return Err(jsonrpc_error(
            Value::Null,
            -32600,
            "JSON-RPC id 必须为字符串或数字",
        ));
    }

    if let Some(method_val) = obj.get("method") {
        let Some(method) = method_val.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(jsonrpc_error(reply_id, -32600, "JSON-RPC method 非法"));
        };
        if let Some((id_key, id_value)) = valid_id {
            return Ok(InboundMessage::Request {
                id_key,
                id_value,
                method: method.to_string(),
                raw: val,
            });
        }
        return Ok(InboundMessage::Notification {
            method: method.to_string(),
            raw: val,
        });
    }

    if valid_id.is_some() && (obj.contains_key("result") || obj.contains_key("error")) {
        return Ok(InboundMessage::ClientResponse { raw: val });
    }

    Err(jsonrpc_error(reply_id, -32600, "无效的 JSON-RPC 2.0 消息"))
}

fn extract_cancelled_request_id(val: &Value) -> Option<RequestIdKey> {
    let req_id = val.get("params")?.get("requestId")?;
    RequestIdKey::from_value(req_id)
}

struct StdoutWriter<W> {
    writer: Mutex<W>,
    shutdown_tx: watch::Sender<bool>,
    last_error: Mutex<Option<String>>,
}

impl<W: AsyncWrite + Unpin> StdoutWriter<W> {
    fn new(writer: W, shutdown_tx: watch::Sender<bool>) -> Self {
        Self {
            writer: Mutex::new(writer),
            shutdown_tx,
            last_error: Mutex::new(None),
        }
    }

    async fn write_json(&self, val: &Value) -> Result<(), String> {
        let mut line =
            serde_json::to_string(val).map_err(|e| format!("序列化 JSON-RPC 输出失败: {}", e))?;
        line.push('\n');

        let mut guard = self.writer.lock().await;
        if let Err(e) = guard.write_all(line.as_bytes()).await {
            let msg = format!("写入 stdout 失败: {}", e);
            *self.last_error.lock().await = Some(msg.clone());
            let _ = self.shutdown_tx.send(true);
            return Err(msg);
        }
        if let Err(e) = guard.flush().await {
            let msg = format!("刷新 stdout 失败: {}", e);
            *self.last_error.lock().await = Some(msg.clone());
            let _ = self.shutdown_tx.send(true);
            return Err(msg);
        }
        Ok(())
    }

    async fn take_error(&self) -> Option<String> {
        self.last_error.lock().await.clone()
    }
}

struct RequestEntry {
    id_value: Value,
    is_initialize: bool,
    cancelled: Arc<AtomicBool>,
    responded: Arc<AtomicBool>,
    abort_handle: Mutex<Option<AbortHandle>>,
    done_tx: Mutex<Option<oneshot::Sender<()>>>,
}

#[derive(Clone)]
struct RegisteredRequest {
    id_value: Value,
    cancelled: Arc<AtomicBool>,
    responded: Arc<AtomicBool>,
    done_rx: Arc<Mutex<Option<oneshot::Receiver<()>>>>,
}

impl RegisteredRequest {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn try_claim(&self) -> bool {
        !self.is_cancelled()
            && self
                .responded
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
    }
}

#[derive(Default)]
struct RequestRegistry {
    pending: Mutex<HashMap<RequestIdKey, Arc<RequestEntry>>>,
}

impl RequestRegistry {
    async fn register(
        &self,
        key: RequestIdKey,
        id_value: Value,
        is_initialize: bool,
    ) -> RegisteredRequest {
        let cancelled = Arc::new(AtomicBool::new(false));
        let responded = Arc::new(AtomicBool::new(false));
        let (done_tx, done_rx) = oneshot::channel();
        let entry = Arc::new(RequestEntry {
            id_value: id_value.clone(),
            is_initialize,
            cancelled: cancelled.clone(),
            responded: responded.clone(),
            abort_handle: Mutex::new(None),
            done_tx: Mutex::new(Some(done_tx)),
        });
        let prev = {
            let mut guard = self.pending.lock().await;
            guard.insert(key, entry)
        };
        if let Some(prev) = prev {
            prev.cancelled.store(true, Ordering::Release);
            if let Some(abort) = prev.abort_handle.lock().await.take() {
                abort.abort();
            }
            if let Some(tx) = prev.done_tx.lock().await.take() {
                let _ = tx.send(());
            }
        }
        RegisteredRequest {
            id_value,
            cancelled,
            responded,
            done_rx: Arc::new(Mutex::new(Some(done_rx))),
        }
    }

    async fn attach_abort(&self, key: &RequestIdKey, handle: AbortHandle) {
        let entry = {
            let guard = self.pending.lock().await;
            guard.get(key).cloned()
        };
        if let Some(entry) = entry {
            if entry.cancelled.load(Ordering::Acquire) {
                handle.abort();
            } else {
                *entry.abort_handle.lock().await = Some(handle);
                if entry.cancelled.load(Ordering::Acquire) {
                    if let Some(abort) = entry.abort_handle.lock().await.take() {
                        abort.abort();
                    }
                }
            }
        }
    }

    async fn cancel_request(&self, key: &RequestIdKey) {
        let removed = {
            let mut guard = self.pending.lock().await;
            guard.remove(key)
        };
        if let Some(entry) = removed {
            entry.cancelled.store(true, Ordering::Release);
            if let Some(abort) = entry.abort_handle.lock().await.take() {
                abort.abort();
            }
            if let Some(tx) = entry.done_tx.lock().await.take() {
                let _ = tx.send(());
            }
        }
    }

    async fn remove_if_matching(&self, key: &RequestIdKey, cancelled_flag: &Arc<AtomicBool>) {
        let mut guard = self.pending.lock().await;
        if guard
            .get(key)
            .is_some_and(|e| Arc::ptr_eq(&e.cancelled, cancelled_flag))
        {
            guard.remove(key);
        }
    }

    async fn try_claim_by_id(&self, key: &RequestIdKey) -> Option<(bool, Arc<RequestEntry>)> {
        let entry = {
            let guard = self.pending.lock().await;
            guard.get(key).cloned()
        }?;
        if entry.cancelled.load(Ordering::Acquire) {
            return None;
        }
        if entry
            .responded
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return Some((entry.is_initialize, entry));
        }
        None
    }

    async fn notify_done(&self, entry: &RequestEntry) {
        if let Some(tx) = entry.done_tx.lock().await.take() {
            let _ = tx.send(());
        }
    }

    async fn fail_all_pending<W: AsyncWrite + Unpin>(
        &self,
        stdout: &StdoutWriter<W>,
        message: &str,
    ) {
        let entries: Vec<(RequestIdKey, Arc<RequestEntry>)> = {
            let mut guard = self.pending.lock().await;
            guard.drain().collect()
        };
        for (_key, entry) in entries {
            if entry.cancelled.load(Ordering::Acquire) {
                continue;
            }
            if entry
                .responded
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let err_val = jsonrpc_error(entry.id_value.clone(), -32000, message);
                let _ = stdout.write_json(&err_val).await;
            }
            if let Some(tx) = entry.done_tx.lock().await.take() {
                let _ = tx.send(());
            }
        }
    }

    async fn abort_all(&self) {
        let entries: Vec<Arc<RequestEntry>> = {
            let mut guard = self.pending.lock().await;
            guard.drain().map(|(_, v)| v).collect()
        };
        for entry in entries {
            entry.cancelled.store(true, Ordering::Release);
            if let Some(abort) = entry.abort_handle.lock().await.take() {
                abort.abort();
            }
            if let Some(tx) = entry.done_tx.lock().await.take() {
                let _ = tx.send(());
            }
        }
    }
}

#[derive(Clone)]
enum TransportState {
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

struct BridgeContext<W> {
    client: reqwest::Client,
    config: BridgeRuntimeConfig,
    request_timeout: Duration,
    stdout: Arc<StdoutWriter<W>>,
    registry: Arc<RequestRegistry>,
    state: RwLock<TransportState>,
    init_gate: Mutex<()>,
    shutdown_tx: watch::Sender<bool>,
    background_aborts: Mutex<Vec<AbortHandle>>,
}

impl<W: AsyncWrite + Unpin + Send + 'static> BridgeContext<W> {
    async fn abort_background_tasks(&self) {
        let aborts = {
            let mut guard = self.background_aborts.lock().await;
            std::mem::take(&mut *guard)
        };
        for handle in aborts {
            handle.abort();
        }
    }

    async fn handle_message(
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
                            sanitize_url_for_log(&self.config.url),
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
                        eprintln!("[mcp-bridge] {} {}", sanitize_url_for_log(&self.config.url), summary);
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
                sanitize_url_for_log(&self.config.url),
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
        let base_url_log = sanitize_url_for_log(&self.config.url);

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

fn is_jsonrpc_response(val: &Value) -> bool {
    val.get("method").is_none() && (val.get("result").is_some() || val.get("error").is_some())
}

fn response_matches_request(val: &Value, req: &RegisteredRequest) -> bool {
    if !is_jsonrpc_response(val) {
        return false;
    }
    let Some(resp_key) = val.get("id").and_then(RequestIdKey::from_value) else {
        return false;
    };
    let Some(req_key) = RequestIdKey::from_value(&req.id_value) else {
        return false;
    };
    resp_key == req_key
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::mcp_bridge_config::BridgeTransportMode;
    use reqwest::header::HeaderName;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> (String, String) {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut tmp).await.unwrap_or(0);
            if n == 0 {
                return (String::from_utf8_lossy(&buf).to_string(), String::new());
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let header_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let content_len = header_str
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while buf.len() < header_end + content_len {
            let n = stream.read(&mut tmp).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        let body = String::from_utf8_lossy(
            &buf[header_end
                ..header_end.min(buf.len())
                    + content_len.min(buf.len().saturating_sub(header_end))],
        )
        .to_string();
        (header_str, body)
    }

    fn make_config(
        url: String,
        mode: BridgeTransportMode,
        headers: Vec<(&str, &str)>,
    ) -> BridgeRuntimeConfig {
        let mut hm = HeaderMap::new();
        for (k, v) in headers {
            hm.insert(
                HeaderName::from_bytes(k.as_bytes()).unwrap(),
                HeaderValue::from_str(v).unwrap(),
            );
        }
        BridgeRuntimeConfig {
            url: reqwest::Url::parse(&url).unwrap(),
            mode,
            headers: hm,
        }
    }

    async fn read_json_line(reader: &mut BufReader<tokio::io::DuplexStream>) -> Value {
        let mut line = String::new();
        let n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
            .await
            .expect("timeout waiting for stdout line")
            .expect("stdout read failed");
        assert!(n > 0, "unexpected EOF waiting for stdout line");
        serde_json::from_str(line.trim())
            .unwrap_or_else(|e| panic!("invalid JSON line `{}`: {}", line, e))
    }

    #[tokio::test]
    async fn bridge_streamable_http_json_and_session_id() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let srv = tokio::spawn(async move {
            // 1. initialize -> returns session id + protocolVersion 2025-03-26
            let (mut s1, _) = listener.accept().await.unwrap();
            let (h1, b1) = read_http_request(&mut s1).await;
            assert!(h1
                .to_ascii_lowercase()
                .contains("authorization: bearer secret-tok"));
            let req1: Value = serde_json::from_str(&b1).unwrap();
            assert_eq!(req1["method"], "initialize");
            let resp1 = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "serverInfo": { "name": "test-srv", "version": "1.0.0" }
                }
            })
            .to_string();
            let raw1 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: sess-xyz\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp1.len(),
                resp1
            );
            s1.write_all(raw1.as_bytes()).await.unwrap();

            // 2. notifications/initialized -> 202 Accepted (must produce NO stdout output)
            let (mut s2, _) = listener.accept().await.unwrap();
            let (h2, b2) = read_http_request(&mut s2).await;
            let h2_low = h2.to_ascii_lowercase();
            assert!(h2_low.contains("mcp-session-id: sess-xyz"), "h2={}", h2);
            assert!(
                h2_low.contains("mcp-protocol-version: 2025-03-26"),
                "h2={}",
                h2
            );
            let req2: Value = serde_json::from_str(&b2).unwrap();
            assert_eq!(req2["method"], "notifications/initialized");
            s2.write_all(
                b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();

            // 3. tools/list -> carries session id & protocol version & custom header
            let (mut s3, _) = listener.accept().await.unwrap();
            let (h3, _b3) = read_http_request(&mut s3).await;
            let h3_low = h3.to_ascii_lowercase();
            assert!(h3_low.contains("mcp-session-id: sess-xyz"), "h3={}", h3);
            assert!(
                h3_low.contains("mcp-protocol-version: 2025-03-26"),
                "h3={}",
                h3
            );
            let resp3 = json!({
                "jsonrpc": "2.0",
                "id": 2,
                "result": { "tools": [{ "name": "search" }] }
            })
            .to_string();
            let raw3 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp3.len(),
                resp3
            );
            s3.write_all(raw3.as_bytes()).await.unwrap();
        });

        let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
        let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
        let cfg = make_config(
            format!("http://{}/mcp", addr),
            BridgeTransportMode::Auto,
            vec![("Authorization", "Bearer secret-tok")],
        );
        let bridge = tokio::spawn(run_bridge_with_io(cfg, stdin_rx, stdout_tx));
        let mut out_reader = BufReader::new(stdout_rx);

        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n")
            .await
            .unwrap();
        let r1 = read_json_line(&mut out_reader).await;
        assert_eq!(r1["id"], 1);
        assert_eq!(r1["result"]["protocolVersion"], "2025-03-26");

        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
            .await
            .unwrap();
        // Give notification a moment before next request
        tokio::time::sleep(Duration::from_millis(40)).await;
        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n")
            .await
            .unwrap();
        let r2 = read_json_line(&mut out_reader).await;
        // Next line must be id: 2 directly (202 notification produced nothing)
        assert_eq!(r2["id"], 2);
        assert_eq!(r2["result"]["tools"][0]["name"], "search");

        drop(stdin_tx);
        bridge.await.unwrap().unwrap();
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn bridge_streamable_http_sse_response() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (hold_tx, hold_rx) = oneshot::channel::<()>();

        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let _ = read_http_request(&mut sock).await;
            let head = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\n";
            sock.write_all(head).await.unwrap();

            let note = json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progress": 50}}).to_string();
            sock.write_all(format!("event: message\ndata: {}\n\n", note).as_bytes())
                .await
                .unwrap();
            sock.flush().await.unwrap();

            tokio::time::sleep(Duration::from_millis(30)).await;
            let res = json!({"jsonrpc": "2.0", "id": 10, "result": {"ok": true}}).to_string();
            sock.write_all(format!("event: message\ndata: {}\n\n", res).as_bytes())
                .await
                .unwrap();
            sock.flush().await.unwrap();
            let _ = hold_rx.await;
        });

        let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
        let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
        let cfg = make_config(
            format!("http://{}/mcp", addr),
            BridgeTransportMode::Http,
            vec![],
        );
        let bridge = tokio::spawn(run_bridge_with_io(cfg, stdin_rx, stdout_tx));
        let mut out_reader = BufReader::new(stdout_rx);

        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"tools/call\",\"params\":{}}\n")
            .await
            .unwrap();

        let msg1 = read_json_line(&mut out_reader).await;
        assert_eq!(msg1["method"], "notifications/progress");
        let msg2 = read_json_line(&mut out_reader).await;
        assert_eq!(msg2["id"], 10);
        assert_eq!(msg2["result"]["ok"], true);

        let _ = hold_tx.send(());
        drop(stdin_tx);
        bridge.await.unwrap().unwrap();
        srv.abort();
    }

    #[tokio::test]
    async fn bridge_auto_fallback_only_before_session() {
        // Case A: First initialize hits 405 -> falls back to Legacy SSE
        let listener_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_a = listener_a.local_addr().unwrap();
        let (stop_a, stop_a_rx) = oneshot::channel::<()>();

        let srv_a = tokio::spawn(async move {
            let (mut s1, _) = listener_a.accept().await.unwrap();
            let (h1, _) = read_http_request(&mut s1).await;
            assert!(h1.starts_with("POST "));
            s1.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
            drop(s1);

            let (mut s_sse, _) = listener_a.accept().await.unwrap();
            let (h2, _) = read_http_request(&mut s_sse).await;
            assert!(h2.starts_with("GET "));
            s_sse
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /msg?s=1\n\n")
                .await
                .unwrap();

            let (mut s_post, _) = listener_a.accept().await.unwrap();
            let (h3, _) = read_http_request(&mut s_post).await;
            assert!(h3.starts_with("POST /msg?s=1"));
            s_post
                .write_all(
                    b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            let init_res =
                json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": "2024-11-05"}})
                    .to_string();
            s_sse
                .write_all(format!("event: message\ndata: {}\n\n", init_res).as_bytes())
                .await
                .unwrap();
            let _ = stop_a_rx.await;
        });

        let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
        let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
        let cfg_a = make_config(
            format!("http://{}/mcp", addr_a),
            BridgeTransportMode::Auto,
            vec![],
        );
        let bridge_a = tokio::spawn(run_bridge_with_io(cfg_a, stdin_rx, stdout_tx));
        let mut out_a = BufReader::new(stdout_rx);
        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
            .await
            .unwrap();
        let r_a = read_json_line(&mut out_a).await;
        assert_eq!(r_a["id"], 1);
        assert_eq!(r_a["result"]["protocolVersion"], "2024-11-05");
        let _ = stop_a.send(());
        drop(stdin_tx);
        bridge_a.await.unwrap().unwrap();
        srv_a.abort();

        // Case B: Session established via Streamable HTTP; subsequent 404 must NOT fall back to GET SSE
        let listener_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_b = listener_b.local_addr().unwrap();
        let get_called = Arc::new(AtomicBool::new(false));
        let get_called_srv = get_called.clone();

        let srv_b = tokio::spawn(async move {
            let (mut s1, _) = listener_b.accept().await.unwrap();
            let _ = read_http_request(&mut s1).await;
            let body1 =
                json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": "2025-03-26"}})
                    .to_string();
            s1.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: sid-1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body1.len(),
                    body1
                )
                .as_bytes(),
            )
            .await
            .unwrap();

            let (mut s2, _) = listener_b.accept().await.unwrap();
            let (h2, _) = read_http_request(&mut s2).await;
            if h2.starts_with("GET ") {
                get_called_srv.store(true, Ordering::SeqCst);
            }
            s2.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        });

        let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
        let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
        let cfg_b = make_config(
            format!("http://{}/mcp", addr_b),
            BridgeTransportMode::Auto,
            vec![],
        );
        let bridge_b = tokio::spawn(run_bridge_with_io(cfg_b, stdin_rx, stdout_tx));
        let mut out_b = BufReader::new(stdout_rx);

        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
            .await
            .unwrap();
        let _ = read_json_line(&mut out_b).await;

        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n")
            .await
            .unwrap();
        let r_b = read_json_line(&mut out_b).await;
        assert_eq!(r_b["id"], 2);
        assert_eq!(r_b["error"]["code"], -32000);
        assert!(!get_called.load(Ordering::SeqCst));

        drop(stdin_tx);
        bridge_b.await.unwrap().unwrap();
        srv_b.await.unwrap();
    }

    #[tokio::test]
    async fn bridge_legacy_sse_relative_endpoint_and_same_origin() {
        // 1. Cross-origin endpoint must be rejected
        let listener_bad = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_bad = listener_bad.local_addr().unwrap();
        let srv_bad = tokio::spawn(async move {
            let (mut s, _) = listener_bad.accept().await.unwrap();
            let _ = read_http_request(&mut s).await;
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: http://evil.example.com/post\n\n")
                .await
                .unwrap();
        });
        let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
        let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
        let cfg_bad = make_config(
            format!("http://{}/sse", addr_bad),
            BridgeTransportMode::Sse,
            vec![],
        );
        let bridge_bad = tokio::spawn(run_bridge_with_io(cfg_bad, stdin_rx, stdout_tx));
        let mut out_bad = BufReader::new(stdout_rx);
        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
            .await
            .unwrap();
        let err_resp = read_json_line(&mut out_bad).await;
        assert_eq!(err_resp["error"]["code"], -32000);
        assert!(err_resp["error"]["message"]
            .as_str()
            .unwrap()
            .contains("跨域"));
        drop(stdin_tx);
        bridge_bad.await.unwrap().unwrap();
        srv_bad.await.unwrap();

        // 2. Relative endpoint works, deduplicates POST + SSE, and fails pending requests on stream close
        let listener_ok = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr_ok = listener_ok.local_addr().unwrap();
        let srv_ok = tokio::spawn(async move {
            let (mut s_sse, _) = listener_ok.accept().await.unwrap();
            let _ = read_http_request(&mut s_sse).await;
            s_sse
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: ../messages?id=abc\n\n")
                .await
                .unwrap();

            // Request 1: server returns JSON directly on POST AND also echoes on GET SSE (must deduplicate!)
            let (mut s_p1, _) = listener_ok.accept().await.unwrap();
            let (h1, _) = read_http_request(&mut s_p1).await;
            assert!(h1.starts_with("POST /messages?id=abc"), "h1={}", h1);
            let res1 = json!({"jsonrpc": "2.0", "id": 1, "result": {"from": "post"}}).to_string();
            s_p1.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    res1.len(),
                    res1
                )
                .as_bytes(),
            )
            .await
            .unwrap();
            let dup1 =
                json!({"jsonrpc": "2.0", "id": 1, "result": {"from": "sse-dup"}}).to_string();
            s_sse
                .write_all(format!("event: message\ndata: {}\n\n", dup1).as_bytes())
                .await
                .unwrap();

            // Request 2: POST 202 accepted, then SSE stream drops before response -> pending request must fail immediately
            let (mut s_p2, _) = listener_ok.accept().await.unwrap();
            let _ = read_http_request(&mut s_p2).await;
            s_p2.write_all(
                b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
            tokio::time::sleep(Duration::from_millis(40)).await;
            drop(s_sse);
        });

        let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
        let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
        let cfg_ok = make_config(
            format!("http://{}/v1/sse", addr_ok),
            BridgeTransportMode::Sse,
            vec![],
        );
        let bridge_ok = tokio::spawn(run_bridge_with_io(cfg_ok, stdin_rx, stdout_tx));
        let mut out_ok = BufReader::new(stdout_rx);

        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
            .await
            .unwrap();
        let r1 = read_json_line(&mut out_ok).await;
        assert_eq!(r1["id"], 1);
        assert_eq!(r1["result"]["from"], "post");

        tokio::time::sleep(Duration::from_millis(40)).await;
        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n")
            .await
            .unwrap();
        let r2 = read_json_line(&mut out_ok).await;
        // Must NOT be duplicate id:1, must be failure for id:2
        assert_eq!(r2["id"], 2);
        assert_eq!(r2["error"]["code"], -32000);

        drop(stdin_tx);
        bridge_ok.await.unwrap().unwrap();
        srv_ok.await.unwrap();
    }

    #[tokio::test]
    async fn bridge_rejects_cross_origin_redirect() {
        let target_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_addr = target_listener.local_addr().unwrap();
        let target_hit = Arc::new(AtomicBool::new(false));
        let target_hit_srv = target_hit.clone();
        let target_srv = tokio::spawn(async move {
            if let Ok((mut s, _)) = target_listener.accept().await {
                target_hit_srv.store(true, Ordering::SeqCst);
                let _ = s
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            }
        });

        let origin_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin_addr = origin_listener.local_addr().unwrap();
        let origin_srv = tokio::spawn(async move {
            let (mut s, _) = origin_listener.accept().await.unwrap();
            let _ = read_http_request(&mut s).await;
            let resp = format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{}/steal\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                target_addr
            );
            s.write_all(resp.as_bytes()).await.unwrap();
        });

        let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
        let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
        let cfg = make_config(
            format!("http://{}/mcp", origin_addr),
            BridgeTransportMode::Http,
            vec![("Authorization", "Bearer top-secret")],
        );
        let bridge = tokio::spawn(run_bridge_with_io(cfg, stdin_rx, stdout_tx));
        let mut out_reader = BufReader::new(stdout_rx);

        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
            .await
            .unwrap();
        let r1 = read_json_line(&mut out_reader).await;
        assert_eq!(r1["id"], 1);
        assert_eq!(r1["error"]["code"], -32000);
        assert!(
            !target_hit.load(Ordering::SeqCst),
            "cross-origin redirect target must never be contacted"
        );

        drop(stdin_tx);
        bridge.await.unwrap().unwrap();
        origin_srv.await.unwrap();
        target_srv.abort();
    }

    #[tokio::test]
    async fn bridge_returns_jsonrpc_error_on_http_401() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut s, _) = listener.accept().await.unwrap();
                let _ = read_http_request(&mut s).await;
                s.write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();
            }
        });

        let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
        let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
        let cfg = make_config(
            format!("http://{}/mcp", addr),
            BridgeTransportMode::Auto,
            vec![],
        );
        let bridge = tokio::spawn(run_bridge_with_io(cfg, stdin_rx, stdout_tx));
        let mut out_reader = BufReader::new(stdout_rx);

        // Notification must NOT emit any stdout output on 401
        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/ping\"}\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;

        // Request with id MUST return -32000 error
        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":\"req-401\",\"method\":\"initialize\"}\n")
            .await
            .unwrap();
        let r = read_json_line(&mut out_reader).await;
        assert_eq!(r["id"], "req-401");
        assert_eq!(r["error"]["code"], -32000);
        assert!(r["error"]["message"].as_str().unwrap().contains("401"));

        drop(stdin_tx);
        bridge.await.unwrap().unwrap();
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn bridge_concurrent_requests_and_cancellation() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let srv = tokio::spawn(async move {
            // Request 0: initialize (fast) -> transitions out of Undecided
            let (mut s0, _) = listener.accept().await.unwrap();
            let _ = read_http_request(&mut s0).await;
            let b0 =
                json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": "2025-03-26"}})
                    .to_string();
            s0.write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    b0.len(),
                    b0
                )
                .as_bytes(),
            )
            .await
            .unwrap();

            // Accept concurrent connections for slow (id=2), fast (id=3), and cancel notification
            for _ in 0..3 {
                let (mut sock, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let (_h, body) = read_http_request(&mut sock).await;
                    let Ok(val) = serde_json::from_str::<Value>(&body) else {
                        return;
                    };
                    let id = val.get("id").cloned();
                    if id == Some(json!(2)) {
                        tokio::time::sleep(Duration::from_millis(220)).await;
                        let resp = json!({"jsonrpc": "2.0", "id": 2, "result": {"slow": true}})
                            .to_string();
                        let _ = sock
                            .write_all(
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                    resp.len(),
                                    resp
                                )
                                .as_bytes(),
                            )
                            .await;
                    } else if id == Some(json!(3)) {
                        let resp = json!({"jsonrpc": "2.0", "id": 3, "result": {"fast": true}})
                            .to_string();
                        let _ = sock
                            .write_all(
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                    resp.len(),
                                    resp
                                )
                                .as_bytes(),
                            )
                            .await;
                    } else {
                        let _ = sock
                            .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                            .await;
                    }
                });
            }
        });

        let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
        let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
        let cfg = make_config(
            format!("http://{}/mcp", addr),
            BridgeTransportMode::Auto,
            vec![],
        );
        let bridge = tokio::spawn(run_bridge_with_io(cfg, stdin_rx, stdout_tx));
        let mut out_reader = BufReader::new(stdout_rx);

        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
            .await
            .unwrap();
        assert_eq!(read_json_line(&mut out_reader).await["id"], 1);

        // Send slow id=2, then fast id=3 immediately -> id=3 must return BEFORE id=2
        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\"}\n")
            .await
            .unwrap();
        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/list\"}\n")
            .await
            .unwrap();
        let r3 = read_json_line(&mut out_reader).await;
        assert_eq!(r3["id"], 3);
        assert_eq!(r3["result"]["fast"], true);

        // Cancel id=2 before its 220ms response returns -> late response must NEVER be emitted
        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":2}}\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(280)).await;

        drop(stdin_tx);
        bridge.await.unwrap().unwrap();
        let mut leftover = String::new();
        out_reader.read_to_string(&mut leftover).await.unwrap();
        assert!(
            leftover.trim().is_empty(),
            "cancelled request leaked output: {}",
            leftover
        );
        srv.await.unwrap();
    }

    #[tokio::test]
    async fn bridge_exits_cleanly_on_stdin_eof_and_broken_stdout() {
        // 1. Stdin EOF cancels open Legacy SSE & hanging request and exits cleanly with Ok(())
        let listener1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr1 = listener1.local_addr().unwrap();
        let (sse_dropped_tx, sse_dropped_rx) = oneshot::channel::<()>();

        let srv1 = tokio::spawn(async move {
            let (mut s_sse, _) = listener1.accept().await.unwrap();
            let _ = read_http_request(&mut s_sse).await;
            s_sse
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /msg\n\n")
                .await
                .unwrap();

            let (mut s_post, _) = listener1.accept().await.unwrap();
            let _ = read_http_request(&mut s_post).await;
            s_post
                .write_all(
                    b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .await
                .unwrap();

            let mut buf = [0u8; 64];
            let _ = s_sse.read(&mut buf).await;
            let _ = sse_dropped_tx.send(());
        });

        let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
        let (stdout_tx, _stdout_rx) = tokio::io::duplex(4096);
        let cfg1 = make_config(
            format!("http://{}/sse", addr1),
            BridgeTransportMode::Sse,
            vec![],
        );
        let bridge1 = tokio::spawn(run_bridge_with_io(cfg1, stdin_rx, stdout_tx));
        stdin_tx
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(stdin_tx);
        let res1 = tokio::time::timeout(Duration::from_secs(2), bridge1)
            .await
            .expect("bridge hung after stdin EOF")
            .unwrap();
        assert!(
            res1.is_ok(),
            "expected Ok(()) on stdin EOF, got: {:?}",
            res1
        );
        let _ = tokio::time::timeout(Duration::from_secs(2), sse_dropped_rx)
            .await
            .expect("background SSE connection was not cancelled on EOF");
        srv1.abort();

        // 2. Broken stdout exits promptly with Err
        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let srv2 = tokio::spawn(async move {
            let (mut s, _) = listener2.accept().await.unwrap();
            let _ = read_http_request(&mut s).await;
            let body = json!({"jsonrpc": "2.0", "id": 1, "result": {}}).to_string();
            let _ = s
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .as_bytes(),
                )
                .await;
        });

        let (mut stdin_tx2, stdin_rx2) = tokio::io::duplex(4096);
        let (stdout_tx2, stdout_rx2) = tokio::io::duplex(4096);
        drop(stdout_rx2); // break stdout pipe
        let cfg2 = make_config(
            format!("http://{}/mcp", addr2),
            BridgeTransportMode::Http,
            vec![],
        );
        let bridge2 = tokio::spawn(run_bridge_with_io(cfg2, stdin_rx2, stdout_tx2));
        stdin_tx2
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
            .await
            .unwrap();
        let res2 = tokio::time::timeout(Duration::from_secs(2), bridge2)
            .await
            .expect("bridge hung on broken stdout")
            .unwrap();
        assert!(res2.is_err(), "expected Err on broken stdout");
        srv2.abort();

        // 3. Oversized frame returns -32700 and continues processing next valid frame
        let listener3 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr3 = listener3.local_addr().unwrap();
        let srv3 = tokio::spawn(async move {
            let (mut s, _) = listener3.accept().await.unwrap();
            let _ = read_http_request(&mut s).await;
            let body = json!({"jsonrpc": "2.0", "id": 9, "result": {"ok": true}}).to_string();
            let _ = s
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .as_bytes(),
                )
                .await;
        });
        let (mut stdin_tx3, stdin_rx3) = tokio::io::duplex(4096);
        let (stdout_tx3, stdout_rx3) = tokio::io::duplex(4096);
        let cfg3 = make_config(
            format!("http://{}/mcp", addr3),
            BridgeTransportMode::Http,
            vec![],
        );
        let bridge3 = tokio::spawn(run_bridge_with_io_and_limits(
            cfg3,
            stdin_rx3,
            stdout_tx3,
            Duration::from_secs(5),
            64,
        ));
        let mut out3 = BufReader::new(stdout_rx3);
        let big = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"{}\"}}\n",
            "x".repeat(100)
        );
        stdin_tx3.write_all(big.as_bytes()).await.unwrap();
        let err3 = read_json_line(&mut out3).await;
        assert_eq!(err3["error"]["code"], -32700);
        stdin_tx3
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"ping\"}\n")
            .await
            .unwrap();
        let ok3 = read_json_line(&mut out3).await;
        assert_eq!(ok3["id"], 9);
        assert_eq!(ok3["result"]["ok"], true);
        drop(stdin_tx3);
        bridge3.await.unwrap().unwrap();
        srv3.await.unwrap();
    }
}
