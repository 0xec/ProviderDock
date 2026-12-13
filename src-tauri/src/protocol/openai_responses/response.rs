//! Response translation and error shaping for this wire protocol.

use crate::protocol::ir::*;
use crate::protocol::ProtocolError;
use serde_json::{json, Value};

pub(super) fn decode_response(raw: &Value) -> Result<CanonicalResponse, ProtocolError> {
    let mut resp = CanonicalResponse {
        id: raw
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("resp_proxy")
            .to_string(),
        model: raw
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        ..Default::default()
    };

    let mut has_tool = false;
    if let Some(output) = raw.get("output").and_then(|v| v.as_array()) {
        for item in output {
            let itype = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match itype {
                "reasoning" => {
                    let mut text = String::new();
                    if let Some(summary) = item.get("summary").and_then(|v| v.as_array()) {
                        for s in summary {
                            if let Some(t) = s.get("text").and_then(|v| v.as_str()) {
                                text.push_str(t);
                            }
                        }
                    }
                    if !text.is_empty() {
                        resp.content.push(ContentPart::Thinking {
                            text,
                            signature: None,
                        });
                    }
                }
                "message" => {
                    if let Some(parts) = item.get("content").and_then(|v| v.as_array()) {
                        for p in parts {
                            if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                                if !t.is_empty() {
                                    resp.content.push(ContentPart::Text {
                                        text: t.to_string(),
                                        cache_control: None,
                                    });
                                }
                            }
                        }
                    }
                }
                "function_call" => {
                    has_tool = true;
                    let args = item
                        .get("arguments")
                        .and_then(|v| v.as_str())
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .unwrap_or_else(|| json!({}));
                    resp.content.push(ContentPart::ToolCall {
                        id: item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        name: item
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        arguments: args,
                    });
                }
                _ => {}
            }
        }
    }

    let status = raw.get("status").and_then(|v| v.as_str()).unwrap_or("");
    resp.stop_reason = if status == "incomplete" {
        StopReason::MaxTokens
    } else if has_tool {
        StopReason::ToolUse
    } else {
        StopReason::EndTurn
    };

    if let Some(u) = raw.get("usage") {
        resp.usage.merge_json(u, None);
    }

    Ok(resp)
}

pub(super) fn encode_response(resp: &CanonicalResponse) -> Result<Value, ProtocolError> {
    let resp_id = if resp.id.is_empty() {
        format!("resp_{}", &uuid::Uuid::new_v4().simple().to_string()[..16])
    } else {
        resp.id.clone()
    };

    let mut output = vec![];
    let mut text_parts = vec![];

    for (i, p) in resp.content.iter().enumerate() {
        match p {
            ContentPart::Thinking { text, .. } => {
                if !text.is_empty() {
                    output.push(json!({
                        "id": format!("rs_{}", i),
                        "type": "reasoning",
                        "status": "completed",
                        "summary": [{"type": "summary_text", "text": text}],
                    }));
                }
            }
            ContentPart::Text { text, .. } => {
                if !text.is_empty() {
                    text_parts.push(json!({
                        "type": "output_text",
                        "text": text,
                        "annotations": [],
                    }));
                }
            }
            ContentPart::ToolCall {
                id,
                name,
                arguments,
            } => {
                if !text_parts.is_empty() {
                    output.push(json!({
                        "id": format!("msg_{}", i),
                        "type": "message",
                        "status": "completed",
                        "role": "assistant",
                        "content": std::mem::take(&mut text_parts),
                    }));
                }
                let call_id = if id.is_empty() {
                    format!("call_{}", i)
                } else {
                    id.clone()
                };
                output.push(json!({
                    "id": format!("fc_{}", i),
                    "type": "function_call",
                    "status": "completed",
                    "call_id": call_id,
                    "name": name,
                    "arguments": serde_json::to_string(arguments).unwrap_or_else(|_| "{}".into()),
                }));
            }
            _ => {}
        }
    }

    if !text_parts.is_empty() {
        output.push(json!({
            "id": format!("msg_{}", output.len()),
            "type": "message",
            "status": "completed",
            "role": "assistant",
            "content": text_parts,
        }));
    }

    let status = if resp.stop_reason == StopReason::MaxTokens {
        "incomplete"
    } else {
        "completed"
    };

    let input_tokens = total_input_tokens(&resp.usage);
    let output_tokens = resp.usage.output_tokens;
    let mut usage = json!({
        "input_tokens": input_tokens,
        "output_tokens": output_tokens,
        "total_tokens": input_tokens + output_tokens,
    });
    if resp.usage.cache_read_tokens > 0 {
        usage["input_tokens_details"] = json!({"cached_tokens": resp.usage.cache_read_tokens});
    }

    Ok(json!({
        "id": resp_id,
        "object": "response",
        "status": status,
        "model": resp.model,
        "output": output,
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
