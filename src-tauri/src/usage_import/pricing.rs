//! 本地用量费率匹配与入库行格式化。

use crate::model::{ModelSpec, SubscriptionAccount};
use crate::modelsdev::ModelsDev;
use crate::protocol::ir::{cache_hit_percent, estimate_cost, total_input_tokens, Pricing};
use crate::usage_import::LocalUsageRecord;
use chrono::Local;
use serde_json::{json, Value};

/// 费率解析结果：包含匹配到的费率以及命中的订阅名称（若有）。
pub struct ResolvedPricing {
    pub pricing: Pricing,
    pub matched_sub_name: Option<String>,
}

const EFFORT_SUFFIXES: [&str; 5] = ["-xhigh", "-medium", "-high", "-low", "-max"];

/// 剥离模型名称末尾的推理强度后缀（`-low` / `-medium` / `-high` / `-xhigh` / `-max`）。
pub fn strip_effort_suffix(model_id: &str) -> &str {
    let trimmed = model_id.trim();
    let lower = trimmed.to_ascii_lowercase();
    for suffix in EFFORT_SUFFIXES {
        if lower.ends_with(suffix) && trimmed.len() > suffix.len() {
            return &trimmed[..trimmed.len() - suffix.len()];
        }
    }
    trimmed
}

fn pricing_from_spec(spec: &ModelSpec) -> Pricing {
    Pricing {
        has_pricing: spec.has_pricing,
        input: spec.input_cost_per_m,
        output: spec.output_cost_per_m,
        cache_read: spec.cache_read_cost_per_m,
        cache_write: spec.cache_write_cost_per_m,
    }
}

fn model_id_matches(spec_id: &str, target: &str) -> bool {
    if spec_id.eq_ignore_ascii_case(target) {
        return true;
    }
    if let Some((_, short)) = spec_id.rsplit_once('/') {
        if short.eq_ignore_ascii_case(target) {
            return true;
        }
    }
    if let Some((_, short)) = target.rsplit_once('/') {
        if spec_id.eq_ignore_ascii_case(short) {
            return true;
        }
    }
    false
}

fn find_in_subs<'a>(
    subs: &'a [SubscriptionAccount],
    provider_hint: Option<&str>,
    target_model: &str,
) -> (Option<&'a SubscriptionAccount>, Option<&'a ModelSpec>) {
    let target = target_model.trim();
    if target.is_empty() {
        return (None, None);
    }

    if let Some(hint) = provider_hint.map(str::trim).filter(|s| !s.is_empty()) {
        let mut fallback_sub: Option<&SubscriptionAccount> = None;
        for sub in subs {
            let sub_match = sub.provider_id.eq_ignore_ascii_case(hint)
                || sub.name.eq_ignore_ascii_case(hint);
            if !sub_match {
                continue;
            }
            if let Some(spec) = sub.models.iter().find(|m| model_id_matches(&m.id, target)) {
                if spec.has_pricing {
                    return (Some(sub), Some(spec));
                }
                if fallback_sub.is_none() {
                    fallback_sub = Some(sub);
                }
            }
        }
        if let Some(sub) = fallback_sub {
            return (Some(sub), None);
        }
    }

    let mut fallback_sub: Option<&SubscriptionAccount> = None;
    for sub in subs {
        if let Some(spec) = sub.models.iter().find(|m| model_id_matches(&m.id, target)) {
            if spec.has_pricing {
                return (Some(sub), Some(spec));
            }
            if fallback_sub.is_none() {
                fallback_sub = Some(sub);
            }
        }
    }
    (fallback_sub, None)
}

fn lookup_models_dev(
    models_dev: &ModelsDev,
    provider_hint: Option<&str>,
    target_model: &str,
) -> Option<ModelSpec> {
    let target = target_model.trim();
    if target.is_empty() {
        return None;
    }
    let found = match provider_hint.map(str::trim).filter(|s| !s.is_empty()) {
        Some(hint) => models_dev
            .lookup_for_provider(hint, target)
            .map(|(_, spec)| spec),
        None => models_dev.lookup(target),
    }?;
    if found.has_pricing {
        Some(found)
    } else {
        None
    }
}

/// 按优先级解析模型费率：
/// 1. `subs` 匹配（原模型 ID）；
/// 2. `models_dev.lookup_for_provider` / `lookup`（原模型 ID）；
/// 3. 剥离 `-low` / `-medium` / `-high` / `-xhigh` / `-max` 后再依次查 `subs` 与 `models_dev`；
/// 4. 均未命中时返回默认占位费率（`has_pricing = false`，由 `estimate_cost` 走默认费率）。
pub fn resolve_pricing(
    subs: &[SubscriptionAccount],
    models_dev: &ModelsDev,
    provider_hint: Option<&str>,
    model_id: &str,
) -> ResolvedPricing {
    let trimmed = model_id.trim();
    let stripped = strip_effort_suffix(trimmed);
    let has_stripped = !stripped.is_empty() && !stripped.eq_ignore_ascii_case(trimmed);

    // 1. subs 匹配（先原模型 ID，再剥离强度后缀）
    let (sub_hit, spec_hit) = find_in_subs(subs, provider_hint, trimmed);
    let mut matched_sub_name = sub_hit.map(|s| s.name.clone());
    if let Some(spec) = spec_hit {
        return ResolvedPricing {
            pricing: pricing_from_spec(spec),
            matched_sub_name,
        };
    }
    if has_stripped {
        let (sub_s, spec_s) = find_in_subs(subs, provider_hint, stripped);
        if matched_sub_name.is_none() {
            matched_sub_name = sub_s.map(|s| s.name.clone());
        }
        if let Some(spec) = spec_s {
            return ResolvedPricing {
                pricing: pricing_from_spec(spec),
                matched_sub_name,
            };
        }
    }

    // 2. models_dev 匹配（原始模型 ID）
    if let Some(found) = lookup_models_dev(models_dev, provider_hint, trimmed) {
        return ResolvedPricing {
            pricing: pricing_from_spec(&found),
            matched_sub_name,
        };
    }

    // 3. 剥离推理强度后缀后再次查询 models_dev
    if has_stripped {
        if let Some(found) = lookup_models_dev(models_dev, provider_hint, stripped) {
            return ResolvedPricing {
                pricing: pricing_from_spec(&found),
                matched_sub_name,
            };
        }
    }

    // 4. 默认费率（estimate_cost 会在 has_pricing == false 时应用默认费率）
    ResolvedPricing {
        pricing: Pricing {
            has_pricing: false,
            input: 0.0,
            output: 0.0,
            cache_read: 0.0,
            cache_write: 0.0,
        },
        matched_sub_name,
    }
}

/// 将 `LocalUsageRecord` 格式化为可直接写入 `usage_logs` 的 JSON 行。
pub fn format_local_usage_row(
    rec: &LocalUsageRecord,
    subs: &[SubscriptionAccount],
    models_dev: &ModelsDev,
) -> Value {
    let resolved = resolve_pricing(
        subs,
        models_dev,
        rec.provider_hint.as_deref(),
        &rec.model,
    );
    let total_input = total_input_tokens(&rec.usage);
    let hit_pct = cache_hit_percent(&rec.usage);
    let est_cost = estimate_cost(&rec.usage, &resolved.pricing);

    let dt = chrono::DateTime::from_timestamp_millis(rec.ts_ms)
        .map(|d| d.with_timezone(&Local))
        .unwrap_or_else(Local::now);

    let sub_label = rec
        .sub_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(resolved.matched_sub_name)
        .or_else(|| {
            rec.provider_hint
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "本地".to_string());

    let speed = if rec.status >= 400 {
        "—".to_string()
    } else if let Some(dur_ms) = rec.duration_ms {
        if dur_ms > 0 && rec.usage.output_tokens > 0 {
            let tps = (rec.usage.output_tokens as f64 / (dur_ms as f64 / 1000.0).max(0.05)).round()
                as i64;
            format!("≈{} tok/s", tps)
        } else {
            "—".to_string()
        }
    } else {
        "—".to_string()
    };

    let ttft = match rec.ttft_ms {
        Some(t) if t >= 0 => format!("≈{:.1}s", t as f64 / 1000.0),
        _ => "—".to_string(),
    };

    let model_str = if rec.model.trim().is_empty() {
        "-".to_string()
    } else {
        rec.model.trim().to_string()
    };

    json!({
        "date": dt.format("%Y-%m-%d").to_string(),
        "time": dt.format("%H:%M:%S").to_string(),
        "tsMs": rec.ts_ms,
        "source": "local",
        "extId": rec.ext_id,
        "agent": rec.agent_id,
        "sub": sub_label,
        "model": model_str,
        "cost": format!("${:.4}", est_cost),
        "input": total_input.to_string(),
        "output": rec.usage.output_tokens.to_string(),
        "cache": rec.usage.cache_read_tokens.to_string(),
        "cachePct": format!("{:.1}%", hit_pct),
        "speed": speed,
        "ttft": ttft,
        "status": rec.status,
        "errorBody": rec.error_body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::ir::Usage;

    #[test]
    fn strip_effort_suffix_handles_all_levels() {
        assert_eq!(strip_effort_suffix("gpt-5-low"), "gpt-5");
        assert_eq!(strip_effort_suffix("gpt-5-medium"), "gpt-5");
        assert_eq!(strip_effort_suffix("gpt-5-high"), "gpt-5");
        assert_eq!(strip_effort_suffix("gpt-5-xhigh"), "gpt-5");
        assert_eq!(strip_effort_suffix("claude-opus-4-6-MAX"), "claude-opus-4-6");
        assert_eq!(strip_effort_suffix("claude-sonnet-4-5"), "claude-sonnet-4-5");
    }

    #[test]
    fn resolve_pricing_prefers_exact_then_stripped_then_default() {
        let mut exact_spec = ModelSpec::new("custom-unit-max", 128, 16, &["text"], &[]);
        exact_spec.has_pricing = true;
        exact_spec.input_cost_per_m = 2.0;
        exact_spec.output_cost_per_m = 8.0;

        let mut base_spec = ModelSpec::new("custom-unit-codex", 200, 32, &["text"], &[]);
        base_spec.has_pricing = true;
        base_spec.input_cost_per_m = 3.0;
        base_spec.output_cost_per_m = 12.0;

        let sub = SubscriptionAccount {
            id: "sub_1".into(),
            provider_id: "openai".into(),
            name: "我的 OpenAI".into(),
            models: vec![exact_spec, base_spec],
            ..Default::default()
        };
        let md = ModelsDev::new();

        // 1. 原名直接命中 custom-unit-max（不被误剥离 -max）
        let r_exact = resolve_pricing(
            std::slice::from_ref(&sub),
            &md,
            Some("openai"),
            "custom-unit-max",
        );
        assert!(r_exact.pricing.has_pricing);
        assert_eq!(r_exact.pricing.input, 2.0);
        assert_eq!(r_exact.matched_sub_name.as_deref(), Some("我的 OpenAI"));

        // 2. 带 -xhigh 后缀剥离后命中 custom-unit-codex
        let r_stripped = resolve_pricing(
            std::slice::from_ref(&sub),
            &md,
            Some("openai"),
            "custom-unit-codex-xhigh",
        );
        assert!(r_stripped.pricing.has_pricing);
        assert_eq!(r_stripped.pricing.input, 3.0);
        assert_eq!(r_stripped.pricing.output, 12.0);

        // 3. 未知模型回退默认费率（has_pricing = false）
        let r_default = resolve_pricing(&[sub], &md, None, "totally-unknown-model-high");
        assert!(!r_default.pricing.has_pricing);
    }

    #[test]
    fn format_local_usage_row_sets_local_source_and_zero_status() {
        let md = ModelsDev::new();
        let rec = LocalUsageRecord {
            ext_id: "codex:1".into(),
            agent_id: "codex".into(),
            ts_ms: 1_767_323_045_000,
            model: "gpt-5-high".into(),
            provider_hint: Some("openai".into()),
            sub_name: None,
            usage: Usage {
                input_tokens: 1000,
                output_tokens: 200,
                cache_read_tokens: 500,
                cache_creation_tokens: 0,
                input_includes_cache: true,
                upstream_cost: 0.0,
            },
            duration_ms: Some(2000),
            ttft_ms: None,
            status: 0,
            error_body: String::new(),
        };
        let row = format_local_usage_row(&rec, &[], &md);
        assert_eq!(row["source"], "local");
        assert_eq!(row["status"], 0);
        assert_eq!(row["extId"], "codex:1");
        assert_eq!(row["tsMs"], 1_767_323_045_000i64);
        assert_eq!(row["agent"], "codex");
        assert_eq!(row["input"], "1000");
        assert_eq!(row["output"], "200");
        assert_eq!(row["cache"], "500");
        assert_eq!(row["cachePct"], "50.0%");
        assert_eq!(row["speed"], "≈100 tok/s");
        assert_eq!(row["ttft"], "—");
    }
}
