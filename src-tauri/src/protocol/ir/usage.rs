//! Token usage, pricing, and cost estimation.

use serde_json::Value;

pub type VendorCostFn<'a> = &'a dyn Fn(&Value) -> Option<f64>;

// ---------- Usage & Cost ----------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub reasoning_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_creation_tokens: i64,
    pub input_includes_cache: bool,
    pub upstream_cost: f64,
}

impl Usage {
    pub fn merge_json(&mut self, u: &Value, vendor_cost: Option<VendorCostFn<'_>>) {
        if !u.is_object() {
            return;
        }
        let has_prompt = u.get("prompt_tokens").is_some();
        let has_input = u.get("input_tokens").is_some();
        let get_i = |k: &str| u.get(k).and_then(|v| v.as_i64());

        let in_t = get_i("input_tokens").or_else(|| get_i("prompt_tokens"));
        let out_t = get_i("output_tokens").or_else(|| get_i("completion_tokens"));
        if let Some(i) = in_t {
            if i > 0 || self.input_tokens == 0 {
                self.input_tokens = i;
            }
        }
        if let Some(o) = out_t {
            if o > 0 || self.output_tokens == 0 {
                self.output_tokens = o;
            }
        }
        for key in ["completion_tokens_details", "output_tokens_details"] {
            if let Some(v) = u
                .get(key)
                .and_then(|d| d.get("reasoning_tokens"))
                .and_then(|v| v.as_i64())
            {
                self.reasoning_tokens = self.reasoning_tokens.max(v);
            }
        }
        if let Some(v) = get_i("reasoning_tokens") {
            self.reasoning_tokens = self.reasoning_tokens.max(v);
        }

        if has_prompt
            || u.get("input_tokens_details").is_some()
            || u.get("prompt_tokens_details").is_some()
            || u.get("prompt_cache_hit_tokens").is_some()
        {
            self.input_includes_cache = true;
        } else if has_input
            && (u.get("cache_read_input_tokens").is_some()
                || u.get("cache_creation_input_tokens").is_some())
        {
            self.input_includes_cache = false;
        }

        if let Some(v) = get_i("cache_read_input_tokens") {
            self.cache_read_tokens = self.cache_read_tokens.max(v);
        }
        if let Some(v) = get_i("cache_creation_input_tokens") {
            self.cache_creation_tokens = self.cache_creation_tokens.max(v);
        }
        for key in ["prompt_tokens_details", "input_tokens_details"] {
            if let Some(v) = u
                .get(key)
                .and_then(|d| d.get("cached_tokens"))
                .and_then(|v| v.as_i64())
            {
                self.cache_read_tokens = self.cache_read_tokens.max(v);
            }
        }
        if let Some(v) = get_i("prompt_cache_hit_tokens") {
            self.cache_read_tokens = self.cache_read_tokens.max(v);
        }

        if let Some(extractor) = vendor_cost {
            if let Some(cost) = extractor(u) {
                if cost.is_finite() && cost > 0.0 {
                    self.upstream_cost = cost;
                }
            }
        }
        if self.upstream_cost <= 0.0 {
            if let Some(v) = u.get("cost").and_then(|v| v.as_f64()) {
                if v.is_finite() && v > 0.0 {
                    self.upstream_cost = v;
                }
            }
        }
    }

    pub fn merge_usage(&mut self, other: &Usage) {
        if other.input_tokens > 0 {
            self.input_tokens = other.input_tokens;
            self.input_includes_cache = other.input_includes_cache;
        }
        if other.output_tokens > 0 {
            self.output_tokens = other.output_tokens;
        }
        self.reasoning_tokens = self.reasoning_tokens.max(other.reasoning_tokens);
        self.cache_read_tokens = self.cache_read_tokens.max(other.cache_read_tokens);
        self.cache_creation_tokens = self.cache_creation_tokens.max(other.cache_creation_tokens);
        if other.upstream_cost.is_finite() && other.upstream_cost > 0.0 {
            self.upstream_cost = other.upstream_cost;
        }
    }
}

/// Merge usage fields from a parsed JSON event object into `out`.
pub fn merge_usage_value(out: &mut Usage, obj: &Value, vendor_cost: Option<VendorCostFn<'_>>) {
    if let Some(u) = obj.get("usage") {
        out.merge_json(u, vendor_cost);
    } else if let Some(u) = obj.get("message").and_then(|m| m.get("usage")) {
        out.merge_json(u, vendor_cost);
    } else if let Some(u) = obj.get("response").and_then(|r| r.get("usage")) {
        out.merge_json(u, vendor_cost);
    }
}

/// Merge usage fields from one JSON payload (a stream event or a full response
/// object) into `out`.
pub fn merge_usage_payload(out: &mut Usage, payload: &str, vendor_cost: Option<VendorCostFn<'_>>) {
    let trimmed = payload.trim();
    if trimmed.is_empty() || trimmed == "[DONE]" {
        return;
    }
    let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
        return;
    };
    merge_usage_value(out, &obj, vendor_cost);
}

pub fn extract_usage_with_vendor(payload: &[u8], vendor_cost: Option<VendorCostFn<'_>>) -> Usage {
    let mut out = Usage::default();
    let text = String::from_utf8_lossy(payload);
    let trimmed = text.trim();
    if trimmed.starts_with('{') {
        if let Ok(root) = serde_json::from_str::<Value>(trimmed) {
            if let Some(u) = root.get("usage") {
                out.merge_json(u, vendor_cost);
            } else if let Some(u) = root.get("response").and_then(|r| r.get("usage")) {
                out.merge_json(u, vendor_cost);
            }
            return out;
        }
    }
    for line in text.split('\n') {
        let line = line.trim();
        if let Some(json_part) = line.strip_prefix("data:") {
            merge_usage_payload(&mut out, json_part, vendor_cost);
        }
    }
    out
}

pub fn total_input_tokens(u: &Usage) -> i64 {
    if u.input_includes_cache {
        u.input_tokens.max(u.cache_read_tokens)
    } else {
        u.input_tokens
            .saturating_add(u.cache_read_tokens)
            .saturating_add(u.cache_creation_tokens)
    }
}

pub fn cache_hit_percent(u: &Usage) -> f64 {
    let total = total_input_tokens(u);
    if total <= 0 || u.cache_read_tokens <= 0 {
        return 0.0;
    }
    (100.0 * u.cache_read_tokens as f64 / total as f64).clamp(0.0, 100.0)
}

pub struct Pricing {
    pub has_pricing: bool,
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

pub fn estimate_cost(u: &Usage, p: &Pricing) -> f64 {
    if u.upstream_cost > 0.0 {
        return u.upstream_cost;
    }
    let total = total_input_tokens(u);
    let uncached = total
        .saturating_sub(u.cache_read_tokens)
        .saturating_sub(u.cache_creation_tokens)
        .max(0);
    let in_per_m = if p.has_pricing { p.input } else { 1.5 };
    let out_per_m = if p.has_pricing { p.output } else { 6.0 };
    let cr_per_m = if p.has_pricing { p.cache_read } else { 0.15 };
    let cw_per_m = if p.has_pricing { p.cache_write } else { 1.5 };
    (uncached as f64 * in_per_m
        + u.cache_read_tokens as f64 * cr_per_m
        + u.cache_creation_tokens as f64 * cw_per_m
        + u.output_tokens as f64 * out_per_m)
        / 1_000_000.0
}

// ---------- Canonical Request IR ----------
