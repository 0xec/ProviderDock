//! Remote probing: Streamable HTTP and legacy SSE transports.

use super::jsonrpc::{initialize_request_payload, parse_initialize_response, InitParseOutcome};
use super::util::compact_snippet;
use crate::agents::config_io::{extract_http_url, m_headers};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, CONTENT_TYPE};
use serde_json::Value;

// ---------- Remote HTTP / SSE probing ----------

enum StreamableError {
    Auth(String),
    FallbackEligible(String),
    Terminal(String),
}

use crate::ops::mcp_bridge::{build_http_client, read_http_bytes_bounded, same_origin};

const MAX_PROBE_BODY_BYTES: usize = 4 * 1024 * 1024;
const RESERVED_HEADERS: &[&str] = &[
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "content-type",
    "accept",
];

fn build_custom_headers(entry: &Value) -> Result<HeaderMap, String> {
    let mut map = HeaderMap::new();
    if let Some(obj) = m_headers(entry).as_object() {
        for (k, v) in obj {
            let trimmed = k.trim();
            if RESERVED_HEADERS.contains(&trimmed.to_ascii_lowercase().as_str()) {
                return Err(format!("不允许覆盖保留请求头: {}", trimmed));
            }
            let name = HeaderName::from_bytes(trimmed.as_bytes())
                .map_err(|_| format!("请求头名称非法: {}", k))?;
            let val_str = v.as_str().unwrap_or("");
            let val = HeaderValue::from_str(val_str)
                .map_err(|_| format!("请求头「{}」的值包含非法字符", k))?;
            map.insert(name, val);
        }
    }
    Ok(map)
}

pub(crate) const DEFAULT_MAX_SSE_EVENT_BYTES: usize = 16 * 1024 * 1024;

pub(crate) struct SseBuffer {
    buf: Vec<u8>,
    pending_cr: bool,
    first_line_done: bool,
    current_event: String,
    current_data: Vec<String>,
    current_event_bytes: usize,
    max_event_bytes: usize,
}

impl Default for SseBuffer {
    fn default() -> Self {
        Self::with_max_event_bytes(DEFAULT_MAX_SSE_EVENT_BYTES)
    }
}

impl SseBuffer {
    pub(crate) fn with_max_event_bytes(max_event_bytes: usize) -> Self {
        Self {
            buf: Vec::new(),
            pending_cr: false,
            first_line_done: false,
            current_event: String::new(),
            current_data: Vec::new(),
            current_event_bytes: 0,
            max_event_bytes,
        }
    }

    fn process_line(
        &mut self,
        mut line: String,
        events: &mut Vec<(String, String)>,
    ) -> Result<(), String> {
        if !self.first_line_done {
            self.first_line_done = true;
            if let Some(stripped) = line.strip_prefix('\u{feff}') {
                line = stripped.to_string();
            }
        }
        if line.is_empty() {
            if !self.current_data.is_empty() {
                let ev_name = if self.current_event.is_empty() {
                    "message".to_string()
                } else {
                    std::mem::take(&mut self.current_event)
                };
                let data = std::mem::take(&mut self.current_data).join("\n");
                self.current_event_bytes = 0;
                events.push((ev_name, data));
            } else {
                self.current_event.clear();
                self.current_event_bytes = 0;
            }
            return Ok(());
        }
        if line.starts_with(':') {
            return Ok(());
        }
        if let Some(rest) = line.strip_prefix("event:") {
            let ev = rest.trim().to_string();
            self.current_event_bytes = self.current_event_bytes.saturating_add(ev.len());
            if self.current_event_bytes > self.max_event_bytes {
                self.reset_state();
                return Err(format!(
                    "SSE 事件大小超过上限（{} 字节）",
                    self.max_event_bytes
                ));
            }
            self.current_event = ev;
        } else if let Some(rest) = line.strip_prefix("data:") {
            let d = rest.strip_prefix(' ').unwrap_or(rest).to_string();
            let add_bytes = d.len() + usize::from(!self.current_data.is_empty());
            self.current_event_bytes = self.current_event_bytes.saturating_add(add_bytes);
            if self.current_event_bytes > self.max_event_bytes {
                self.reset_state();
                return Err(format!(
                    "SSE 事件大小超过上限（{} 字节）",
                    self.max_event_bytes
                ));
            }
            self.current_data.push(d);
        }
        Ok(())
    }

    fn reset_state(&mut self) {
        self.buf.clear();
        self.pending_cr = false;
        self.current_event.clear();
        self.current_data.clear();
        self.current_event_bytes = 0;
    }

    pub(crate) fn push_bytes(&mut self, bytes: &[u8]) -> Result<Vec<(String, String)>, String> {
        let mut events = Vec::new();
        let mut idx = 0;

        if self.pending_cr {
            self.pending_cr = false;
            if bytes.first() == Some(&b'\n') {
                idx = 1;
            }
        }

        while idx < bytes.len() {
            let rem = &bytes[idx..];
            if let Some(pos) = rem.iter().position(|&b| b == b'\n' || b == b'\r') {
                let seg = &rem[..pos];
                if self.buf.len().saturating_add(seg.len()) > self.max_event_bytes {
                    self.reset_state();
                    return Err(format!(
                        "SSE 单行大小超过上限（{} 字节）",
                        self.max_event_bytes
                    ));
                }
                self.buf.extend_from_slice(seg);
                let raw_line = std::mem::take(&mut self.buf);
                let line = String::from_utf8_lossy(&raw_line).into_owned();
                let delim = rem[pos];
                idx += pos + 1;
                if delim == b'\r' {
                    if idx < bytes.len() {
                        if bytes[idx] == b'\n' {
                            idx += 1;
                        }
                    } else {
                        self.pending_cr = true;
                    }
                }
                self.process_line(line, &mut events)?;
            } else {
                if self.buf.len().saturating_add(rem.len()) > self.max_event_bytes {
                    self.reset_state();
                    return Err(format!(
                        "SSE 单行大小超过上限（{} 字节）",
                        self.max_event_bytes
                    ));
                }
                self.buf.extend_from_slice(rem);
                break;
            }
        }

        Ok(events)
    }
}

async fn read_sse_initialize_from_response(
    mut resp: reqwest::Response,
) -> Result<(Option<String>, Option<String>), String> {
    let mut sse = SseBuffer::default();
    loop {
        match resp.chunk().await {
            Ok(Some(bytes)) => {
                for (_ev, data) in sse.push_bytes(&bytes)? {
                    if let Ok(val) = serde_json::from_str::<Value>(data.trim()) {
                        if let Some(res) = parse_initialize_response(&val) {
                            return res;
                        }
                    }
                }
            }
            Ok(None) => {
                return Err("SSE 数据流结束但未收到 MCP 初始化响应".to_string());
            }
            Err(e) => {
                return Err(format!("读取 SSE 响应失败: {}", e));
            }
        }
    }
}

async fn try_streamable_http(
    client: &reqwest::Client,
    url: &reqwest::Url,
    headers: &HeaderMap,
) -> Result<(Option<String>, Option<String>), StreamableError> {
    let mut req = client
        .post(url.clone())
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json, text/event-stream")
        .json(&initialize_request_payload());
    for (k, v) in headers {
        req = req.header(k, v);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| StreamableError::Terminal(format!("请求失败: {}", e.without_url())))?;
    let status = resp.status();
    let code = status.as_u16();
    if code == 401 || code == 403 {
        return Err(StreamableError::Auth(format!(
            "鉴权失败 (HTTP {})，请检查请求头或授权状态",
            code
        )));
    }
    if matches!(code, 400 | 404 | 405 | 415 | 501) {
        return Err(StreamableError::FallbackEligible(format!("HTTP {}", code)));
    }
    if !status.is_success() {
        let body = read_http_bytes_bounded(resp, 64 * 1024)
            .await
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        let snippet = compact_snippet(&body);
        return Err(StreamableError::Terminal(if snippet.is_empty() {
            format!("服务端返回 HTTP {}", code)
        } else {
            format!("HTTP {}: {}", code, snippet)
        }));
    }

    let is_sse = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|ct| ct.to_ascii_lowercase().contains("text/event-stream"))
        .unwrap_or(false);

    if is_sse {
        return read_sse_initialize_from_response(resp)
            .await
            .map_err(StreamableError::Terminal);
    }

    let raw_bytes = read_http_bytes_bounded(resp, MAX_PROBE_BODY_BYTES)
        .await
        .map_err(StreamableError::Terminal)?;
    let text = String::from_utf8_lossy(&raw_bytes);
    let val: Value = serde_json::from_str(text.trim())
        .map_err(|_| StreamableError::Terminal("服务端未返回有效 JSON-RPC 响应".to_string()))?;
    match parse_initialize_response(&val) {
        Some(Ok(ok)) => Ok(ok),
        Some(Err(e)) => Err(StreamableError::Terminal(e)),
        None => Err(StreamableError::Terminal(
            "响应缺少有效的 MCP initialize 结果".to_string(),
        )),
    }
}

async fn try_legacy_sse(
    client: &reqwest::Client,
    url: &reqwest::Url,
    headers: &HeaderMap,
) -> Result<(Option<String>, Option<String>), String> {
    let mut req = client.get(url.clone()).header(ACCEPT, "text/event-stream");
    for (k, v) in headers {
        req = req.header(k, v);
    }
    let mut sse_resp = req
        .send()
        .await
        .map_err(|e| format!("SSE 连接失败: {}", e.without_url()))?;
    let status = sse_resp.status();
    let code = status.as_u16();
    if code == 401 || code == 403 {
        return Err(format!("鉴权失败 (HTTP {})，请检查请求头或授权状态", code));
    }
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
        return Err("服务端未返回 text/event-stream 响应".to_string());
    }

    let mut sse = SseBuffer::default();
    let mut endpoint_url: Option<reqwest::Url> = None;
    let mut early_result: InitParseOutcome = None;

    while endpoint_url.is_none() {
        match sse_resp.chunk().await {
            Ok(Some(bytes)) => {
                for (ev, data) in sse.push_bytes(&bytes)? {
                    if ev == "endpoint" {
                        let ep = data.trim();
                        if !ep.is_empty() {
                            let resolved = url
                                .join(ep)
                                .map_err(|e| format!("解析 SSE endpoint 地址失败: {}", e))?;
                            if !same_origin(url, &resolved) {
                                return Err("SSE endpoint 跨域，已拒绝以防凭据泄露".to_string());
                            }
                            endpoint_url = Some(resolved);
                        }
                    } else if let Ok(val) = serde_json::from_str::<Value>(data.trim()) {
                        if let Some(res) = parse_initialize_response(&val) {
                            early_result = Some(res);
                        }
                    }
                }
            }
            Ok(None) => return Err("SSE 连接在发送 endpoint 事件前已关闭".to_string()),
            Err(e) => return Err(format!("读取 SSE 事件失败: {}", e)),
        }
    }

    if let Some(res) = early_result {
        return res;
    }

    let post_url = endpoint_url.expect("endpoint_url verified non-none");
    let mut post_req = client
        .post(post_url)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json, text/event-stream")
        .json(&initialize_request_payload());
    for (k, v) in headers {
        post_req = post_req.header(k, v);
    }

    let post_resp = post_req
        .send()
        .await
        .map_err(|e| format!("发送初始化请求失败: {}", e.without_url()))?;
    let post_status = post_resp.status();
    let post_code = post_status.as_u16();
    if post_code == 401 || post_code == 403 {
        return Err(format!(
            "鉴权失败 (HTTP {})，请检查请求头或授权状态",
            post_code
        ));
    }
    if !post_status.is_success() {
        return Err(format!("初始化请求返回 HTTP {}", post_code));
    }

    let post_ct = post_resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if post_ct.contains("text/event-stream") {
        return read_sse_initialize_from_response(post_resp).await;
    }

    let post_body = read_http_bytes_bounded(post_resp, MAX_PROBE_BODY_BYTES)
        .await
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    if let Ok(val) = serde_json::from_str::<Value>(post_body.trim()) {
        if let Some(res) = parse_initialize_response(&val) {
            return res;
        }
    }

    // Legacy SSE normally replies 202 Accepted to POST and pushes JSON-RPC over GET SSE stream.
    loop {
        match sse_resp.chunk().await {
            Ok(Some(bytes)) => {
                for (_ev, data) in sse.push_bytes(&bytes)? {
                    if let Ok(val) = serde_json::from_str::<Value>(data.trim()) {
                        if let Some(res) = parse_initialize_response(&val) {
                            return res;
                        }
                    }
                }
            }
            Ok(None) => return Err("SSE 连接结束但未收到 MCP 初始化响应".to_string()),
            Err(e) => return Err(format!("读取 SSE 初始化响应失败: {}", e)),
        }
    }
}

fn is_blocked_probe_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_link_local() || v4.is_unspecified() || v4.is_multicast()
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_probe_ip(std::net::IpAddr::V4(mapped));
            }
            v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

async fn validate_probe_target(url: &reqwest::Url) -> Result<(), String> {
    crate::net_guard::validate_http_endpoint_url(url.as_str(), "远程 MCP URL")?;
    let host = url
        .host_str()
        .ok_or_else(|| "远程 MCP URL 缺少主机名".to_string())?;
    let lower = host
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "metadata.google.internal" | "metadata.goog" | "metadata"
    ) {
        return Err("不允许探测云元数据地址".into());
    }
    let port = url.port_or_known_default().unwrap_or(443);
    if let Ok(ip) = lower.parse::<std::net::IpAddr>() {
        if is_blocked_probe_ip(ip) {
            return Err(format!("不允许探测该地址: {}", ip));
        }
        return Ok(());
    }
    let addrs: Vec<_> = tokio::net::lookup_host((lower.as_str(), port))
        .await
        .map_err(|e| format!("解析远程 MCP 主机失败: {}", e))?
        .collect();
    if addrs.is_empty() {
        return Err("远程 MCP 主机未解析到任何地址".into());
    }
    for addr in addrs {
        if is_blocked_probe_ip(addr.ip()) {
            return Err(format!("远程 MCP 主机解析到受限地址: {}", addr.ip()));
        }
    }
    Ok(())
}

pub(super) async fn probe_remote(
    entry: &Value,
    transport: &str,
) -> Result<(Option<String>, Option<String>), String> {
    let raw_url = extract_http_url(transport);
    let url = reqwest::Url::parse(&raw_url).map_err(|e| format!("服务器 URL 无效: {}", e))?;
    validate_probe_target(&url).await?;
    let headers = build_custom_headers(entry)?;
    let client = build_http_client(&url)?;

    let lower_t = transport.trim().to_ascii_lowercase();
    let prefer_legacy_sse = lower_t.starts_with("sse ")
        || lower_t.starts_with("sse:")
        || url.path().trim_end_matches('/').ends_with("/sse");

    if prefer_legacy_sse {
        match try_legacy_sse(&client, &url, &headers).await {
            Ok(ok) => Ok(ok),
            Err(sse_err) => {
                if sse_err.starts_with("鉴权失败") {
                    return Err(sse_err);
                }
                match try_streamable_http(&client, &url, &headers).await {
                    Ok(ok) => Ok(ok),
                    Err(StreamableError::Auth(e)) => Err(e),
                    Err(_) => Err(sse_err),
                }
            }
        }
    } else {
        match try_streamable_http(&client, &url, &headers).await {
            Ok(ok) => Ok(ok),
            Err(StreamableError::Auth(e)) | Err(StreamableError::Terminal(e)) => Err(e),
            Err(StreamableError::FallbackEligible(http_err)) => {
                match try_legacy_sse(&client, &url, &headers).await {
                    Ok(ok) => Ok(ok),
                    Err(sse_err) if sse_err.starts_with("鉴权失败") => Err(sse_err),
                    Err(sse_err) => Err(format!("{} / {}", http_err, sse_err)),
                }
            }
        }
    }
}
