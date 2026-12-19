//! Response translation and error shaping for this wire protocol.

use crate::protocol::ir::*;
use crate::protocol::ProtocolError;
use serde_json::{json, Map, Value};

pub(super) fn decode_response(raw: &Value) -> Result<CanonicalResponse, ProtocolError> {
    let mut resp = CanonicalResponse {
        id: raw
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("chatcmpl_proxy")
            .to_string(),
        model: raw
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        ..Default::default()
    };

    if let Some(ch) = raw
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
    {
        if let Some(msg) = ch.get("message") {
            if let Some(r) = msg
                .get("reasoning_content")
                .and_then(|v| v.as_str())
                .or_else(|| msg.get("reasoning").and_then(|v| v.as_str()))
            {
                if !r.is_empty() {
                    resp.content.push(ContentPart::Thinking {
                        text: r.to_string(),
                        signature: None,
                    });
                }
            }
            if let Some(text) = msg.get("content").and_then(|v| v.as_str()) {
                if !text.is_empty() {
                    resp.content.push(ContentPart::Text {
                        text: text.to_string(),
                        cache_control: None,
                    });
                }
            }
            if let Some(tcs) = msg.get("tool_calls").and_then(|v| v.as_array()) {
                for tc in tcs {
                    let f = tc.get("function").unwrap_or(&Value::Null);
                    let args = f
                        .get("arguments")
                        .and_then(|a| a.as_str())
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .unwrap_or_else(|| json!({}));
                    resp.content.push(ContentPart::ToolCall {
                        id: tc
                            .get("id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        name: f
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        arguments: args,
                    });
                }
            }
        }
        resp.stop_reason = match ch.get("finish_reason").and_then(|v| v.as_str()) {
            Some("tool_calls") | Some("function_call") => StopReason::ToolUse,
            Some("length") => StopReason::MaxTokens,
            Some("content_filter") => StopReason::ContentFilter,
            Some("stop") | None => StopReason::EndTurn,
            Some(other) => StopReason::Other(other.to_string()),
        };
    }

    if let Some(u) = raw.get("usage") {
        resp.usage.merge_json(u, None);
    }

    Ok(resp)
}

pub(super) fn encode_response(resp: &CanonicalResponse) -> Result<Value, ProtocolError> {
    let mut text = String::new();
    let mut thinking = String::new();
    let mut tool_calls = vec![];

    for p in &resp.content {
        match p {
            ContentPart::Text { text: t, .. } => text.push_str(t),
            ContentPart::Thinking { text: t, .. } => thinking.push_str(t),
            ContentPart::ToolCall {
                id,
                name,
                arguments,
            } => {
                tool_calls.push(json!({
                        "id": id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": serde_json::to_string(arguments).unwrap_or_else(|_| "{}".into()),
                        }
                    }));
            }
            _ => {}
        }
    }

    let finish_reason = match &resp.stop_reason {
        StopReason::ToolUse => "tool_calls",
        StopReason::MaxTokens => "length",
        StopReason::ContentFilter => "content_filter",
        StopReason::EndTurn | StopReason::StopSequence | StopReason::Other(_) => "stop",
    };

    let mut msg = Map::new();
    msg.insert("role".into(), json!("assistant"));
    msg.insert(
        "content".into(),
        if text.is_empty() && !tool_calls.is_empty() {
            Value::Null
        } else {
            json!(text)
        },
    );
    if !thinking.is_empty() {
        msg.insert("reasoning_content".into(), json!(thinking));
    }
    if !tool_calls.is_empty() {
        msg.insert("tool_calls".into(), Value::Array(tool_calls));
    }

    let prompt_tokens = total_input_tokens(&resp.usage);
    let completion_tokens = resp.usage.output_tokens;
    let mut usage = json!({
        "prompt_tokens": prompt_tokens,
        "completion_tokens": completion_tokens,
        "total_tokens": prompt_tokens + completion_tokens,
    });
    if resp.usage.cache_read_tokens > 0 {
        usage["prompt_tokens_details"] = json!({"cached_tokens": resp.usage.cache_read_tokens});
    }

    Ok(json!({
        "id": if resp.id.is_empty() { "chatcmpl_proxy" } else { &resp.id },
        "object": "chat.completion",
        "model": resp.model,
        "choices": [{
            "index": 0,
            "message": Value::Object(msg),
            "finish_reason": finish_reason,
        }],
        "usage": usage,
    }))
}

pub(super) fn encode_error(status: u16, message: &str) -> Value {
    json!({
        "error": {
            "message": message,
            "type": if status >= 500 { "server_error" } else { "invalid_request_error" },
            "code": status,
        }
    })
}
