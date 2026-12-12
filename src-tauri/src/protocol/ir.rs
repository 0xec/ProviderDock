use serde_json::{Map, Value};

pub type VendorCostFn<'a> = &'a dyn Fn(&Value) -> Option<f64>;

// ---------- Usage & Cost ----------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Usage {
    pub input_tokens: i64,
    pub output_tokens: i64,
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

        if has_prompt
            || u.get("input_tokens_details").is_some()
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
                if cost > 0.0 {
                    self.upstream_cost = cost;
                }
            }
        }
        if self.upstream_cost <= 0.0 {
            if let Some(v) = u.get("cost").and_then(|v| v.as_f64()) {
                if v > 0.0 {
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
        self.cache_read_tokens = self.cache_read_tokens.max(other.cache_read_tokens);
        self.cache_creation_tokens = self.cache_creation_tokens.max(other.cache_creation_tokens);
        if other.upstream_cost > 0.0 {
            self.upstream_cost = other.upstream_cost;
        }
    }
}

pub fn extract_usage_with_vendor(payload: &[u8], vendor_cost: Option<VendorCostFn<'_>>) -> Usage {
    let mut out = Usage::default();
    let text = String::from_utf8_lossy(payload);
    let trimmed = text.trim_start();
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
        if !line.starts_with("data:") {
            continue;
        }
        let json_part = line[5..].trim();
        if json_part == "[DONE]" || json_part.is_empty() {
            continue;
        }
        if let Ok(obj) = serde_json::from_str::<Value>(json_part) {
            if let Some(u) = obj.get("usage") {
                out.merge_json(u, vendor_cost);
            } else if let Some(u) = obj.get("message").and_then(|m| m.get("usage")) {
                out.merge_json(u, vendor_cost);
            } else if let Some(u) = obj.get("response").and_then(|r| r.get("usage")) {
                out.merge_json(u, vendor_cost);
            }
        }
    }
    out
}

/// One body's reading of its thinking effort: `level` is `None` when the request carries none, or
/// turns it off explicitly. Log-only — never written back into the request.
pub(crate) struct EffortReading {
    pub level: Option<String>,
}

fn read_effort(body: &Value) -> EffortReading {
    if let Some(effort) = str_at(Some(body), &["output_config", "effort"])
        .or_else(|| str_at(Some(body), &["reasoning", "effort"]))
        .or_else(|| str_at(Some(body), &["reasoning_effort"]))
    {
        return EffortReading {
            level: is_enabled_effort(&effort).then(|| effort.to_string()),
        };
    }
    let Some(thinking) = body.get("thinking") else {
        return EffortReading { level: None };
    };
    let budget_bucket = || {
        thinking
            .get("budget_tokens")
            .and_then(|v| v.as_i64())
            .map(|b| format!("{}({b}tok)", bucket_budget(b)))
    };
    let level: Option<String> = match budget_bucket() {
        // The budget is Anthropic's source of truth for effort; `type` is only the on/off switch and
        // must not mask the bucket it converts to.
        Some(bucket) => Some(bucket),
        None => match str_at(Some(thinking), &["effort"]) {
            Some(effort) => {
                if is_enabled_effort(&effort) {
                    Some(effort)
                } else {
                    return EffortReading { level: None };
                }
            }
            None => match think_type(thinking) {
                Some("disabled") | Some("off") | Some("none") => None,
                Some(ty) => Some(ty.to_string()),
                None => return EffortReading { level: None },
            },
        },
    };
    EffortReading { level }
}

/// Both sides read the same way: "in" is the client's original request, "out" is the body the
/// pipeline actually dispatches — which for a cross-protocol path is re-encoded (Anthropic only
/// takes `thinking.budget_tokens`), so "out" is the one that shows whether the effort survived,
/// was converted, or was dropped.
pub(crate) fn read_incoming(body: &Value) -> EffortReading {
    read_effort(body)
}

/// Effort as it left the gateway: the body the pipeline actually dispatched.
pub(crate) fn read_outgoing(body: &Value) -> EffortReading {
    read_effort(body)
}

/// One in/out line per request. Nothing is logged when neither side carries effort — an absent
/// effort is not a surprise — so ordinary requests stay quiet; a dropped effort is logged as WARN.
pub(crate) fn log_effort_round(incoming: &EffortReading, outgoing: &EffortReading) {
    let verdict = effort_round(incoming, outgoing);
    if incoming.level.is_some() || outgoing.level.is_some() {
        crate::logger::log(
            "providerdock.gateway",
            if matches!(verdict, EffortRound::Dropped) {
                "WARN "
            } else {
                "INFO "
            },
            &format!(
                "Thinking: in={} out={} {}",
                incoming.level.as_deref().unwrap_or("—"),
                outgoing.level.as_deref().unwrap_or("—"),
                match verdict {
                    EffortRound::NotSet => "not-set",
                    EffortRound::Same => "same",
                    EffortRound::Changed => "changed",
                    EffortRound::Dropped => "dropped",
                }
            ),
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EffortRound {
    /// Neither side carries an explainable effort.
    NotSet,
    Same,
    Changed,
    /// "In" had one, "out" does not. Either the gateway dropped it on purpose (Anthropic stays
    /// silent around forced tool choice) or it is a plain translation loss; WARN records which.
    Dropped,
}

pub(crate) fn effort_round(incoming: &EffortReading, outgoing: &EffortReading) -> EffortRound {
    match (&incoming.level, &outgoing.level) {
        (Some(a), Some(b)) if a == b => EffortRound::Same,
        (Some(_), Some(_)) => EffortRound::Changed,
        (Some(_), None) => EffortRound::Dropped,
        (None, Some(_)) => EffortRound::Changed,
        _ => EffortRound::NotSet,
    }
}

pub(crate) fn str_at(v: Option<&Value>, path: &[&str]) -> Option<String> {
    let mut cur = v?;
    for key in path {
        cur = cur.get(*key)?;
    }
    cur.as_str()
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
}

fn think_type(thinking: &Value) -> Option<&'static str> {
    match thinking.get("type").and_then(|v| v.as_str()) {
        Some("enabled") => Some("enabled"),
        Some("adaptive") => Some("adaptive"),
        Some("disabled") => Some("disabled"),
        Some("off") => Some("off"),
        Some("none") => Some("none"),
        Some("max") => Some("max"),
        _ => None,
    }
}

/// `minimal` is an OpenAI reasoning level, not an off switch — treating it as off would hide it.
fn is_enabled_effort(effort: &str) -> bool {
    !matches!(effort, "none" | "off")
}

/// Anthropic `thinking.budget_tokens` → effort bucket. Deliberately NOT the same thresholds as the
/// codecs (decode calls anything over 3000 "high", encode sends high→16384 and xhigh/max→32768),
/// hence the extra bucket here: an over-builtin estimate still reads as the level the client asked.
fn bucket_budget(budget: i64) -> &'static str {
    if budget <= 3000 {
        "low"
    } else if budget <= 12000 {
        "medium"
    } else if budget <= 24000 {
        "high"
    } else {
        "xhigh"
    }
}

pub fn total_input_tokens(u: &Usage) -> i64 {
    if u.input_includes_cache {
        u.input_tokens.max(u.cache_read_tokens)
    } else {
        u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens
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
    let uncached = (total - u.cache_read_tokens - u.cache_creation_tokens).max(0);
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    Tool,
}

#[derive(Clone, Debug)]
pub struct SystemBlock {
    pub text: String,
    pub cache_control: Option<Value>,
}

#[derive(Clone, Debug)]
pub enum ContentPart {
    Text {
        text: String,
        cache_control: Option<Value>,
    },
    Thinking {
        text: String,
        signature: Option<String>,
    },
    ImageUrl {
        url: String,
        detail: Option<String>,
    },
    ImageBase64 {
        media_type: String,
        data: String,
    },
    ToolCall {
        id: String,
        name: String,
        arguments: Value,
    },
    ToolResult {
        tool_call_id: String,
        content: String,
        is_error: bool,
    },
}

#[derive(Clone, Debug)]
pub struct CanonicalMessage {
    pub role: Role,
    pub content: Vec<ContentPart>,
}

#[derive(Clone, Debug)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    pub strict: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolChoice {
    Auto,
    None,
    Required,
    Named(String),
}

#[derive(Clone, Debug, Default)]
pub struct ReasoningConfig {
    pub effort: Option<String>,
    pub budget_tokens: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct CanonicalRequest {
    pub model: String,
    pub system: Vec<SystemBlock>,
    pub messages: Vec<CanonicalMessage>,
    pub tools: Vec<ToolDefinition>,
    pub tool_choice: Option<ToolChoice>,
    pub stream: bool,
    pub max_output_tokens: Option<i64>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub stop_sequences: Vec<String>,
    pub reasoning: Option<ReasoningConfig>,
    pub prompt_cache_key: Option<String>,
    #[allow(dead_code)]
    pub extra: Map<String, Value>,
}

/// One-line context accounting: what this call cost against the upstream model's window, and how
/// much room is left for the next turn. `ctx_limit_k` is the thousand-token window the subscription
/// advertises; 0 (or an absent model) means unknown, and an unpriced/unknown model is not logged.
pub(crate) fn context_report(usage_in: i64, usage_out: i64, ctx_limit_k: i32) -> Option<String> {
    if ctx_limit_k <= 0 {
        return None;
    }
    let limit = (ctx_limit_k as i64) * 1000;
    let used = usage_in + usage_out;
    if used <= 0 {
        return None;
    }
    Some(format!(
        "used={}/{} ({:.0}%) left={}",
        used,
        limit,
        (used as f64 * 100.0 / limit as f64).min(100.0),
        (limit - used).max(0)
    ))
}

// ---------- Canonical Response IR ----------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum StopReason {
    #[default]
    EndTurn,
    MaxTokens,
    ToolUse,
    StopSequence,
    ContentFilter,
    Other(String),
}

#[derive(Clone, Debug, Default)]
pub struct CanonicalResponse {
    pub id: String,
    pub model: String,
    pub content: Vec<ContentPart>,
    pub stop_reason: StopReason,
    pub usage: Usage,
}

// ---------- Canonical Streaming Event IR ----------

#[derive(Clone, Debug)]
pub enum CanonicalStreamEvent {
    MessageStart {
        id: String,
        model: String,
    },
    ThinkingStart {
        index: usize,
    },
    ThinkingDelta {
        index: usize,
        text: String,
    },
    ThinkingSignatureDelta {
        index: usize,
        signature: String,
    },
    ThinkingEnd {
        index: usize,
    },
    TextStart {
        index: usize,
    },
    TextDelta {
        index: usize,
        text: String,
    },
    TextEnd {
        index: usize,
    },
    ToolCallStart {
        index: usize,
        id: String,
        name: String,
    },
    ToolCallArgsDelta {
        index: usize,
        partial_json: String,
    },
    ToolCallEnd {
        index: usize,
    },
    UsageUpdate(Usage),
    MessageEnd {
        stop_reason: StopReason,
        usage: Option<Usage>,
    },
    Error {
        message: String,
    },
}
