//! Remote model catalog: fetch a subscription's `/models` list and parse the
//! vendor-specific payload into `ModelSpec`s.

use crate::model::{ModelSpec, SubscriptionAccount, WireProtocol};
use crate::providers;
use serde_json::Value;

use std::sync::OnceLock;
use std::time::Duration;

const MAX_REMOTE_MODELS_BYTES: usize = 10 * 1024 * 1024;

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

fn build_models_url(base: &str, proto: WireProtocol) -> Result<String, String> {
    let mut parsed = reqwest::Url::parse(base).map_err(|e| format!("Endpoint URL 无效: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Endpoint 仅支持 http:// 或 https://".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Endpoint 不允许包含内嵌凭据".into());
    }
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

pub async fn fetch_remote_models(sub: &SubscriptionAccount) -> Result<Vec<ModelSpec>, String> {
    let proto = crate::agents::protocol_for_sub(Some(sub));
    let base = providers::registry()
        .get(&sub.provider_id)
        .map(|p| p.resolve_endpoint(sub, proto))
        .unwrap_or_else(|| sub.endpoint.trim().trim_end_matches('/').to_string());
    if base.is_empty() {
        return Err("请先配置 Endpoint".into());
    }
    let url = build_models_url(&base, proto)?;
    let client = shared_models_client();
    let stripped_key = providers::strip_bearer(&sub.api_key);
    let mut req = client
        .get(&url)
        .header("Accept", "application/json");
    if proto == WireProtocol::Anthropic {
        if !stripped_key.is_empty() {
            req = req.header("x-api-key", stripped_key);
        }
        req = req.header("anthropic-version", "2023-06-01");
    } else if !stripped_key.is_empty() {
        req = req.header("Authorization", format!("Bearer {stripped_key}"));
    }
    let resp = req.send().await.map_err(|e| e.without_url().to_string())?;
    let status = resp.status();
    let body = read_body_bounded(resp, MAX_REMOTE_MODELS_BYTES).await?;
    if !status.is_success() {
        let snippet: String = body.chars().take(160).collect();
        return Err(format!("HTTP {}: {}", status.as_u16(), snippet));
    }
    let root: Value = serde_json::from_str(&body).map_err(|_| "返回不是有效 JSON".to_string())?;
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
}
