//! Request translation for this wire protocol.

use crate::protocol::ir::*;
use crate::protocol::ProtocolError;
use serde_json::{json, Map, Value};

fn extract_text_from_chat_content(v: Option<&Value>) -> String {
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

fn decode_chat_content_parts(v: Option<&Value>, out: &mut Vec<ContentPart>) {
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
            if ty == "text" {
                if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                    out.push(ContentPart::Text {
                        text: t.to_string(),
                        cache_control: item.get("cache_control").cloned(),
                    });
                }
            } else if ty == "image_url" {
                if let Some(url) = item
                    .get("image_url")
                    .and_then(|i| i.get("url"))
                    .and_then(|u| u.as_str())
                {
                    if let Some((media_type, data)) = parse_data_uri_base64(url) {
                        out.push(ContentPart::ImageBase64 { media_type, data });
                    } else {
                        out.push(ContentPart::ImageUrl {
                            url: url.to_string(),
                            detail: item
                                .get("image_url")
                                .and_then(|i| i.get("detail"))
                                .and_then(|d| d.as_str())
                                .map(|s| s.to_string()),
                        });
                    }
                }
            }
        }
    }
}

pub fn parse_data_uri_base64(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let media_type = meta.strip_suffix(";base64")?;
    if media_type.is_empty() || data.is_empty() {
        return None;
    }
    Some((media_type.to_string(), data.to_string()))
}

fn decode_tool_content(v: Option<&Value>) -> (String, Vec<ToolResultMedia>) {
    let Some(v) = v else {
        return (String::new(), Vec::new());
    };
    if let Some(s) = v.as_str() {
        return (s.to_string(), Vec::new());
    }
    let mut texts = Vec::new();
    let mut media = Vec::new();
    if let Some(arr) = v.as_array() {
        for item in arr {
            let ty = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if ty == "text" {
                if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                    texts.push(t.to_string());
                }
            } else if ty == "image_url" {
                if let Some(iu) = item.get("image_url") {
                    let url = iu
                        .as_str()
                        .or_else(|| iu.get("url").and_then(|u| u.as_str()));
                    if let Some(url) = url {
                        if let Some((mt, data)) = parse_data_uri_base64(url) {
                            media.push(ToolResultMedia::ImageBase64 {
                                media_type: mt,
                                data,
                            });
                        } else {
                            media.push(ToolResultMedia::ImageUrl {
                                url: url.to_string(),
                                detail: iu
                                    .get("detail")
                                    .and_then(|d| d.as_str())
                                    .map(str::to_string),
                            });
                        }
                    }
                }
            }
        }
    }
    (texts.join("\n"), media)
}

fn tool_result_content_value(content: &str, media: &[ToolResultMedia]) -> Value {
    if media.is_empty() {
        return json!(content);
    }
    let mut parts = Vec::new();
    if !content.is_empty() {
        parts.push(json!({"type": "text", "text": content}));
    }
    for m in media {
        match m {
            ToolResultMedia::ImageUrl { url, detail } => {
                let mut img = json!({"url": url});
                if let Some(d) = detail {
                    img["detail"] = json!(d);
                }
                parts.push(json!({"type": "image_url", "image_url": img}));
            }
            ToolResultMedia::ImageBase64 { media_type, data } => {
                let url = format!("data:{};base64,{}", media_type, data);
                parts.push(json!({"type": "image_url", "image_url": {"url": url}}));
            }
        }
    }
    Value::Array(parts)
}

fn decode_chat_tool_choice(v: &Value) -> Option<ToolChoice> {
    if let Some(s) = v.as_str() {
        return match s {
            "auto" => Some(ToolChoice::Auto),
            "none" => Some(ToolChoice::None),
            "required" => Some(ToolChoice::Required),
            _ => None,
        };
    }
    if let Some(name) = v
        .get("function")
        .and_then(|f| f.get("name"))
        .and_then(|n| n.as_str())
    {
        return Some(ToolChoice::Named(name.to_string()));
    }
    None
}

// ---------- Stream Decoder (OpenAI Chat SSE -> CanonicalStreamEvent) ----------

pub(super) fn decode_request(raw: &Value) -> Result<CanonicalRequest, ProtocolError> {
    let obj = raw
        .as_object()
        .ok_or_else(|| ProtocolError::bad_request("request body must be a JSON object"))?;

    let mut req = CanonicalRequest {
        model: obj
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        stream: obj.get("stream").and_then(|v| v.as_bool()).unwrap_or(false),
        max_output_tokens: obj
            .get("max_completion_tokens")
            .and_then(|v| v.as_i64())
            .or_else(|| obj.get("max_tokens").and_then(|v| v.as_i64())),
        temperature: obj.get("temperature").and_then(|v| v.as_f64()),
        top_p: obj.get("top_p").and_then(|v| v.as_f64()),
        prompt_cache_key: obj
            .get("prompt_cache_key")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        ..Default::default()
    };

    if let Some(stop) = obj.get("stop") {
        if let Some(s) = stop.as_str() {
            req.stop_sequences.push(s.to_string());
        } else if let Some(arr) = stop.as_array() {
            for item in arr {
                if let Some(s) = item.as_str() {
                    req.stop_sequences.push(s.to_string());
                }
            }
        }
    }

    if let Some(effort) = obj
        .get("reasoning_effort")
        .and_then(|v| v.as_str())
        .or_else(|| {
            obj.get("chat_template_kwargs")
                .and_then(|k| k.get("reasoning_effort"))
                .and_then(|v| v.as_str())
        })
        .or_else(|| {
            obj.get("reasoning")
                .and_then(|r| r.get("effort"))
                .and_then(|v| v.as_str())
        })
    {
        req.reasoning = Some(ReasoningConfig {
            effort: Some(effort.to_string()),
            budget_tokens: None,
        });
    } else if let Some(enable) = obj
        .get("enable_thinking")
        .and_then(|v| v.as_bool())
        .or_else(|| {
            obj.get("chat_template_kwargs")
                .and_then(|k| k.get("enable_thinking"))
                .and_then(|v| v.as_bool())
        })
    {
        req.reasoning = Some(ReasoningConfig {
            effort: Some(if enable { "medium" } else { "none" }.to_string()),
            budget_tokens: None,
        });
    }

    if let Some(msgs) = obj.get("messages").and_then(|v| v.as_array()) {
        for m in msgs {
            let role_str = m.get("role").and_then(|r| r.as_str()).unwrap_or("user");
            match role_str {
                "system" | "developer" => {
                    let text = extract_text_from_chat_content(m.get("content"));
                    if !text.is_empty() {
                        req.system.push(SystemBlock {
                            text,
                            cache_control: None,
                        });
                    }
                }
                "tool" => {
                    let tool_call_id = m
                        .get("tool_call_id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let (text, media) = decode_tool_content(m.get("content"));
                    req.messages.push(CanonicalMessage {
                        role: Role::Tool,
                        content: vec![ContentPart::ToolResult {
                            tool_call_id,
                            content: text,
                            is_error: false,
                            media,
                        }],
                    });
                }
                "assistant" => {
                    let mut parts = vec![];
                    if let Some(r) = m
                        .get("reasoning_content")
                        .and_then(|v| v.as_str())
                        .or_else(|| m.get("reasoning").and_then(|v| v.as_str()))
                    {
                        if !r.is_empty() {
                            parts.push(ContentPart::Thinking {
                                text: r.to_string(),
                                signature: None,
                            });
                        }
                    }
                    decode_chat_content_parts(m.get("content"), &mut parts);
                    if let Some(tcs) = m.get("tool_calls").and_then(|v| v.as_array()) {
                        for tc in tcs {
                            let id = tc
                                .get("id")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let func = tc.get("function").unwrap_or(&Value::Null);
                            let name = func
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let args = func
                                .get("arguments")
                                .and_then(|v| v.as_str())
                                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                                .unwrap_or_else(|| json!({}));
                            parts.push(ContentPart::ToolCall {
                                id,
                                name,
                                arguments: args,
                            });
                        }
                    }
                    if !parts.is_empty() {
                        req.messages.push(CanonicalMessage {
                            role: Role::Assistant,
                            content: parts,
                        });
                    }
                }
                _ => {
                    let mut parts = vec![];
                    decode_chat_content_parts(m.get("content"), &mut parts);
                    if parts.is_empty() {
                        parts.push(ContentPart::Text {
                            text: String::new(),
                            cache_control: None,
                        });
                    }
                    req.messages.push(CanonicalMessage {
                        role: Role::User,
                        content: parts,
                    });
                }
            }
        }
    }

    if let Some(tools) = obj.get("tools").and_then(|v| v.as_array()) {
        for t in tools {
            let func = t.get("function").unwrap_or(t);
            let name = func
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if name.is_empty() {
                continue;
            }
            req.tools.push(ToolDefinition {
                name,
                description: func
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                parameters: func.get("parameters").cloned().unwrap_or_else(|| json!({})),
                strict: func.get("strict").and_then(|v| v.as_bool()),
            });
        }
    }

    if let Some(tc) = obj.get("tool_choice") {
        req.tool_choice = decode_chat_tool_choice(tc);
    }
    if let Some(rf) = obj.get("response_format") {
        req.response_format = ResponseFormat::from_openai_chat(rf);
    }

    Ok(req)
}

pub(super) fn encode_request(req: &CanonicalRequest) -> Result<Value, ProtocolError> {
    let mut out = Map::new();
    out.insert("model".into(), json!(req.model));
    if let Some(mt) = req.max_output_tokens {
        if mt > 0 {
            out.insert("max_tokens".into(), json!(mt));
        }
    }
    out.insert("stream".into(), json!(req.stream));
    if req.stream {
        out.insert("stream_options".into(), json!({"include_usage": true}));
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
    if !req.stop_sequences.is_empty() {
        out.insert("stop".into(), json!(req.stop_sequences));
    }
    if let Some(r) = &req.reasoning {
        if let Some(effort) = &r.effort {
            if !effort.eq_ignore_ascii_case("none") && !effort.eq_ignore_ascii_case("off") {
                out.insert("reasoning_effort".into(), json!(effort));
            }
        }
    }
    if let Some(key) = cache_affinity_key(req) {
        out.insert("prompt_cache_key".into(), json!(key));
    }
    if let Some(rf) = &req.response_format {
        if let Some(v) = rf.to_openai_chat_value() {
            out.insert("response_format".into(), v);
        }
    }

    let mut msgs: Vec<Value> = vec![];
    if !req.system.is_empty() {
        let sys_text = req
            .system
            .iter()
            .map(|s| s.text.as_str())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        if !sys_text.is_empty() {
            msgs.push(json!({"role": "system", "content": sys_text}));
        }
    }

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
                        msgs.push(json!({
                            "role": "tool",
                            "tool_call_id": tool_call_id,
                            "content": tool_result_content_value(content, media),
                        }));
                    }
                }
            }
            Role::Assistant => {
                let mut text_parts = vec![];
                let mut thinking_parts = vec![];
                let mut tool_calls = vec![];
                for p in &m.content {
                    match p {
                        ContentPart::Text { text, .. } => {
                            if !text.is_empty() {
                                text_parts.push(text.clone());
                            }
                        }
                        ContentPart::Thinking { text, .. } => {
                            if !text.is_empty() {
                                thinking_parts.push(text.clone());
                            }
                        }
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
                let mut om = Map::new();
                om.insert("role".into(), json!("assistant"));
                om.insert(
                    "content".into(),
                    if text_parts.is_empty() {
                        Value::Null
                    } else {
                        json!(text_parts.join("\n"))
                    },
                );
                if !thinking_parts.is_empty() {
                    om.insert("reasoning_content".into(), json!(thinking_parts.join("\n")));
                }
                if !tool_calls.is_empty() {
                    om.insert("tool_calls".into(), Value::Array(tool_calls));
                }
                msgs.push(Value::Object(om));
            }
            Role::User => {
                let mut has_non_text = false;
                let mut tool_results = vec![];
                let mut user_parts = vec![];
                for p in &m.content {
                    match p {
                        ContentPart::ToolResult {
                            tool_call_id,
                            content,
                            media,
                            ..
                        } => {
                            tool_results.push(json!({
                                "role": "tool",
                                "tool_call_id": tool_call_id,
                                "content": tool_result_content_value(content, media),
                            }));
                        }
                        ContentPart::Text { text, .. } => {
                            user_parts.push(json!({"type": "text", "text": text}));
                        }
                        ContentPart::ImageUrl { url, detail } => {
                            has_non_text = true;
                            let mut img = json!({"url": url});
                            if let Some(d) = detail {
                                img["detail"] = json!(d);
                            }
                            user_parts.push(json!({"type": "image_url", "image_url": img}));
                        }
                        ContentPart::ImageBase64 { media_type, data } => {
                            has_non_text = true;
                            let data_url = format!("data:{};base64,{}", media_type, data);
                            user_parts
                                .push(json!({"type": "image_url", "image_url": {"url": data_url}}));
                        }
                        _ => {}
                    }
                }
                // Tool results must appear before any follow-up user text in OpenAI Chat order
                for tr in tool_results {
                    msgs.push(tr);
                }
                if !user_parts.is_empty() {
                    if !has_non_text {
                        let joined = user_parts
                            .iter()
                            .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                            .collect::<Vec<_>>()
                            .join("\n");
                        msgs.push(json!({"role": "user", "content": joined}));
                    } else {
                        msgs.push(json!({"role": "user", "content": user_parts}));
                    }
                }
            }
        }
    }

    out.insert("messages".into(), Value::Array(msgs));

    if !req.tools.is_empty() {
        let mapped: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                let mut func = json!({
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                });
                if let Some(strict) = t.strict {
                    func["strict"] = json!(strict);
                }
                json!({
                    "type": "function",
                    "function": func,
                })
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
                ToolChoice::Named(name) => {
                    json!({"type": "function", "function": {"name": name}})
                }
            },
        );
    }

    Ok(Value::Object(out))
}

pub(super) fn patch_passthrough_request(
    raw: &mut Value,
    model_id: &str,
    default_max_output_tokens: Option<i64>,
) -> bool {
    let Some(obj) = raw.as_object_mut() else {
        return false;
    };
    let mut modified = false;
    if !model_id.is_empty() {
        let cur = obj.get("model").and_then(|v| v.as_str()).unwrap_or("");
        if cur != model_id {
            obj.insert("model".into(), json!(model_id));
            modified = true;
        }
    }
    if obj.get("max_tokens").is_none()
        && obj.get("max_completion_tokens").is_none()
        && default_max_output_tokens.unwrap_or(0) > 0
    {
        obj.insert(
            "max_tokens".into(),
            json!(default_max_output_tokens.unwrap()),
        );
        modified = true;
    }
    let is_stream = obj.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
    if is_stream && obj.get("stream_options").is_none() {
        obj.insert("stream_options".into(), json!({"include_usage": true}));
        modified = true;
    }
    modified
}
