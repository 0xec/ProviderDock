//! Remote probing: Streamable HTTP and legacy SSE transports.

use super::jsonrpc::{initialize_request_payload, parse_initialize_response, InitParseOutcome};
use crate::agents::config_io::{extract_http_url, m_headers};
use crate::ops::mcp_transport::{
    build_http_client, compact_snippet, read_http_bytes_bounded, same_origin, SseBuffer,
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, CONTENT_TYPE};
use serde_json::Value;

// ---------- Remote HTTP / SSE probing ----------

enum StreamableError {
    Auth(String),
    FallbackEligible(String),
    Terminal(String),
}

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
