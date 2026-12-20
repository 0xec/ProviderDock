//! Request translation for this wire protocol.

use crate::protocol::ir::*;
use crate::protocol::ProtocolError;
use serde_json::{json, Map, Value};

pub fn normalize_anthropic_messages(req: &mut Value) -> bool {
    let msgs = match req.get("messages").and_then(|m| m.as_array()) {
        Some(m) => m.clone(),
        None => return false,
    };
    let has_invalid = msgs.iter().any(|m| {
        let r = m.get("role").and_then(|v| v.as_str()).unwrap_or("");
        r != "user" && r != "assistant"
    });
    if !has_invalid {
        return false;
    }
    let mut clean = vec![];
    let mut hoisted: Vec<Value> = vec![];
    for m in &msgs {
        let r = m.get("role").and_then(|v| v.as_str()).unwrap_or("");
        if r == "user" || r == "assistant" {
            clean.push(m.clone());
        } else if let Some(c) = m.get("content") {
            if let Some(s) = c.as_str() {
                if !s.is_empty() {
                    hoisted.push(json!({"type": "text", "text": s}));
                }
            } else if let Some(arr) = c.as_array() {
                hoisted.extend(arr.iter().cloned());
            }
        }
    }
    if !hoisted.is_empty() {
        let existing = req.get("system").cloned().unwrap_or(Value::Null);
        let mut sys_arr: Vec<Value> = if let Some(arr) = existing.as_array() {
            arr.clone()
        } else if let Some(s) = existing.as_str() {
            if s.is_empty() {
                vec![]
            } else {
                vec![json!({"type": "text", "text": s})]
            }
        } else {
            vec![]
        };
        sys_arr.extend(hoisted);
        req["system"] = Value::Array(sys_arr);
    }
    req["messages"] = Value::Array(clean);
    true
}

pub(super) fn decode_request(raw: &Value) -> Result<CanonicalRequest, ProtocolError> {
    let mut normalized = raw.clone();
    normalize_anthropic_messages(&mut normalized);
    let obj = normalized
        .as_object()
        .ok_or_else(|| ProtocolError::bad_request("request body must be a JSON object"))?;

    let mut req = CanonicalRequest {
        model: obj
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        stream: obj.get("stream").and_then(|v| v.as_bool()).unwrap_or(false),
        max_output_tokens: obj.get("max_tokens").and_then(|v| v.as_i64()),
        temperature: obj.get("temperature").and_then(|v| v.as_f64()),
        top_p: obj.get("top_p").and_then(|v| v.as_f64()),
        ..Default::default()
    };

    if let Some(stops) = obj.get("stop_sequences").and_then(|v| v.as_array()) {
        for s in stops {
            if let Some(t) = s.as_str() {
                req.stop_sequences.push(t.to_string());
            }
        }
    }

    let output_effort = obj
        .get("output_config")
        .and_then(|o| o.get("effort"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    req.response_format = obj
        .get("output_config")
        .and_then(|o| o.get("format"))
        .and_then(ResponseFormat::from_anthropic_format);
    if let Some(thinking) = obj.get("thinking").and_then(|v| v.as_object()) {
        let ty = thinking.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if ty == "enabled" || ty == "adaptive" {
            let budget = thinking.get("budget_tokens").and_then(|v| v.as_i64());
            let effort = output_effort.or_else(|| {
                budget.map(|b| {
                    if b <= 3000 {
                        "low".to_string()
                    } else if b <= 12000 {
                        "medium".to_string()
                    } else {
                        "high".to_string()
                    }
                })
            });
            req.reasoning = Some(ReasoningConfig {
                effort,
                budget_tokens: budget,
            });
        }
    } else if let Some(effort) = output_effort {
        req.reasoning = Some(ReasoningConfig {
            effort: Some(effort),
            budget_tokens: None,
        });
    }

    if let Some(sys) = obj.get("system") {
        if let Some(s) = sys.as_str() {
            if !s.is_empty() {
                req.system.push(SystemBlock {
                    text: s.to_string(),
                    cache_control: None,
                });
            }
        } else if let Some(arr) = sys.as_array() {
            for b in arr {
                if let Some(t) = b.get("text").and_then(|v| v.as_str()) {
                    if !t.is_empty() {
                        req.system.push(SystemBlock {
                            text: t.to_string(),
                            cache_control: b.get("cache_control").cloned(),
                        });
                    }
                }
            }
        }
    }

    if let Some(msgs) = obj.get("messages").and_then(|v| v.as_array()) {
        for m in msgs {
            let role_str = m.get("role").and_then(|v| v.as_str()).unwrap_or("user");
            let role = if role_str == "assistant" {
                Role::Assistant
            } else {
                Role::User
            };
            let content = m.get("content").unwrap_or(&Value::Null);
            if let Some(s) = content.as_str() {
                req.messages.push(CanonicalMessage {
                    role,
                    content: vec![ContentPart::Text {
                        text: s.to_string(),
                        cache_control: None,
                    }],
                });
                continue;
            }
            let Some(blocks) = content.as_array() else {
                continue;
            };
            let mut normal_parts = vec![];
            let mut tool_results = vec![];
            for b in blocks {
                let btype = b.get("type").and_then(|v| v.as_str()).unwrap_or("");
                match btype {
                    "text" => {
                        let text = b
                            .get("text")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        normal_parts.push(ContentPart::Text {
                            text,
                            cache_control: b.get("cache_control").cloned(),
                        });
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
                        normal_parts.push(ContentPart::Thinking { text, signature });
                    }
                    "image" => {
                        if let Some(src) = b.get("source") {
                            let st = src.get("type").and_then(|v| v.as_str()).unwrap_or("");
                            if st == "base64" {
                                normal_parts.push(ContentPart::ImageBase64 {
                                    media_type: src
                                        .get("media_type")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("image/png")
                                        .to_string(),
                                    data: src
                                        .get("data")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string(),
                                });
                            } else if st == "url" {
                                if let Some(url) = src.get("url").and_then(|v| v.as_str()) {
                                    normal_parts.push(ContentPart::ImageUrl {
                                        url: url.to_string(),
                                        detail: None,
                                    });
                                }
                            }
                        }
                    }
                    "tool_use" => {
                        normal_parts.push(ContentPart::ToolCall {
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
                    "tool_result" => {
                        let mut tr_text = String::new();
                        let mut media: Vec<ToolResultMedia> = Vec::new();
                        if let Some(c) = b.get("content") {
                            if let Some(s) = c.as_str() {
                                tr_text = s.to_string();
                            } else if let Some(arr) = c.as_array() {
                                let mut texts = Vec::new();
                                for p in arr {
                                    match p.get("type").and_then(|t| t.as_str()) {
                                        Some("text") => {
                                            if let Some(t) = p.get("text").and_then(|t| t.as_str()) {
                                                texts.push(t.to_string());
                                            }
                                        }
                                        Some("image") => {
                                            if let Some(src) = p.get("source") {
                                                match src.get("type").and_then(|t| t.as_str()) {
                                                    Some("base64") => {
                                                        if let (Some(mt), Some(data)) = (
                                                            src.get("media_type").and_then(|v| v.as_str()),
                                                            src.get("data").and_then(|v| v.as_str()),
                                                        ) {
                                                            media.push(ToolResultMedia::ImageBase64 {
                                                                media_type: mt.to_string(),
                                                                data: data.to_string(),
                                                            });
                                                        }
                                                    }
                                                    Some("url") => {
                                                        if let Some(url) =
                                                            src.get("url").and_then(|v| v.as_str())
                                                        {
                                                            media.push(ToolResultMedia::ImageUrl {
                                                                url: url.to_string(),
                                                                detail: None,
                                                            });
                                                        }
                                                    }
                                                    _ => {}
                                                }
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                                tr_text = texts.join("\n");
                            }
                        }
                        tool_results.push(ContentPart::ToolResult {
                            tool_call_id: b
                                .get("tool_use_id")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            content: tr_text,
                            is_error: b.get("is_error").and_then(|v| v.as_bool()).unwrap_or(false),
                            media,
                        });
                    }
                    _ => {}
                }
            }
            if !tool_results.is_empty() {
                req.messages.push(CanonicalMessage {
                    role: Role::Tool,
                    content: tool_results,
                });
            }
            if !normal_parts.is_empty() {
                req.messages.push(CanonicalMessage {
                    role,
                    content: normal_parts,
                });
            }
        }
    }

    if let Some(tools) = obj.get("tools").and_then(|v| v.as_array()) {
        for t in tools {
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
                parameters: t
                    .get("input_schema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                strict: None,
            });
        }
    }

    if let Some(tc) = obj.get("tool_choice").and_then(|v| v.as_object()) {
        req.tool_choice = match tc.get("type").and_then(|v| v.as_str()) {
            Some("auto") => Some(ToolChoice::Auto),
            Some("none") => Some(ToolChoice::None),
            Some("any") => Some(ToolChoice::Required),
            Some("tool") => tc
                .get("name")
                .and_then(|v| v.as_str())
                .map(|n| ToolChoice::Named(n.to_string())),
            _ => None,
        };
    }

    Ok(req)
}

pub(super) fn encode_request(req: &CanonicalRequest) -> Result<Value, ProtocolError> {
    let mut out = Map::new();
    out.insert("model".into(), json!(req.model));
    let mut max_tokens = req.max_output_tokens.unwrap_or(8192).max(1);

    let forced_tool_choice = matches!(
        req.tool_choice,
        Some(ToolChoice::Required) | Some(ToolChoice::Named(_))
    );
    if let Some(r) = &req.reasoning {
        let is_disabled = r
            .effort
            .as_deref()
            .map(|e| e.eq_ignore_ascii_case("none") || e.eq_ignore_ascii_case("off"))
            .unwrap_or(false);
        if !is_disabled && !forced_tool_choice {
            let budget = r.budget_tokens.or_else(|| {
                r.effort.as_deref().and_then(|e| match e {
                    "minimal" => Some(1024),
                    "low" => Some(2048),
                    "medium" => Some(8192),
                    "high" => Some(16384),
                    "xhigh" => Some(24576),
                    "max" => Some(32768),
                    "none" | "off" => None,
                    _ => Some(8192),
                })
            });
            if let Some(raw_b) = budget {
                // Anthropic requires 1024 <= budget_tokens < max_tokens. When the
                // client set an explicit max_tokens, clamp the budget down rather
                // than raising max_tokens above its limit. Only our own default
                // (no client limit) is raised enough to fit the requested budget.
                if req.max_output_tokens.is_none() {
                    let desired = raw_b.max(1024).saturating_add(1024);
                    if max_tokens < desired {
                        max_tokens = desired;
                    }
                }
                if max_tokens > 1024 {
                    let b = raw_b.max(1024).min(max_tokens - 1);
                    out.insert(
                        "thinking".into(),
                        json!({"type": "enabled", "budget_tokens": b}),
                    );
                } else {
                    crate::logger::warn(
                        "providerdock.gateway",
                        &format!(
                            "Skipping Anthropic thinking: max_tokens {} is too small for a 1024-token budget",
                            max_tokens
                        ),
                    );
                }
            }
        }
    }

    out.insert("max_tokens".into(), json!(max_tokens));
    out.insert("stream".into(), json!(req.stream));
    if let Some(t) = req.temperature {
        // Anthropic disallows non-1 temperature when thinking is enabled; only set if no thinking.
        if !out.contains_key("thinking") {
            // Anthropic accepts 0..=1 (OpenAI clients may send values up to 2).
            out.insert("temperature".into(), json!(t.clamp(0.0, 1.0)));
        }
    }
    if let Some(p) = req.top_p {
        if !out.contains_key("thinking") {
            out.insert("top_p".into(), json!(p.clamp(0.0, 1.0)));
        }
    }
    if !req.stop_sequences.is_empty() {
        out.insert("stop_sequences".into(), json!(req.stop_sequences));
    }

    if !req.system.is_empty() {
        let has_cc = req.system.iter().any(|s| s.cache_control.is_some());
        if has_cc {
            let blocks: Vec<Value> = req
                .system
                .iter()
                .map(|s| {
                    let mut b = json!({"type": "text", "text": s.text});
                    if let Some(cc) = &s.cache_control {
                        b["cache_control"] = cc.clone();
                    }
                    b
                })
                .collect();
            out.insert("system".into(), Value::Array(blocks));
        } else {
            let joined = req
                .system
                .iter()
                .map(|s| s.text.as_str())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
            if !joined.is_empty() {
                out.insert("system".into(), json!(joined));
            }
        }
    }

    // Convert messages and coalesce consecutive same-role messages (Anthropic requires user/assistant alternation)
    let mut anth_msgs: Vec<(String, Vec<Value>)> = vec![];
    for m in &req.messages {
        let role_str = match m.role {
            Role::Assistant => "assistant",
            Role::User | Role::Tool => "user",
        };
        let mut blocks = vec![];
        for p in &m.content {
            match p {
                ContentPart::Text {
                    text,
                    cache_control,
                } => {
                    if !text.is_empty() || m.content.len() == 1 {
                        let mut b = json!({"type": "text", "text": text});
                        if let Some(cc) = cache_control {
                            b["cache_control"] = cc.clone();
                        }
                        blocks.push(b);
                    }
                }
                ContentPart::Thinking { text, signature } => {
                    // Only emit thinking blocks when signature exists (Anthropic validates signatures)
                    if let Some(sig) = signature {
                        blocks.push(json!({
                            "type": "thinking",
                            "thinking": text,
                            "signature": sig,
                        }));
                    }
                }
                ContentPart::ImageBase64 { media_type, data } => {
                    blocks.push(json!({
                        "type": "image",
                        "source": {
                            "type": "base64",
                            "media_type": media_type,
                            "data": data,
                        }
                    }));
                }
                ContentPart::ImageUrl { url, .. } => {
                    blocks.push(json!({
                        "type": "image",
                        "source": {
                            "type": "url",
                            "url": url,
                        }
                    }));
                }
                ContentPart::ToolCall {
                    id,
                    name,
                    arguments,
                } => {
                    blocks.push(json!({
                        "type": "tool_use",
                        "id": id,
                        "name": name,
                        "input": if arguments.is_object() { arguments.clone() } else { json!({}) },
                    }));
                }
                ContentPart::ToolResult {
                    tool_call_id,
                    content,
                    is_error,
                    media,
                } => {
                    let content_val = if media.is_empty() {
                        json!(content)
                    } else {
                        let mut content_blocks = Vec::new();
                        if !content.is_empty() {
                            content_blocks.push(json!({"type": "text", "text": content}));
                        }
                        for m in media {
                            match m {
                                ToolResultMedia::ImageBase64 { media_type, data } => {
                                    content_blocks.push(json!({
                                        "type": "image",
                                        "source": {
                                            "type": "base64",
                                            "media_type": media_type,
                                            "data": data,
                                        }
                                    }));
                                }
                                ToolResultMedia::ImageUrl { url, .. } => {
                                    content_blocks.push(json!({
                                        "type": "image",
                                        "source": {
                                            "type": "url",
                                            "url": url,
                                        }
                                    }));
                                }
                            }
                        }
                        Value::Array(content_blocks)
                    };
                    let mut b = json!({
                        "type": "tool_result",
                        "tool_use_id": tool_call_id,
                        "content": content_val,
                    });
                    if *is_error {
                        b["is_error"] = json!(true);
                    }
                    blocks.push(b);
                }
            }
        }
        if blocks.is_empty() {
            continue;
        }
        if let Some((last_role, last_blocks)) = anth_msgs.last_mut() {
            if last_role == role_str {
                last_blocks.extend(blocks);
                continue;
            }
        }
        anth_msgs.push((role_str.to_string(), blocks));
    }

    let messages_val: Vec<Value> = anth_msgs
        .into_iter()
        .map(|(role, blocks)| {
            if blocks.len() == 1
                && blocks[0].get("type").and_then(|v| v.as_str()) == Some("text")
                && blocks[0].get("cache_control").is_none()
            {
                json!({
                    "role": role,
                    "content": blocks[0].get("text").cloned().unwrap_or(json!("")),
                })
            } else {
                json!({"role": role, "content": blocks})
            }
        })
        .collect();
    out.insert("messages".into(), Value::Array(messages_val));

    if !req.tools.is_empty() {
        let mapped: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                let schema = if t.parameters.is_object()
                    && t.parameters
                        .as_object()
                        .map(|o| !o.is_empty())
                        .unwrap_or(false)
                {
                    t.parameters.clone()
                } else {
                    json!({"type": "object", "properties": {}})
                };
                json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": schema,
                })
            })
            .collect();
        out.insert("tools".into(), Value::Array(mapped));
    }

    if !req.tools.is_empty() {
        if let Some(tc) = &req.tool_choice {
            out.insert(
                "tool_choice".into(),
                match tc {
                    ToolChoice::Auto => json!({"type": "auto"}),
                    ToolChoice::None => json!({"type": "none"}),
                    ToolChoice::Required => json!({"type": "any"}),
                    ToolChoice::Named(name) => json!({"type": "tool", "name": name}),
                },
            );
        }
    }

    if let Some(format) = &req.response_format {
        match format.to_anthropic_format_value() {
            Some(v) => {
                out.insert("output_config".into(), json!({ "format": v }));
            }
            None if !matches!(format, ResponseFormat::Text) => {
                crate::logger::warn(
                    "providerdock.gateway",
                    "Anthropic upstream does not support response_format json_object; omitting it",
                );
            }
            None => {}
        }
    }

    Ok(Value::Object(out))
}

pub(super) fn patch_passthrough_request(
    raw: &mut Value,
    model_id: &str,
    default_max_output_tokens: Option<i64>,
) -> bool {
    let mut modified = normalize_anthropic_messages(raw);
    if let Some(obj) = raw.as_object_mut() {
        if !model_id.is_empty() {
            let cur = obj.get("model").and_then(|v| v.as_str()).unwrap_or("");
            if cur != model_id {
                obj.insert("model".into(), json!(model_id));
                modified = true;
            }
        }
        if obj.get("max_tokens").is_none() && default_max_output_tokens.unwrap_or(0) > 0 {
            obj.insert(
                "max_tokens".into(),
                json!(default_max_output_tokens.unwrap()),
            );
            modified = true;
        }
    }
    modified
}
