//! Response translation and error shaping for this wire protocol.

use crate::protocol::ir::*;
use crate::protocol::ProtocolError;
use serde_json::{json, Value};

pub(super) fn decode_response(raw: &Value) -> Result<CanonicalResponse, ProtocolError> {
    let mut resp = CanonicalResponse {
        id: raw
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("msg_proxy")
            .to_string(),
        model: raw
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        ..Default::default()
    };

    if let Some(blocks) = raw.get("content").and_then(|v| v.as_array()) {
        for b in blocks {
            let ty = b.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match ty {
                "text" => {
                    let text = b
                        .get("text")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    if !text.is_empty() {
                        resp.content.push(ContentPart::Text {
                            text,
                            cache_control: None,
                        });
                    }
                }
                "thinking" => {
                    let text = b
                        .get("thinking")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let signature = b
                        .get("signature")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    resp.content.push(ContentPart::Thinking { text, signature });
                }
                "tool_use" => {
                    resp.content.push(ContentPart::ToolCall {
                        id: b
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        name: b
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        arguments: b.get("input").cloned().unwrap_or_else(|| json!({})),
                    });
                }
                _ => {}
            }
        }
    }

    resp.stop_reason = match raw.get("stop_reason").and_then(|v| v.as_str()) {
        Some("tool_use") => StopReason::ToolUse,
        Some("max_tokens") => StopReason::MaxTokens,
        Some("stop_sequence") => StopReason::StopSequence,
        Some("end_turn") | None => StopReason::EndTurn,
        Some(other) => StopReason::Other(other.to_string()),
    };

    if let Some(u) = raw.get("usage") {
        resp.usage.merge_json(u, None);
    }

    Ok(resp)
}

pub(super) fn encode_response(resp: &CanonicalResponse) -> Result<Value, ProtocolError> {
    let mut content = vec![];
    let mut has_tool = false;
    for p in &resp.content {
        match p {
            ContentPart::Thinking { text, signature } => {
                let mut b = json!({"type": "thinking", "thinking": text});
                if let Some(sig) = signature {
                    b["signature"] = json!(sig);
                }
                content.push(b);
            }
            ContentPart::Text { text, .. } => {
                if !text.is_empty() {
                    content.push(json!({"type": "text", "text": text}));
                }
            }
            ContentPart::ToolCall {
                id,
                name,
                arguments,
            } => {
                has_tool = true;
                content.push(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": name,
                    "input": arguments,
                }));
            }
            _ => {}
        }
    }

    let stop_reason = match &resp.stop_reason {
        StopReason::ToolUse => "tool_use",
        StopReason::MaxTokens => "max_tokens",
        StopReason::StopSequence => "stop_sequence",
        _ if has_tool => "tool_use",
        _ => "end_turn",
    };

    let uncached_input = if resp.usage.input_includes_cache {
        resp.usage
            .input_tokens
            .saturating_sub(resp.usage.cache_read_tokens)
            .max(0)
    } else {
        resp.usage.input_tokens.max(0)
    };
    let mut usage = json!({
        "input_tokens": uncached_input,
        "output_tokens": resp.usage.output_tokens,
    });
    if resp.usage.cache_read_tokens > 0 {
        usage["cache_read_input_tokens"] = json!(resp.usage.cache_read_tokens);
    }
    if resp.usage.cache_creation_tokens > 0 {
        usage["cache_creation_input_tokens"] = json!(resp.usage.cache_creation_tokens);
    }

    Ok(json!({
        "id": if resp.id.is_empty() { "msg_proxy" } else { &resp.id },
        "type": "message",
        "role": "assistant",
        "model": resp.model,
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": null,
        "usage": usage,
    }))
}

pub(super) fn encode_error(status: u16, message: &str) -> Value {
    json!({
        "type": "error",
        "error": {
            "type": if status >= 500 { "api_error" } else { "invalid_request_error" },
            "message": message,
        }
    })
}
