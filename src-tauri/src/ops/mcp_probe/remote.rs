//! Remote probing: Streamable HTTP and legacy SSE transports.

use super::jsonrpc::{initialize_request_payload, parse_initialize_response, InitParseOutcome};
use super::util::compact_snippet;
use crate::agents::config_io::{extract_http_url, m_headers};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, CONTENT_TYPE};
use serde_json::Value;
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);

// ---------- Remote HTTP / SSE probing ----------

enum StreamableError {
    Auth(String),
    FallbackEligible(String),
    Terminal(String),
}

fn build_custom_headers(entry: &Value) -> Result<HeaderMap, String> {
    let mut map = HeaderMap::new();
    if let Some(obj) = m_headers(entry).as_object() {
        for (k, v) in obj {
            let name = HeaderName::from_bytes(k.trim().as_bytes())
                .map_err(|_| format!("请求头名称非法: {}", k))?;
            let val_str = v.as_str().unwrap_or("");
            let val = HeaderValue::from_str(val_str)
                .map_err(|_| format!("请求头「{}」的值包含非法字符", k))?;
            map.insert(name, val);
        }
    }
    Ok(map)
}

#[derive(Default)]
struct SseBuffer {
    raw: String,
    current_event: String,
    current_data: Vec<String>,
}

impl SseBuffer {
    fn push_bytes(&mut self, bytes: &[u8]) -> Vec<(String, String)> {
        let chunk = String::from_utf8_lossy(bytes);
        self.raw.push_str(&chunk);
        let mut events = Vec::new();
        while let Some(pos) = self.raw.find('\n') {
            let mut line = self.raw[..pos].to_string();
            self.raw.drain(..=pos);
            if line.ends_with('\r') {
                line.pop();
            }
            if line.is_empty() {
                if !self.current_data.is_empty() {
                    let ev_name = if self.current_event.is_empty() {
                        "message".to_string()
                    } else {
                        std::mem::take(&mut self.current_event)
                    };
                    let data = std::mem::take(&mut self.current_data).join("\n");
                    events.push((ev_name, data));
                } else {
                    self.current_event.clear();
                }
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("event:") {
                self.current_event = rest.trim().to_string();
            } else if let Some(rest) = line.strip_prefix("data:") {
                let d = rest.strip_prefix(' ').unwrap_or(rest);
                self.current_data.push(d.to_string());
            }
        }
        events
    }
}

async fn read_sse_initialize_from_response(
    mut resp: reqwest::Response,
) -> Result<(Option<String>, Option<String>), String> {
    let mut sse = SseBuffer::default();
    loop {
        match resp.chunk().await {
            Ok(Some(bytes)) => {
                for (_ev, data) in sse.push_bytes(&bytes) {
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
        .map_err(|e| StreamableError::Terminal(format!("请求失败: {}", e)))?;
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
        let body = resp.text().await.unwrap_or_default();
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

    let text = resp
        .text()
        .await
        .map_err(|e| StreamableError::Terminal(format!("读取响应失败: {}", e)))?;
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
        .map_err(|e| format!("SSE 连接失败: {}", e))?;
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
                for (ev, data) in sse.push_bytes(&bytes) {
                    if ev == "endpoint" {
                        let ep = data.trim();
                        if !ep.is_empty() {
                            endpoint_url = Some(
                                url.join(ep)
                                    .map_err(|e| format!("解析 SSE endpoint 地址失败: {}", e))?,
                            );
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
        .map_err(|e| format!("发送初始化请求失败: {}", e))?;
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

    let post_body = post_resp.text().await.unwrap_or_default();
    if let Ok(val) = serde_json::from_str::<Value>(post_body.trim()) {
        if let Some(res) = parse_initialize_response(&val) {
            return res;
        }
    }

    // Legacy SSE normally replies 202 Accepted to POST and pushes JSON-RPC over GET SSE stream.
    loop {
        match sse_resp.chunk().await {
            Ok(Some(bytes)) => {
                for (_ev, data) in sse.push_bytes(&bytes) {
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

pub(super) async fn probe_remote(
    entry: &Value,
    transport: &str,
) -> Result<(Option<String>, Option<String>), String> {
    let raw_url = extract_http_url(transport);
    let url = reqwest::Url::parse(&raw_url).map_err(|e| format!("服务器 URL 无效: {}", e))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("仅支持 http:// 或 https:// 远程地址".to_string());
    }
    let headers = build_custom_headers(entry)?;
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {}", e))?;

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
