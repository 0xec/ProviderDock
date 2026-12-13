//! Usage accounting: token/sec, cost estimation, and the persisted usage row.

use crate::gateway::router::RouteResolution;
use crate::modelsdev::ModelsDev;
use crate::protocol::ir as effort_log;
use crate::protocol::{cache_hit_percent, estimate_cost, total_input_tokens, Pricing, Usage};
use crate::state::AppState;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Instant;

pub(super) fn format_error_body(raw: &[u8]) -> String {
    let trimmed = String::from_utf8_lossy(raw).trim().to_string();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(v) = serde_json::from_str::<Value>(&trimmed) {
        return serde_json::to_string_pretty(&v).unwrap_or(trimmed);
    }
    if trimmed.len() > 16384 {
        let mut end = 16384;
        while end > 0 && !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        return format!("{}\n... [truncated]", &trimmed[..end]);
    }
    trimmed
}

/// Compute output tokens/sec.
///
/// For streaming responses, subtract TTFT only when multiple chunks arrived and
/// the post-TTFT window is at least 100ms; otherwise the stream was likely buffered
/// upstream or delivered in a single burst, so fall back to `total_ms`.
pub(super) fn compute_tps(
    output_tokens: i64,
    total_ms: i64,
    ttft_ms: i64,
    is_stream: bool,
    chunk_count: usize,
) -> Option<i64> {
    if output_tokens <= 0 {
        return Some(0);
    }
    let total_ms = total_ms.max(1);
    let effective_ms = if is_stream && chunk_count > 1 && ttft_ms >= 0 && total_ms > ttft_ms {
        let gen_ms = total_ms - ttft_ms;
        if gen_ms >= 100 {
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
    chunk_count: usize,
    error_body: String,
) {
    let total_ms = (start.elapsed().as_millis() as i64).max(1);
    let ttft = if ttft_ms >= 0 { ttft_ms } else { total_ms };
    let tps = compute_tps(
        usage.output_tokens,
        total_ms,
        ttft_ms,
        is_stream,
        chunk_count,
    );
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
        usage.input_tokens,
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
        "providerdock.gateway",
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

#[cfg(test)]
mod tests {
    use super::compute_tps;

    #[test]
    fn normal_streaming_subtracts_ttft() {
        // 5.2s total, 1.2s TTFT => 4.0s generation => 200 / 4.0 = 50 tok/s
        assert_eq!(compute_tps(200, 5200, 1200, true, 40), Some(50));
    }

    #[test]
    fn single_chunk_streaming_falls_back_to_total_ms() {
        // Upstream buffered whole SSE into 1 chunk: 8.0s total, 7.995s TTFT => use 8.0s => 150 tok/s
        assert_eq!(compute_tps(1200, 8000, 7995, true, 1), Some(150));
    }

    #[test]
    fn burst_multi_chunk_streaming_falls_back_to_total_ms() {
        // Multiple chunks flushed within 10ms after 8s wait => use 8.0s => 150 tok/s
        assert_eq!(compute_tps(1200, 8000, 7990, true, 3), Some(150));
    }

    #[test]
    fn non_streaming_uses_total_ms() {
        assert_eq!(compute_tps(400, 4000, 4000, false, 0), Some(100));
    }

    #[test]
    fn instant_cached_response_returns_none() {
        assert_eq!(compute_tps(1500, 10, 10, false, 0), None);
    }

    #[test]
    fn zero_output_tokens_returns_zero() {
        assert_eq!(compute_tps(0, 1000, 500, true, 1), Some(0));
    }
}
