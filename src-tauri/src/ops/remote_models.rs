//! Remote model catalog: fetch a subscription's `/models` list and parse the
//! vendor-specific payload into `ModelSpec`s.

use crate::model::{ModelSpec, SubscriptionAccount, WireProtocol};
use crate::providers;
use serde::Serialize;
use serde_json::Value;

use std::sync::OnceLock;
use std::time::{Duration, Instant};

const MAX_REMOTE_MODELS_BYTES: usize = 10 * 1024 * 1024;

/// 订阅连通性探测结果：用于添加/编辑对话框在保存前校验 Token 与 Base URL。
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionTestResult {
    pub ok: bool,
    pub message: String,
    pub latency_ms: u64,
    pub http_status: Option<u16>,
}

struct ModelsHttpResponse {
    status: reqwest::StatusCode,
    body: String,
    latency_ms: u64,
}

fn shared_models_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn shared_status_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(4))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

fn build_models_url(base: &str, proto: WireProtocol) -> Result<String, String> {
    crate::net_guard::validate_http_endpoint_url(base, "Endpoint")?;
    let mut parsed = reqwest::Url::parse(base).map_err(|e| format!("Endpoint URL 无效: {e}"))?;
    let path_trim = parsed.path().trim_end_matches('/');
    let suffix = if path_trim.is_empty()
        || path_trim == "/"
        || (proto == WireProtocol::Anthropic && !path_trim.ends_with("/v1"))
    {
        "/v1/models"
    } else {
        "/models"
    };
    let next_path = format!("{}{}", parsed.path().trim_end_matches('/'), suffix);
    parsed.set_path(&next_path);
    Ok(parsed.to_string())
}

async fn read_body_bounded(mut resp: reqwest::Response, max_bytes: usize) -> Result<String, String> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(format!("响应体超过 {} 字节限制", max_bytes));
        }
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.without_url().to_string())? {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("响应体超过 {} 字节限制", max_bytes));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

fn resolve_models_base(sub: &SubscriptionAccount) -> Result<(WireProtocol, String), String> {
    let proto = crate::agents::protocol_for_sub(Some(sub));
    let base = providers::registry()
        .get(&sub.provider_id)
        .map(|p| p.resolve_endpoint(sub, proto))
        .unwrap_or_else(|| sub.endpoint.trim().trim_end_matches('/').to_string());
    if base.is_empty() {
        return Err("请先配置 API Base URL".into());
    }
    Ok((proto, base))
}

fn describe_transport_error(err: reqwest::Error) -> String {
    let err = err.without_url();
    if err.is_timeout() {
        "无法到达服务器：连接超时".into()
    } else {
        format!("无法到达服务器：{}", err)
    }
}

async fn send_models_request(sub: &SubscriptionAccount) -> Result<ModelsHttpResponse, String> {
    send_models_request_with(sub, shared_models_client(), MAX_REMOTE_MODELS_BYTES).await
}

async fn send_models_request_with(
    sub: &SubscriptionAccount,
    client: &reqwest::Client,
    max_bytes: usize,
) -> Result<ModelsHttpResponse, String> {
    let (proto, base) = resolve_models_base(sub)?;
    let url = build_models_url(&base, proto)?;
    let stripped_key = providers::strip_bearer(&sub.api_key);
    let mut req = client.get(&url).header("Accept", "application/json");
    if proto == WireProtocol::Anthropic {
        if !stripped_key.is_empty() {
            req = req.header("x-api-key", stripped_key);
        }
        req = req.header("anthropic-version", "2023-06-01");
    } else if !stripped_key.is_empty() {
        req = req.header("Authorization", format!("Bearer {stripped_key}"));
    }
    let started = Instant::now();
    let resp = req.send().await.map_err(describe_transport_error)?;
    let status = resp.status();
    let body = read_body_bounded(resp, max_bytes).await?;
    Ok(ModelsHttpResponse {
        status,
        body,
        latency_ms: started.elapsed().as_millis() as u64,
    })
}

fn snippet(body: &str) -> String {
    body.chars().take(160).collect()
}

fn json_model_count(body: &str) -> Option<usize> {
    let root: Value = serde_json::from_str(body).ok()?;
    if let Some(arr) = root.get("data").and_then(|v| v.as_array()) {
        return Some(arr.len());
    }
    if let Some(arr) = root.as_array() {
        return Some(arr.len());
    }
    None
}

/// 用当前填写的 Token 与 Base URL 探测上游 `/models`，不写入订阅、不消耗推理额度。
pub async fn probe_remote_connection(sub: &SubscriptionAccount) -> ConnectionTestResult {
    probe_with_client(sub, shared_models_client(), MAX_REMOTE_MODELS_BYTES).await
}

/// 订阅池信号图标用的轻量探测：超时更短，避免 5 秒刷新周期被慢请求拖住。
pub async fn probe_remote_status(sub: &SubscriptionAccount) -> ConnectionTestResult {
    probe_with_client(sub, shared_status_client(), 256 * 1024).await
}

async fn probe_with_client(
    sub: &SubscriptionAccount,
    client: &reqwest::Client,
    max_bytes: usize,
) -> ConnectionTestResult {
    let token_missing = providers::strip_bearer(&sub.api_key).is_empty();
    match send_models_request_with(sub, client, max_bytes).await {
        Err(message) => ConnectionTestResult {
            ok: false,
            message,
            latency_ms: 0,
            http_status: None,
        },
        Ok(resp) => interpret_probe_response(resp, token_missing),
    }
}

fn interpret_probe_response(resp: ModelsHttpResponse, token_missing: bool) -> ConnectionTestResult {
    let status = resp.status.as_u16();
    let latency = resp.latency_ms;
    if resp.status.is_success() {
        if serde_json::from_str::<Value>(&resp.body).is_err() {
            return ConnectionTestResult {
                ok: false,
                message: format!(
                    "已连接到服务器，但 /models 返回的不是 JSON（HTTP {}），请检查 API Base URL 与接口协议",
                    status
                ),
                latency_ms: latency,
                http_status: Some(status),
            };
        }
        if token_missing {
            return ConnectionTestResult {
                ok: false,
                message: format!(
                    "服务器可达（HTTP {}，耗时 {} ms），但未填写 Token / Key，无法确认鉴权是否有效",
                    status, latency
                ),
                latency_ms: latency,
                http_status: Some(status),
            };
        }
        let extra = json_model_count(&resp.body)
            .map(|n| format!("，返回 {} 个模型", n))
            .unwrap_or_default();
        return ConnectionTestResult {
            ok: true,
            message: format!(
                "连接成功：服务器可达，Token 有效（HTTP {}，耗时 {} ms{}）",
                status, latency, extra
            ),
            latency_ms: latency,
            http_status: Some(status),
        };
    }

    let message = match status {
        401 | 403 if token_missing => {
            format!("已连接到服务器，但未填写 Token / Key（HTTP {}）", status)
        }
        401 | 403 => format!("已连接到服务器，但 Token 无效或未授权（HTTP {}）", status),
        404 | 405 => format!(
            "已连接到服务器，但未找到可用的 /models 接口（HTTP {}），请检查 API Base URL 与接口协议",
            status
        ),
        _ => {
            let detail = snippet(&resp.body);
            if detail.trim().is_empty() {
                format!("已连接到服务器，但返回 HTTP {}", status)
            } else {
                format!("已连接到服务器，但返回 HTTP {}：{}", status, detail)
            }
        }
    };
    ConnectionTestResult {
        ok: false,
        message,
        latency_ms: latency,
        http_status: Some(status),
    }
}

pub async fn fetch_remote_models(sub: &SubscriptionAccount) -> Result<Vec<ModelSpec>, String> {
    let resp = send_models_request(sub).await?;
    if !resp.status.is_success() {
        return Err(format!("HTTP {}: {}", resp.status.as_u16(), snippet(&resp.body)));
    }
    let root: Value = serde_json::from_str(&resp.body).map_err(|_| "返回不是有效 JSON".to_string())?;
    let mut models = vec![];
    if let Some(arr) = root.get("data").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(spec) = parse_remote_model_spec(item) {
                models.push(spec);
            }
        }
    }
    if models.is_empty() {
        return Err("服务端未返回可用模型列表".into());
    }
    Ok(models)
}

fn to_k_limit(raw: i64) -> i32 {
    (raw / 1000).clamp(1, i32::MAX as i64) as i32
}

fn first_positive_i64(candidates: &[Option<&Value>]) -> Option<i64> {
    for c in candidates {
        if let Some(v) = c.and_then(|v| v.as_i64()) {
            if v > 0 {
                return Some(v);
            }
        }
    }
    None
}

pub(crate) fn parse_remote_model_spec(item: &Value) -> Option<ModelSpec> {
    let id = item.get("id").and_then(|v| v.as_str())?.trim();
    if id.is_empty() {
        return None;
    }
    if let Some(kind) = item.get("type").and_then(|v| v.as_str()) {
        if !kind.eq_ignore_ascii_case("chat") && !kind.eq_ignore_ascii_case("model") {
            return None;
        }
    }

    let ctx_raw = first_positive_i64(&[
        item.get("context_length"),
        item.get("context_window"),
        item.get("max_context_length"),
        item.get("max_model_len"),
        item.get("input_token_limit"),
        item.get("limits").and_then(|l| l.get("context")),
        item.get("limit").and_then(|l| l.get("context")),
        item.get("meta").and_then(|m| m.get("context_length")),
        item.get("architecture")
            .and_then(|a| a.get("context_length")),
    ]);
    let out_raw = first_positive_i64(&[
        item.get("max_output_tokens"),
        item.get("max_completion_tokens"),
        item.get("output_token_limit"),
        item.get("max_tokens"),
        item.get("top_provider")
            .and_then(|t| t.get("max_completion_tokens")),
        item.get("limits").and_then(|l| l.get("output")),
        item.get("limit").and_then(|l| l.get("output")),
    ]);

    let ctx_k = ctx_raw.map(to_k_limit).unwrap_or(200);
    let out_k = out_raw.map(to_k_limit).unwrap_or(16);

    let mut raw_modalities: Vec<String> = vec![];
    for arr_val in [
        item.get("architecture")
            .and_then(|a| a.get("input_modalities")),
        item.get("modalities").and_then(|m| m.get("input")),
        item.get("capabilities").and_then(|c| c.get("input")),
        item.get("input_modalities"),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(arr) = arr_val.as_array() {
            for v in arr {
                if let Some(s) = v.as_str() {
                    if !s.is_empty() && !raw_modalities.iter().any(|x| x == s) {
                        raw_modalities.push(s.to_string());
                    }
                }
            }
        }
    }
    let modalities = if !raw_modalities.is_empty() {
        crate::agents::config_io::normalize_input_modalities(&raw_modalities)
    } else {
        let mut fallback = vec!["text".to_string()];
        let has_vision = item
            .get("capabilities")
            .and_then(|c| c.get("vision"))
            .and_then(|v| v.as_bool())
            .or_else(|| item.get("supports_vision").and_then(|v| v.as_bool()))
            .unwrap_or(false);
        if has_vision {
            fallback.push("image".into());
        }
        fallback
    };

    let mut reasoning_levels: Vec<String> = vec![];
    if let Some(arr) = item
        .get("reasoning_levels")
        .or_else(|| item.get("reasoning_efforts"))
        .and_then(|v| v.as_array())
    {
        for v in arr {
            if let Some(s) = v.as_str() {
                if !s.is_empty() && !reasoning_levels.iter().any(|x| x == s) {
                    reasoning_levels.push(s.to_string());
                }
            }
        }
    }

    let mut explicit_reasoning_disabled = false;
    if let Some(r) = item
        .get("capabilities")
        .and_then(|c| c.get("reasoning"))
        .and_then(|v| v.as_object())
    {
        let supported = r.get("supported").and_then(|v| v.as_bool());
        if supported == Some(false) {
            explicit_reasoning_disabled = true;
        } else {
            if let Some(arr) = r.get("effort").and_then(|v| v.as_array()) {
                for v in arr {
                    if let Some(s) = v.as_str() {
                        if !s.is_empty() && !reasoning_levels.iter().any(|x| x == s) {
                            reasoning_levels.push(s.to_string());
                        }
                    }
                }
            }
            if r.get("toggle").and_then(|v| v.as_bool()) == Some(true)
                && !reasoning_levels
                    .iter()
                    .any(|x| x.eq_ignore_ascii_case("none"))
            {
                reasoning_levels.insert(0, "none".into());
            }
            if supported == Some(true) && reasoning_levels.is_empty() {
                reasoning_levels = vec!["low".into(), "medium".into(), "high".into()];
            }
        }
    }

    if reasoning_levels.is_empty() && !explicit_reasoning_disabled {
        let has_reasoning = item
            .get("reasoning")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || item
                .get("supported_parameters")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .any(|p| matches!(p.as_str(), Some("reasoning" | "include_reasoning")))
                })
                .unwrap_or(false);
        if has_reasoning {
            reasoning_levels = vec!["low".into(), "medium".into(), "high".into()];
        }
    }
    let reasoning_levels = crate::agents::config_io::normalize_reasoning_levels(&reasoning_levels);

    let mod_refs: Vec<&str> = modalities.iter().map(|s| s.as_str()).collect();
    let r_refs: Vec<&str> = reasoning_levels.iter().map(|s| s.as_str()).collect();
    let mut spec = ModelSpec::new(id, ctx_k, out_k, &mod_refs, &r_refs);

    if let Some(cost_text) = item
        .get("cost")
        .and_then(|c| c.get("text"))
        .and_then(|v| v.as_object())
    {
        let in_price = cost_text
            .get("input")
            .and_then(|i| i.get("price"))
            .and_then(|v| v.as_f64());
        let out_price = cost_text
            .get("output")
            .and_then(|o| o.get("price"))
            .and_then(|v| v.as_f64());
        if in_price.is_some() || out_price.is_some() {
            spec.has_pricing = true;
            spec.input_cost_per_m = in_price.unwrap_or(0.0);
            spec.output_cost_per_m = out_price.unwrap_or(0.0);
            let cache_obj = cost_text
                .get("input")
                .and_then(|i| i.get("cache"))
                .and_then(|c| c.as_object());
            spec.cache_read_cost_per_m = cache_obj
                .and_then(|c| c.get("read"))
                .and_then(|v| v.as_f64())
                .unwrap_or(spec.input_cost_per_m * 0.1);
            spec.cache_write_cost_per_m = cache_obj
                .and_then(|c| c.get("write"))
                .and_then(|w| {
                    w.as_f64().or_else(|| {
                        w.as_object().and_then(|m| {
                            ["5m", "30m", "1h", "12h"]
                                .iter()
                                .find_map(|k| m.get(*k).and_then(|v| v.as_f64()))
                                .or_else(|| m.values().find_map(|v| v.as_f64()))
                        })
                    })
                })
                .unwrap_or(spec.input_cost_per_m);
        }
    }

    Some(spec)
}

// ---------- subscription save/delete ----------
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_remote_model_spec_uses_provider_limits_when_present() {
        let item = json!({
            "id": "Qwen/Qwen3.8-27B",
            "context_length": 262144,
            "max_output_tokens": 131072,
            "architecture": { "input_modalities": ["text", "image"] },
            "supported_parameters": ["reasoning"]
        });
        let spec = parse_remote_model_spec(&item).unwrap();
        assert_eq!(spec.id, "Qwen/Qwen3.8-27B");
        assert_eq!(spec.context_limit_k, 262);
        assert_eq!(spec.max_output_tokens_k, 131);
        assert_eq!(spec.input_modalities, vec!["text", "image"]);
        assert_eq!(spec.reasoning_levels, vec!["low", "medium", "high"]);

        let plain = json!({ "id": "custom-model" });
        let fallback = parse_remote_model_spec(&plain).unwrap();
        assert_eq!(fallback.context_limit_k, 200);
        assert_eq!(fallback.max_output_tokens_k, 16);
        assert_eq!(fallback.input_modalities, vec!["text"]);
        assert!(fallback.reasoning_levels.is_empty());
    }

    #[test]
    fn parse_remote_model_spec_handles_opencode_v2_mime_reasoning_pricing_and_non_chat() {
        let v2_chat = json!({
            "id": "claude-haiku-5-5",
            "type": "chat",
            "limit": { "context": 1000000, "output": 128000 },
            "modalities": {
                "input": ["text", "image/jpeg", "image/png", "image/webp", "application/pdf"],
                "output": ["text"]
            },
            "capabilities": {
                "tools": { "supported": true },
                "reasoning": {
                    "supported": true,
                    "toggle": true,
                    "effort": ["low", "high", "max"]
                }
            },
            "cost": {
                "text": {
                    "input": { "price": 1.5, "cache": { "read": 0.075, "write": { "5m": 1.875, "1h": 3.0 } } },
                    "output": { "price": 4.5 }
                }
            }
        });
        let spec = parse_remote_model_spec(&v2_chat).unwrap();
        assert_eq!(spec.input_modalities, vec!["text", "image", "pdf"]);
        assert_eq!(spec.reasoning_levels, vec!["none", "low", "high", "max"]);
        assert!(spec.has_pricing);
        assert!((spec.input_cost_per_m - 1.5).abs() < 1e-6);
        assert!((spec.output_cost_per_m - 4.5).abs() < 1e-6);
        assert!((spec.cache_read_cost_per_m - 0.075).abs() < 1e-6);
        assert!((spec.cache_write_cost_per_m - 1.875).abs() < 1e-6);

        let no_reasoning = json!({
            "id": "gpt-4o-plain",
            "type": "chat",
            "modalities": { "input": ["text", "image/png"] },
            "capabilities": { "reasoning": { "supported": false } }
        });
        let nr_spec = parse_remote_model_spec(&no_reasoning).unwrap();
        assert_eq!(nr_spec.input_modalities, vec!["text", "image"]);
        assert!(nr_spec.reasoning_levels.is_empty());

        for non_chat in ["embedding", "decision", "image", "video"] {
            let item = json!({
                "id": format!("model-{}", non_chat),
                "type": non_chat
            });
            assert!(
                parse_remote_model_spec(&item).is_none(),
                "non-chat type {} should be skipped",
                non_chat
            );
        }
    }

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
        use tokio::io::AsyncReadExt;
        let mut buf = Vec::new();
        let mut tmp = [0u8; 2048];
        loop {
            let n = stream.read(&mut tmp).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        String::from_utf8_lossy(&buf).to_string()
    }

    async fn spawn_models_server(
        expected_auth: &'static str,
        status: u16,
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::AsyncWriteExt;
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut sock).await;
            let authorized = req.lines().any(|line| {
                let lower = line.to_ascii_lowercase();
                lower == format!("authorization: bearer {expected_auth}")
                    || lower == format!("x-api-key: {expected_auth}")
            });
            let (code, payload) = if authorized {
                (status, body)
            } else {
                (401, r#"{"error":"unauthorized"}"#)
            };
            let reason = if code == 200 { "OK" } else { "ERR" };
            let resp = format!(
                "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });
        (format!("http://{addr}/v1"), handle)
    }

    fn custom_sub(endpoint: &str, api_key: &str, protocol: &str) -> SubscriptionAccount {
        SubscriptionAccount {
            provider_id: "custom".into(),
            endpoint: endpoint.into(),
            api_key: api_key.into(),
            protocol: protocol.into(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn probe_succeeds_when_token_and_models_endpoint_are_valid() {
        let (endpoint, server) = spawn_models_server(
            "good-token",
            200,
            r#"{"data":[{"id":"demo-model"}]}"#,
        )
        .await;
        let result = probe_remote_connection(&custom_sub(&endpoint, "good-token", "OpenAI Chat")).await;
        server.await.unwrap();
        assert!(result.ok, "msg={}", result.message);
        assert_eq!(result.http_status, Some(200));
        assert!(result.message.contains("Token 有效"), "msg={}", result.message);
        assert!(result.message.contains("1 个模型"), "msg={}", result.message);
    }

    #[tokio::test]
    async fn probe_reports_invalid_token_when_server_returns_401() {
        let (endpoint, server) =
            spawn_models_server("good-token", 200, r#"{"data":[{"id":"demo-model"}]}"#).await;
        let result = probe_remote_connection(&custom_sub(&endpoint, "bad-token", "OpenAI Chat")).await;
        server.await.unwrap();
        assert!(!result.ok);
        assert_eq!(result.http_status, Some(401));
        assert!(
            result.message.contains("Token 无效"),
            "msg={}",
            result.message
        );
    }

    #[tokio::test]
    async fn probe_reports_unreachable_base_url() {
        let result = probe_remote_connection(&custom_sub(
            "http://127.0.0.1:1/v1",
            "good-token",
            "OpenAI Chat",
        ))
        .await;
        assert!(!result.ok);
        assert!(
            result.message.contains("无法到达服务器"),
            "msg={}",
            result.message
        );
        assert_eq!(result.http_status, None);
    }

    #[tokio::test]
    async fn probe_sends_anthropic_auth_headers() {
        let (endpoint, server) = spawn_models_server(
            "anth-token",
            200,
            r#"{"data":[{"id":"claude-demo"}]}"#,
        )
        .await;
        // Anthropic 解析会把 /v1 剥掉后再请求 /v1/models，因此这里给不带 /v1 的根地址。
        let root = endpoint.trim_end_matches("/v1").to_string();
        let result =
            probe_remote_connection(&custom_sub(&root, "anth-token", "Anthropic")).await;
        server.await.unwrap();
        assert!(result.ok, "msg={}", result.message);
    }

    #[tokio::test]
    async fn probe_requires_token_even_if_server_is_reachable() {
        let (endpoint, server) =
            spawn_models_server("", 200, r#"{"data":[{"id":"demo-model"}]}"#).await;
        let result = probe_remote_connection(&custom_sub(&endpoint, "", "OpenAI Chat")).await;
        server.await.unwrap();
        assert!(!result.ok);
        assert!(
            result.message.contains("未填写 Token"),
            "msg={}",
            result.message
        );
    }

    #[tokio::test]
    async fn status_probe_succeeds_with_valid_token() {
        let (endpoint, server) =
            spawn_models_server("good-token", 200, r#"{"data":[{"id":"demo-model"}]}"#).await;
        let result = probe_remote_status(&custom_sub(&endpoint, "good-token", "OpenAI Chat")).await;
        server.await.unwrap();
        assert!(result.ok, "msg={}", result.message);
        assert_eq!(result.http_status, Some(200));
    }
}
