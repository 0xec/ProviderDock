//! Usage accounting: token/sec, cost estimation, and the persisted usage row.

use crate::gateway::router::RouteResolution;
use crate::modelsdev::ModelsDev;
use crate::protocol::ir as effort_log;
use crate::gateway::GatewayHost;
use crate::protocol::{cache_hit_percent, estimate_cost, total_input_tokens, Pricing, Usage};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Instant;

pub(super) fn format_body(raw: &[u8]) -> String {
    const MAX_LEN: usize = 65536;
    let trimmed = String::from_utf8_lossy(raw).trim().to_string();
    if trimmed.is_empty() {
        return String::new();
    }
    let formatted = if let Ok(v) = serde_json::from_str::<Value>(&trimmed) {
        serde_json::to_string_pretty(&v).unwrap_or(trimmed)
    } else {
        trimmed
    };
    if formatted.len() > MAX_LEN {
        let mut end = MAX_LEN;
        while end > 0 && !formatted.is_char_boundary(end) {
            end -= 1;
        }
        return format!("{}\n... [truncated]", &formatted[..end]);
    }
    formatted
}

/// Compute output tokens/sec.
///
/// For streaming responses, subtract TTFT only when:
/// 1. Hidden reasoning tokens were not accumulated before TTFT (i.e. either no
///    `reasoning_tokens` were reported, or reasoning deltas actually streamed);
/// 2. Multiple chunks/deltas arrived (`chunk_count >= 3`) over at least 300ms;
/// 3. The chunk density does not look like an upstream buffered burst
///    (e.g. >50 tokens/chunk on average for responses >= 100 tokens).
///
/// Otherwise fall back to `total_ms` (end-to-end throughput) to avoid inflated speeds.
pub(super) fn compute_tps(
    output_tokens: i64,
    reasoning_tokens: i64,
    total_ms: i64,
    ttft_ms: i64,
    is_stream: bool,
    chunk_count: usize,
    has_reasoning_stream: bool,
) -> Option<i64> {
    if output_tokens <= 0 {
        return Some(0);
    }
    let total_ms = total_ms.max(1);
    let has_hidden_reasoning = reasoning_tokens > 0 && !has_reasoning_stream;
    let looks_buffered_burst =
        output_tokens >= 100 && output_tokens > (chunk_count as i64).saturating_mul(50);

    let effective_ms = if is_stream
        && !has_hidden_reasoning
        && !looks_buffered_burst
        && chunk_count >= 3
        && ttft_ms >= 0
        && total_ms > ttft_ms
    {
        let gen_ms = total_ms - ttft_ms;
        if gen_ms >= 300 {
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
pub(super) fn record_usage(
    app: &dyn GatewayHost,
    models_dev: &Arc<ModelsDev>,
    route: &RouteResolution,
    model_id: &str,
    incoming_model: &str,
    session_id: &str,
    thinking_effort: &str,
    usage: Usage,
    status: u16,
    is_http_error: bool,
    start: Instant,
    ttft_ms: i64,
    is_stream: bool,
    chunk_count: usize,
    has_reasoning_stream: bool,
    has_live_token_samples: bool,
    error_body: String,
    request_body: String,
) {
    let total_ms = (start.elapsed().as_millis() as i64).max(1);
    let ttft = if ttft_ms >= 0 { ttft_ms } else { total_ms };
    let tps = compute_tps(
        usage.output_tokens,
        usage.reasoning_tokens,
        total_ms,
        ttft_ms,
        is_stream,
        chunk_count,
        has_reasoning_stream,
    );
    if !is_http_error && !has_live_token_samples {
        if let Some(tps_val) = tps {
            if tps_val > 0 {
                let dur_ms = if is_stream && ttft_ms >= 0 && total_ms > ttft_ms {
                    total_ms - ttft_ms
                } else {
                    total_ms
                };
                app.record_completed_tps(tps_val, dur_ms);
            }
        }
    }
    let total_input = total_input_tokens(&usage);
    let hit_pct = cache_hit_percent(&usage);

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
        let sub_prov = route
            .sub
            .as_ref()
            .map(|s| s.provider_id.as_str())
            .unwrap_or("");
        let looked = if !sub_prov.is_empty() {
            models_dev
                .lookup_for_provider(sub_prov, model_id)
                .map(|(_, m)| m)
                .or_else(|| {
                    if incoming_model.is_empty() {
                        None
                    } else {
                        models_dev
                            .lookup_for_provider(sub_prov, incoming_model)
                            .map(|(_, m)| m)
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
    if let Some(report) = effort_log::context_report(
        total_input,
        usage.output_tokens,
        route.model_spec.context_limit_k,
    ) {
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
            "sessionId": session_id,
            "effort": thinking_effort,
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
            "requestBody": request_body,
        });
        app.record_usage(entry);
    }
    crate::logger::info(
        "providerdock.gateway",
        &format!(
            "Completed: agent={} model={} httpStatus={} totalMs={} ttftMs={} in={} out={} reasoning={} cacheRead={} error={}",
            route.agent_id,
            model_id,
            status,
            total_ms,
            ttft_ms,
            usage.input_tokens,
            usage.output_tokens,
            usage.reasoning_tokens,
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
        assert_eq!(compute_tps(200, 0, 5200, 1200, true, 40, false), Some(50));
    }

    #[test]
    fn single_chunk_streaming_falls_back_to_total_ms() {
        // Upstream buffered whole SSE into 1 chunk: 8.0s total, 7.995s TTFT => use 8.0s => 150 tok/s
        assert_eq!(compute_tps(1200, 0, 8000, 7995, true, 1, false), Some(150));
    }

    #[test]
    fn burst_multi_chunk_streaming_falls_back_to_total_ms() {
        // Multiple chunks flushed within 10ms after 8s wait => use 8.0s => 150 tok/s
        assert_eq!(compute_tps(1200, 0, 8000, 7990, true, 3, false), Some(150));
    }

    #[test]
    fn buffered_multi_chunk_over_100ms_falls_back_to_total_ms() {
        // Upstream buffered and flushed 500 tokens in 250ms across 4 chunks after 7.75s wait
        // => use 8.0s => 63 tok/s (not 2000 tok/s)
        assert_eq!(compute_tps(500, 0, 8000, 7750, true, 4, false), Some(63));
    }

    #[test]
    fn high_tokens_per_chunk_burst_falls_back_to_total_ms() {
        // 1000 tokens flushed in 500ms across only 5 chunks (200 tok/chunk) => buffered burst
        // => use 10.0s => 100 tok/s (not 2000 tok/s)
        assert_eq!(compute_tps(1000, 0, 10000, 9500, true, 5, false), Some(100));
    }

    #[test]
    fn hidden_reasoning_tokens_falls_back_to_total_ms() {
        // 15s hidden thinking (1500 reasoning tokens) + 2s visible text (200 tokens)
        // => use 17.0s => 100 tok/s (not 1700 / 2.0 = 850 tok/s)
        assert_eq!(
            compute_tps(1700, 1500, 17000, 15000, true, 40, false),
            Some(100)
        );
    }

    #[test]
    fn streamed_reasoning_tokens_subtracts_ttft() {
        // Reasoning deltas actually streamed starting at 1.5s => 1700 / 15.5s = 110 tok/s
        assert_eq!(
            compute_tps(1700, 1500, 17000, 1500, true, 200, true),
            Some(110)
        );
    }

    #[test]
    fn non_streaming_uses_total_ms() {
        assert_eq!(compute_tps(400, 0, 4000, 4000, false, 0, false), Some(100));
    }

    #[test]
    fn instant_cached_response_returns_none() {
        assert_eq!(compute_tps(1500, 0, 10, 10, false, 0, false), None);
    }

    #[test]
    fn zero_output_tokens_returns_zero() {
        assert_eq!(compute_tps(0, 0, 1000, 500, true, 1, false), Some(0));
    }
}
