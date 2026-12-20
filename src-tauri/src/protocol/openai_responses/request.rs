//! Request translation for this wire protocol.

use crate::protocol::ir::*;
use crate::protocol::openai_chat::parse_data_uri_base64;
use crate::protocol::ProtocolError;
use serde_json::{json, Map, Value};

fn push_or_append_assistant(messages: &mut Vec<CanonicalMessage>, part: ContentPart) {
    if let Some(last) = messages.last_mut() {
        if last.role == Role::Assistant {
            last.content.push(part);
            return;
        }
    }
    messages.push(CanonicalMessage {
        role: Role::Assistant,
        content: vec![part],
    });
}

fn extract_responses_text(v: Option<&Value>) -> String {
    let Some(v) = v else {
        return String::new();
    };
    if let Some(s) = v.as_str() {
        return s.to_string();
    }
    if let Some(arr) = v.as_array() {
        return arr
            .iter()
            .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
            .collect::<Vec<_>>()
            .join("\n");
    }
    String::new()
}

fn decode_responses_output(v: Option<&Value>) -> (String, Vec<ToolResultMedia>) {
    let Some(v) = v else {
        return (String::new(), Vec::new());
    };
    if let Some(s) = v.as_str() {
        return (s.to_string(), Vec::new());
    }
    if let Some(arr) = v.as_array() {
        let mut texts = Vec::new();
        let mut media = Vec::new();
        let mut saw_known = arr.is_empty();
        for item in arr {
            let ty = item.get("type").and_then(|t| t.as_str()).unwrap_or("");
            match ty {
                "input_text" | "text" | "output_text" => {
                    saw_known = true;
                    if let Some(t) = item.get("text").and_then(|t| t.as_str()) {
                        texts.push(t.to_string());
                    }
                }
                "input_image" => {
                    saw_known = true;
                    let url = match item.get("image_url") {
                        Some(Value::String(s)) => Some(s.as_str()),
                        Some(other) => other.get("url").and_then(|u| u.as_str()),
                        None => None,
                    };
                    if let Some(url) = url {
                        if let Some((mt, data)) = parse_data_uri_base64(url) {
                            media.push(ToolResultMedia::ImageBase64 {
                                media_type: mt,
                                data,
                            });
                        } else {
                            media.push(ToolResultMedia::ImageUrl {
                                url: url.to_string(),
                                detail: item
                                    .get("detail")
                                    .and_then(|d| d.as_str())
                                    .map(str::to_string),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
        if saw_known {
            return (texts.join("\n"), media);
        }
    }
    (serde_json::to_string(v).unwrap_or_default(), Vec::new())
}

fn responses_tool_output_value(content: &str, media: &[ToolResultMedia]) -> Value {
    if media.is_empty() {
        return json!(content);
    }
    let mut parts = Vec::new();
    if !content.is_empty() {
        parts.push(json!({"type": "input_text", "text": content}));
    }
    for m in media {
        match m {
            ToolResultMedia::ImageUrl { url, detail } => {
                let mut img = json!({"type": "input_image", "image_url": url});
                if let Some(d) = detail {
                    img["detail"] = json!(d);
                }
                parts.push(img);
            }
            ToolResultMedia::ImageBase64 { media_type, data } => {
                parts.push(json!({
                    "type": "input_image",
                    "image_url": format!("data:{};base64,{}", media_type, data)
                }));
            }
        }
    }
    Value::Array(parts)
}

fn decode_responses_content(v: Option<&Value>, out: &mut Vec<ContentPart>) {
    let Some(v) = v else {
        return;
    };
    if let Some(s) = v.as_str() {
        if !s.is_empty() {
            out.push(ContentPart::Text {
                text: s.to_string(),
                cache_control: None,
            });
        }
        return;
    }
    if let Some(arr) = v.as_array() {
        for item in arr {
            let ty = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match ty {
                "input_text" | "output_text" | "text" => {
                    if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                        out.push(ContentPart::Text {
                            text: t.to_string(),
                            cache_control: None,
                        });
                    }
                }
                "input_image" => {
                    if let Some(url) = item.get("image_url").and_then(|v| v.as_str()) {
                        if let Some((media_type, data)) = parse_data_uri_base64(url) {
                            out.push(ContentPart::ImageBase64 { media_type, data });
                        } else {
                            out.push(ContentPart::ImageUrl {
                                url: url.to_string(),
                                detail: item
                                    .get("detail")
                                    .and_then(|v| v.as_str())
                                    .map(|s| s.to_string()),
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

pub(super) fn decode_request(raw: &Value) -> Result<CanonicalRequest, ProtocolError> {
    let obj = raw
        .as_object()
        .ok_or_else(|| ProtocolError::bad_request("request body must be a JSON object"))?;

    if let Some(prev) = obj.get("previous_response_id").and_then(|v| v.as_str()) {
        if !prev.trim().is_empty() {
            return Err(ProtocolError::bad_request(
                    "Stateful `previous_response_id` cannot be translated across protocols; configure a Responses-compatible upstream or send full conversation input.",
                ));
        }
    }

    let mut req = CanonicalRequest {
        model: obj
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        stream: obj.get("stream").and_then(|v| v.as_bool()).unwrap_or(false),
        max_output_tokens: obj.get("max_output_tokens").and_then(|v| v.as_i64()),
        temperature: obj.get("temperature").and_then(|v| v.as_f64()),
        top_p: obj.get("top_p").and_then(|v| v.as_f64()),
        prompt_cache_key: obj
            .get("prompt_cache_key")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        ..Default::default()
    };

    if let Some(instr) = obj.get("instructions").and_then(|v| v.as_str()) {
        if !instr.is_empty() {
            req.system.push(SystemBlock {
                text: instr.to_string(),
                cache_control: None,
            });
        }
    }

    if let Some(reasoning) = obj.get("reasoning").and_then(|v| v.as_object()) {
        if let Some(effort) = reasoning.get("effort").and_then(|v| v.as_str()) {
            req.reasoning = Some(ReasoningConfig {
                effort: Some(effort.to_string()),
                budget_tokens: None,
            });
        }
    }

    if let Some(input) = obj.get("input") {
        if let Some(s) = input.as_str() {
            req.messages.push(CanonicalMessage {
                role: Role::User,
                content: vec![ContentPart::Text {
                    text: s.to_string(),
                    cache_control: None,
                }],
            });
        } else if let Some(items) = input.as_array() {
            for item in items {
                let itype = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                match itype {
                    "function_call" => {
                        let call_id = item
                            .get("call_id")
                            .or_else(|| item.get("id"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let name = item
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let args = item
                            .get("arguments")
                            .and_then(|v| v.as_str())
                            .and_then(|s| serde_json::from_str::<Value>(s).ok())
                            .unwrap_or_else(|| json!({}));
                        push_or_append_assistant(
                            &mut req.messages,
                            ContentPart::ToolCall {
                                id: call_id,
                                name,
                                arguments: args,
                            },
                        );
                    }
                    "function_call_output" => {
                        let call_id = item
                            .get("call_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let (output, media) = decode_responses_output(item.get("output"));
                        req.messages.push(CanonicalMessage {
                            role: Role::Tool,
                            content: vec![ContentPart::ToolResult {
                                tool_call_id: call_id,
                                content: output,
                                is_error: false,
                                media,
                            }],
                        });
                    }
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
                            push_or_append_assistant(
                                &mut req.messages,
                                ContentPart::Thinking {
                                    text,
                                    signature: None,
                                },
                            );
                        }
                    }
                    _ => {
                        // Standard message item (or implicit role/content object)
                        let role_str = item.get("role").and_then(|v| v.as_str()).unwrap_or("user");
                        if role_str == "system" || role_str == "developer" {
                            let txt = extract_responses_text(item.get("content"));
                            if !txt.is_empty() {
                                req.system.push(SystemBlock {
                                    text: txt,
                                    cache_control: None,
                                });
                            }
                        } else {
                            let role = if role_str == "assistant" {
                                Role::Assistant
                            } else {
                                Role::User
                            };
                            let mut parts = vec![];
                            decode_responses_content(item.get("content"), &mut parts);
                            if !parts.is_empty() {
                                if role == Role::Assistant {
                                    for p in parts {
                                        push_or_append_assistant(&mut req.messages, p);
                                    }
                                } else {
                                    req.messages.push(CanonicalMessage {
                                        role,
                                        content: parts,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if let Some(tools) = obj.get("tools").and_then(|v| v.as_array()) {
        for t in tools {
            let ty = t.get("type").and_then(|v| v.as_str()).unwrap_or("function");
            if ty != "function" {
                continue;
            }
            let name = t
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if name.is_empty() {
                continue;
            }
            req.tools.push(ToolDefinition {
                name,
                description: t
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                parameters: t.get("parameters").cloned().unwrap_or_else(|| json!({})),
                strict: t.get("strict").and_then(|v| v.as_bool()),
            });
        }
    }

    if let Some(tc) = obj.get("tool_choice") {
        if let Some(s) = tc.as_str() {
            req.tool_choice = match s {
                "auto" => Some(ToolChoice::Auto),
                "none" => Some(ToolChoice::None),
                "required" => Some(ToolChoice::Required),
                _ => None,
            };
        } else if let Some(name) = tc.get("name").and_then(|v| v.as_str()) {
            req.tool_choice = Some(ToolChoice::Named(name.to_string()));
        }
    }
    if let Some(format) = obj.get("text").and_then(|t| t.get("format")) {
        req.response_format = ResponseFormat::from_responses_format(format);
    }

    Ok(req)
}

pub(super) fn encode_request(req: &CanonicalRequest) -> Result<Value, ProtocolError> {
    let mut out = Map::new();
    out.insert("model".into(), json!(req.model));
    out.insert("stream".into(), json!(req.stream));
    out.insert("store".into(), json!(false));

    if let Some(mt) = req.max_output_tokens {
        if mt > 0 {
            // OpenAI Responses API 规范要求 max_output_tokens >= 16；
            // 跨协议转发 max_tokens: 1 的可用性探针时在此向上钳位，避免上游返回 400。
            out.insert("max_output_tokens".into(), json!(mt.max(16)));
        }
    }
    let reasoning_active = req
        .reasoning
        .as_ref()
        .and_then(|r| r.effort.as_deref())
        .is_some_and(|e| !e.eq_ignore_ascii_case("none") && !e.eq_ignore_ascii_case("off"));
    if let Some(t) = req.temperature {
        // OpenAI reasoning models reject a non-default temperature while reasoning.
        if !reasoning_active {
            out.insert("temperature".into(), json!(t));
        }
    }
    if let Some(p) = req.top_p {
        out.insert("top_p".into(), json!(p));
    }
    if let Some(r) = &req.reasoning {
        if let Some(effort) = &r.effort {
            if !effort.eq_ignore_ascii_case("none") && !effort.eq_ignore_ascii_case("off") {
                out.insert("reasoning".into(), json!({"effort": effort}));
            }
        }
    }
    if let Some(key) = cache_affinity_key(req) {
        out.insert("prompt_cache_key".into(), json!(key));
    }
    if let Some(rf) = &req.response_format {
        if let Some(format) = rf.to_responses_format_value() {
            out.insert("text".into(), json!({"format": format}));
        }
    }

    if !req.system.is_empty() {
        let instructions = req
            .system
            .iter()
            .map(|s| s.text.as_str())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        if !instructions.is_empty() {
            out.insert("instructions".into(), json!(instructions));
        }
    }

    let mut input_items: Vec<Value> = vec![];
    for m in &req.messages {
        match m.role {
            Role::Tool => {
                for p in &m.content {
                    if let ContentPart::ToolResult {
                        tool_call_id,
                        content,
                        media,
                        ..
                    } = p
                    {
                        input_items.push(json!({
                            "type": "function_call_output",
                            "call_id": tool_call_id,
                            "output": responses_tool_output_value(content, media),
                        }));
                    }
                }
            }
            Role::Assistant => {
                let mut text_blocks = vec![];
                let mut calls = vec![];
                for p in &m.content {
                    match p {
                        ContentPart::Text { text, .. } => {
                            if !text.is_empty() {
                                text_blocks.push(json!({"type": "output_text", "text": text}));
                            }
                        }
                        ContentPart::ToolCall {
                            id,
                            name,
                            arguments,
                        } => {
                            calls.push(json!({
                                    "type": "function_call",
                                    "call_id": id,
                                    "name": name,
                                    "arguments": serde_json::to_string(arguments).unwrap_or_else(|_| "{}".into()),
                                }));
                        }
                        _ => {}
                    }
                }
                if !text_blocks.is_empty() {
                    input_items.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": text_blocks,
                    }));
                }
                input_items.extend(calls);
            }
            Role::User => {
                let mut content_blocks = vec![];
                let mut tool_outputs = vec![];
                for p in &m.content {
                    match p {
                        ContentPart::ToolResult {
                            tool_call_id,
                            content,
                            media,
                            ..
                        } => {
                            tool_outputs.push(json!({
                                "type": "function_call_output",
                                "call_id": tool_call_id,
                                "output": responses_tool_output_value(content, media),
                            }));
                        }
                        ContentPart::Text { text, .. } => {
                            content_blocks.push(json!({"type": "input_text", "text": text}));
                        }
                        ContentPart::ImageUrl { url, detail } => {
                            let mut img = json!({"type": "input_image", "image_url": url});
                            if let Some(d) = detail {
                                img["detail"] = json!(d);
                            }
                            content_blocks.push(img);
                        }
                        ContentPart::ImageBase64 { media_type, data } => {
                            content_blocks.push(json!({
                                "type": "input_image",
                                "image_url": format!("data:{};base64,{}", media_type, data),
                            }));
                        }
                        _ => {}
                    }
                }
                input_items.extend(tool_outputs);
                if !content_blocks.is_empty() {
                    input_items.push(json!({
                        "type": "message",
                        "role": "user",
                        "content": content_blocks,
                    }));
                }
            }
        }
    }
    out.insert("input".into(), Value::Array(input_items));

    if !req.tools.is_empty() {
        let mapped: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                let mut obj = json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                });
                if let Some(strict) = t.strict {
                    obj["strict"] = json!(strict);
                }
                obj
            })
            .collect();
        out.insert("tools".into(), Value::Array(mapped));
    }

    if let Some(tc) = &req.tool_choice {
        out.insert(
            "tool_choice".into(),
            match tc {
                ToolChoice::Auto => json!("auto"),
                ToolChoice::None => json!("none"),
                ToolChoice::Required => json!("required"),
                ToolChoice::Named(name) => json!({"type": "function", "name": name}),
            },
        );
    }

    Ok(Value::Object(out))
}

pub(super) fn patch_passthrough_request(
    raw: &mut Value,
    model_id: &str,
    _default_max_output_tokens: Option<i64>,
) -> bool {
    let Some(obj) = raw.as_object_mut() else {
        return false;
    };
    if !model_id.is_empty() {
        let cur = obj.get("model").and_then(|v| v.as_str()).unwrap_or("");
        if cur != model_id {
            obj.insert("model".into(), json!(model_id));
            return true;
        }
    }
    false
}
