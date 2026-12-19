//! Thinking-effort auditing and context accounting (log-only).

use serde_json::Value;

/// One body's reading of its thinking effort: `level` is `None` when the request carries none, or
/// turns it off explicitly. Log-only — never written back into the request.
pub(crate) struct EffortReading {
    pub level: Option<String>,
}

fn read_effort(body: &Value) -> EffortReading {
    if let Some(effort) = str_at(Some(body), &["output_config", "effort"])
        .or_else(|| str_at(Some(body), &["reasoning", "effort"]))
        .or_else(|| str_at(Some(body), &["chat_template_kwargs", "reasoning_effort"]))
        .or_else(|| str_at(Some(body), &["reasoning_effort"]))
    {
        return EffortReading {
            level: is_enabled_effort(&effort).then(|| effort.to_string()),
        };
    }
    let Some(thinking) = body.get("thinking") else {
        let enable_thinking = body
            .get("enable_thinking")
            .and_then(|v| v.as_bool())
            .or_else(|| {
                body.pointer("/chat_template_kwargs/enable_thinking")
                    .and_then(|v| v.as_bool())
            });
        return EffortReading {
            level: (enable_thinking == Some(true)).then(|| "enabled".to_string()),
        };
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_openai_compatible_effort_dialects() {
        assert_eq!(
            read_incoming(&json!({"enable_thinking": true})).level.as_deref(),
            Some("enabled")
        );
        assert_eq!(
            read_incoming(&json!({"enable_thinking": false})).level,
            None
        );
        assert_eq!(
            read_outgoing(&json!({"chat_template_kwargs": {"enable_thinking": true}}))
                .level
                .as_deref(),
            Some("enabled")
        );
        assert_eq!(
            read_incoming(&json!({"chat_template_kwargs": {"reasoning_effort": "high"}}))
                .level
                .as_deref(),
            Some("high")
        );
    }
}
