//! Model capability normalization and the OpenCode model descriptor.

use crate::model::ModelSpec;
use serde_json::{json, Map, Value};

const OPENCODE_INPUT_MODALITIES: &[&str] = &["text", "image", "audio", "video", "pdf"];
const OPENCODE_REASONING_EFFORTS: &[&str] =
    &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// 将单条原始输入模态或 MIME 类型映射为标准模态名称。
pub(crate) fn canonical_input_modality(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower == "text" || lower.starts_with("text/") {
        Some("text")
    } else if lower == "image" || lower.starts_with("image/") {
        Some("image")
    } else if lower == "audio" || lower.starts_with("audio/") {
        Some("audio")
    } else if lower == "video" || lower.starts_with("video/") {
        Some("video")
    } else if lower == "pdf" || lower == "application/pdf" {
        Some("pdf")
    } else {
        None
    }
}

/// 将输入模态规范化为 OpenCode V2 支持的值（含 MIME 类型到标准模态的转换），
/// 并按官方顺序去重保序（默认至少包含 `"text"`）。
pub(crate) fn normalize_input_modalities(raw: &[String]) -> Vec<String> {
    let canonical: Vec<&'static str> = raw
        .iter()
        .filter_map(|s| canonical_input_modality(s))
        .collect();
    let mut out = Vec::new();
    for &known in OPENCODE_INPUT_MODALITIES {
        if canonical.contains(&known) {
            out.push(known.to_string());
        }
    }
    if out.is_empty() {
        out.push("text".to_string());
    }
    out
}

/// 将思考强度档位规范化为标准顺序并去重，过滤非法值。
pub(crate) fn normalize_reasoning_levels(raw: &[String]) -> Vec<String> {
    let lower: Vec<String> = raw
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let mut out = Vec::new();
    for &known in OPENCODE_REASONING_EFFORTS {
        if lower.iter().any(|s| s == known) {
            out.push(known.to_string());
        }
    }
    out
}

/// Convert a ModelSpec into OpenCode's model config entry (`Config.Model`).
/// OpenCode V2 defaults omitted `capabilities.input` to `["text", "image"]`,
/// so `capabilities` is always emitted explicitly (defaulting to `["text"]`
/// and `reasoning.supported = false` when no spec is available).
pub fn model_spec_to_opencode(spec: Option<&ModelSpec>, fallback_name: &str) -> Value {
    let mut obj = Map::new();
    obj.insert("name".into(), json!(fallback_name));
    let (inputs, levels) = match spec {
        Some(spec) => {
            obj.insert(
                "limit".into(),
                json!({
                    "context": spec.context_limit_k * 1000,
                    "output": spec.max_output_tokens_k * 1000,
                }),
            );
            (
                normalize_input_modalities(&spec.input_modalities),
                normalize_reasoning_levels(&spec.reasoning_levels),
            )
        }
        None => (vec!["text".to_string()], Vec::new()),
    };

    let mut caps = Map::new();
    caps.insert("tools".into(), json!(true));
    caps.insert("input".into(), json!(inputs));
    caps.insert("output".into(), json!(["text"]));
    if levels.is_empty() {
        caps.insert("reasoning".into(), json!({ "supported": false }));
    } else {
        let has_toggle = levels.iter().any(|r| r == "none");
        let efforts: Vec<String> = levels.into_iter().filter(|r| r != "none").collect();
        let mut reasoning = Map::new();
        reasoning.insert("supported".into(), json!(true));
        if has_toggle {
            reasoning.insert("toggle".into(), json!(true));
        }
        if !efforts.is_empty() {
            reasoning.insert("effort".into(), json!(efforts));
        }
        caps.insert("reasoning".into(), Value::Object(reasoning));
    }
    obj.insert("capabilities".into(), Value::Object(caps));
    Value::Object(obj)
}
