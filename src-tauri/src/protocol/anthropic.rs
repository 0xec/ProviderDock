use crate::model::WireProtocol;
use crate::protocol::ir::*;
use crate::protocol::{ProtocolCodec, ProtocolError, StreamDecoder, StreamEncoder};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

pub struct AnthropicCodec;

/// Hoist any non-user/assistant messages into the top-level `system` array (Anthropic requirement).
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

impl ProtocolCodec for AnthropicCodec {
    fn protocol(&self) -> WireProtocol {
        WireProtocol::Anthropic
    }

    fn default_path(&self) -> &'static str {
        "/v1/messages"
    }

    fn decode_request(&self, raw: &Value) -> Result<CanonicalRequest, ProtocolError> {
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

        if let Some(thinking) = obj.get("thinking").and_then(|v| v.as_object()) {
            let ty = thinking.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if ty == "enabled" || ty == "adaptive" {
                let budget = thinking.get("budget_tokens").and_then(|v| v.as_i64());
                let effort = budget.map(|b| {
                    if b <= 3000 {
                        "low".to_string()
                    } else if b <= 12000 {
                        "medium".to_string()
                    } else {
                        "high".to_string()
                    }
                });
                req.reasoning = Some(ReasoningConfig {
                    effort,
                    budget_tokens: budget,
                });
            }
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
                            if let Some(c) = b.get("content") {
                                if let Some(s) = c.as_str() {
                                    tr_text = s.to_string();
                                } else if let Some(arr) = c.as_array() {
                                    tr_text = arr
                                        .iter()
                                        .filter_map(|p| {
                                            p.get("text")
                                                .and_then(|t| t.as_str())
                                                .map(|s| s.to_string())
                                        })
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                }
                            }
                            tool_results.push(ContentPart::ToolResult {
                                tool_call_id: b
                                    .get("tool_use_id")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                content: tr_text,
                                is_error: b
                                    .get("is_error")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false),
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

    fn encode_request(&self, req: &CanonicalRequest) -> Result<Value, ProtocolError> {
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
                        "low" => Some(2048),
                        "medium" => Some(8192),
                        "high" => Some(16384),
                        "xhigh" | "max" => Some(32768),
                        "none" | "off" => None,
                        _ => Some(8192),
                    })
                });
                if let Some(raw_b) = budget {
                    let b = raw_b.max(1024);
                    if max_tokens <= b {
                        max_tokens = b + 4096;
                    }
                    out.insert(
                        "thinking".into(),
                        json!({"type": "enabled", "budget_tokens": b}),
                    );
                }
            }
        }

        out.insert("max_tokens".into(), json!(max_tokens));
        out.insert("stream".into(), json!(req.stream));
        if let Some(t) = req.temperature {
            // Anthropic disallows non-1 temperature when thinking is enabled; only set if no thinking
            if !out.contains_key("thinking") {
                out.insert("temperature".into(), json!(t));
            }
        }
        if let Some(p) = req.top_p {
            if !out.contains_key("thinking") {
                out.insert("top_p".into(), json!(p));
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
                    } => {
                        let mut b = json!({
                            "type": "tool_result",
                            "tool_use_id": tool_call_id,
                            "content": content,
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

        Ok(Value::Object(out))
    }

    fn decode_response(&self, raw: &Value) -> Result<CanonicalResponse, ProtocolError> {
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

    fn encode_response(&self, resp: &CanonicalResponse) -> Result<Value, ProtocolError> {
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
        } else {
            resp.usage.input_tokens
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

    fn create_stream_decoder(&self, fallback_model: &str) -> Box<dyn StreamDecoder> {
        Box::new(AnthropicStreamDecoder::new(fallback_model))
    }

    fn create_stream_encoder(&self, model: &str) -> Box<dyn StreamEncoder> {
        Box::new(AnthropicStreamEncoder::new(model))
    }

    fn patch_passthrough_request(
        &self,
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

    fn encode_error(&self, status: u16, message: &str) -> Value {
        json!({
            "type": "error",
            "error": {
                "type": if status >= 500 { "api_error" } else { "invalid_request_error" },
                "message": message,
            }
        })
    }
}

// ---------- Stream Decoder (Anthropic SSE -> CanonicalStreamEvent) ----------

#[derive(Clone, Copy, PartialEq, Eq)]
enum AnthBlockKind {
    Thinking,
    Text,
    ToolCall,
}

struct AnthropicStreamDecoder {
    fallback_model: String,
    started: bool,
    finished: bool,
    blocks: HashMap<usize, AnthBlockKind>,
    stop_reason: StopReason,
    usage: Usage,
}

impl AnthropicStreamDecoder {
    fn new(fallback_model: &str) -> Self {
        Self {
            fallback_model: fallback_model.to_string(),
            started: false,
            finished: false,
            blocks: HashMap::new(),
            stop_reason: StopReason::EndTurn,
            usage: Usage::default(),
        }
    }
}

impl StreamDecoder for AnthropicStreamDecoder {
    fn push_sse_event(
        &mut self,
        event_name: Option<&str>,
        data: &str,
    ) -> Vec<CanonicalStreamEvent> {
        let mut out = vec![];
        let trimmed = data.trim();
        if trimmed.is_empty() {
            return out;
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            return out;
        };
        let ev_type = obj
            .get("type")
            .and_then(|v| v.as_str())
            .or(event_name)
            .unwrap_or("");

        match ev_type {
            "message_start" => {
                self.started = true;
                let msg = obj.get("message").unwrap_or(&Value::Null);
                let id = msg
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("msg_proxy")
                    .to_string();
                let model = msg
                    .get("model")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&self.fallback_model)
                    .to_string();
                if let Some(u) = msg.get("usage") {
                    self.usage.merge_json(u, None);
                }
                out.push(CanonicalStreamEvent::MessageStart { id, model });
                if self.usage.input_tokens > 0 || self.usage.cache_read_tokens > 0 {
                    out.push(CanonicalStreamEvent::UsageUpdate(self.usage.clone()));
                }
            }
            "content_block_start" => {
                let index = obj.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let blk = obj.get("content_block").unwrap_or(&Value::Null);
                let btype = blk.get("type").and_then(|v| v.as_str()).unwrap_or("");
                match btype {
                    "thinking" => {
                        self.blocks.insert(index, AnthBlockKind::Thinking);
                        out.push(CanonicalStreamEvent::ThinkingStart { index });
                    }
                    "text" => {
                        self.blocks.insert(index, AnthBlockKind::Text);
                        out.push(CanonicalStreamEvent::TextStart { index });
                    }
                    "tool_use" => {
                        self.blocks.insert(index, AnthBlockKind::ToolCall);
                        out.push(CanonicalStreamEvent::ToolCallStart {
                            index,
                            id: blk
                                .get("id")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            name: blk
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                        });
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let index = obj.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                let delta = obj.get("delta").unwrap_or(&Value::Null);
                let dtype = delta.get("type").and_then(|v| v.as_str()).unwrap_or("");
                match dtype {
                    "thinking_delta" => {
                        if let Some(t) = delta.get("thinking").and_then(|v| v.as_str()) {
                            out.push(CanonicalStreamEvent::ThinkingDelta {
                                index,
                                text: t.to_string(),
                            });
                        }
                    }
                    "signature_delta" => {
                        if let Some(sig) = delta.get("signature").and_then(|v| v.as_str()) {
                            out.push(CanonicalStreamEvent::ThinkingSignatureDelta {
                                index,
                                signature: sig.to_string(),
                            });
                        }
                    }
                    "text_delta" => {
                        if let Some(t) = delta.get("text").and_then(|v| v.as_str()) {
                            out.push(CanonicalStreamEvent::TextDelta {
                                index,
                                text: t.to_string(),
                            });
                        }
                    }
                    "input_json_delta" => {
                        if let Some(pj) = delta.get("partial_json").and_then(|v| v.as_str()) {
                            out.push(CanonicalStreamEvent::ToolCallArgsDelta {
                                index,
                                partial_json: pj.to_string(),
                            });
                        }
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let index = obj.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                if let Some(kind) = self.blocks.remove(&index) {
                    match kind {
                        AnthBlockKind::Thinking => {
                            out.push(CanonicalStreamEvent::ThinkingEnd { index })
                        }
                        AnthBlockKind::Text => out.push(CanonicalStreamEvent::TextEnd { index }),
                        AnthBlockKind::ToolCall => {
                            out.push(CanonicalStreamEvent::ToolCallEnd { index })
                        }
                    }
                }
            }
            "message_delta" => {
                if let Some(delta) = obj.get("delta") {
                    if let Some(sr) = delta.get("stop_reason").and_then(|v| v.as_str()) {
                        self.stop_reason = match sr {
                            "tool_use" => StopReason::ToolUse,
                            "max_tokens" => StopReason::MaxTokens,
                            "stop_sequence" => StopReason::StopSequence,
                            "end_turn" => StopReason::EndTurn,
                            other => StopReason::Other(other.to_string()),
                        };
                    }
                }
                if let Some(u) = obj.get("usage") {
                    self.usage.merge_json(u, None);
                    out.push(CanonicalStreamEvent::UsageUpdate(self.usage.clone()));
                }
            }
            "message_stop" => {
                self.finished = true;
                out.push(CanonicalStreamEvent::MessageEnd {
                    stop_reason: self.stop_reason.clone(),
                    usage: Some(self.usage.clone()),
                });
            }
            "error" => {
                let msg = obj
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("upstream stream error")
                    .to_string();
                out.push(CanonicalStreamEvent::Error { message: msg });
            }
            _ => {}
        }

        out
    }

    fn finish(&mut self) -> Vec<CanonicalStreamEvent> {
        if self.finished || !self.started {
            return vec![];
        }
        self.finished = true;
        let mut out = vec![];
        let mut remaining: Vec<(usize, AnthBlockKind)> = self.blocks.drain().collect();
        remaining.sort_by_key(|(i, _)| *i);
        for (index, kind) in remaining {
            match kind {
                AnthBlockKind::Thinking => out.push(CanonicalStreamEvent::ThinkingEnd { index }),
                AnthBlockKind::Text => out.push(CanonicalStreamEvent::TextEnd { index }),
                AnthBlockKind::ToolCall => out.push(CanonicalStreamEvent::ToolCallEnd { index }),
            }
        }
        out.push(CanonicalStreamEvent::MessageEnd {
            stop_reason: self.stop_reason.clone(),
            usage: Some(self.usage.clone()),
        });
        out
    }
}

// ---------- Stream Encoder (CanonicalStreamEvent -> Anthropic SSE) ----------

struct AnthropicStreamEncoder {
    model_id: String,
    msg_id: String,
    msg_started: bool,
    finished: bool,
    saw_tool_use: bool,
    next_block: usize,
    index_map: HashMap<usize, usize>,
    open_blocks: Vec<usize>,
    last_usage: Usage,
}

impl AnthropicStreamEncoder {
    fn new(model_id: &str) -> Self {
        Self {
            model_id: model_id.to_string(),
            msg_id: format!("msg_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]),
            msg_started: false,
            finished: false,
            saw_tool_use: false,
            next_block: 0,
            index_map: HashMap::new(),
            open_blocks: vec![],
            last_usage: Usage::default(),
        }
    }

    fn event(name: &str, payload: Value) -> Vec<u8> {
        format!("event: {}\ndata: {}\n\n", name, payload).into_bytes()
    }

    fn ensure_started(&mut self, out: &mut Vec<Vec<u8>>) {
        if self.msg_started {
            return;
        }
        self.msg_started = true;
        out.push(Self::event(
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": self.msg_id,
                    "type": "message",
                    "role": "assistant",
                    "content": [],
                    "model": self.model_id,
                    "stop_reason": null,
                    "stop_sequence": null,
                    "usage": {
                        "input_tokens": self.last_usage.input_tokens,
                        "output_tokens": 0
                    }
                }
            }),
        ));
    }

    fn alloc_block(&mut self, canonical_idx: usize) -> usize {
        let blk = self.next_block;
        self.next_block += 1;
        self.index_map.insert(canonical_idx, blk);
        self.open_blocks.push(blk);
        blk
    }

    fn close_block(&mut self, canonical_idx: usize, out: &mut Vec<Vec<u8>>) {
        if let Some(&blk) = self.index_map.get(&canonical_idx) {
            if let Some(pos) = self.open_blocks.iter().position(|&b| b == blk) {
                self.open_blocks.remove(pos);
                out.push(Self::event(
                    "content_block_stop",
                    json!({"type": "content_block_stop", "index": blk}),
                ));
            }
        }
    }
}

impl StreamEncoder for AnthropicStreamEncoder {
    fn encode_event(&mut self, event: &CanonicalStreamEvent) -> Vec<Vec<u8>> {
        let mut out = vec![];
        match event {
            CanonicalStreamEvent::MessageStart { id, model } => {
                if !id.is_empty() {
                    self.msg_id = id.clone();
                }
                if !model.is_empty() {
                    self.model_id = model.clone();
                }
                self.ensure_started(&mut out);
            }
            CanonicalStreamEvent::ThinkingStart { index } => {
                self.ensure_started(&mut out);
                let blk = self.alloc_block(*index);
                out.push(Self::event(
                    "content_block_start",
                    json!({
                        "type": "content_block_start",
                        "index": blk,
                        "content_block": {"type": "thinking", "thinking": ""}
                    }),
                ));
            }
            CanonicalStreamEvent::ThinkingDelta { index, text } => {
                self.ensure_started(&mut out);
                let blk = match self.index_map.get(index).copied() {
                    Some(b) => b,
                    None => {
                        let b = self.alloc_block(*index);
                        out.push(Self::event(
                            "content_block_start",
                            json!({
                                "type": "content_block_start",
                                "index": b,
                                "content_block": {"type": "thinking", "thinking": ""}
                            }),
                        ));
                        b
                    }
                };
                out.push(Self::event(
                    "content_block_delta",
                    json!({
                        "type": "content_block_delta",
                        "index": blk,
                        "delta": {"type": "thinking_delta", "thinking": text}
                    }),
                ));
            }
            CanonicalStreamEvent::ThinkingSignatureDelta { index, signature } => {
                if let Some(&blk) = self.index_map.get(index) {
                    out.push(Self::event(
                        "content_block_delta",
                        json!({
                            "type": "content_block_delta",
                            "index": blk,
                            "delta": {"type": "signature_delta", "signature": signature}
                        }),
                    ));
                }
            }
            CanonicalStreamEvent::ThinkingEnd { index } => {
                self.close_block(*index, &mut out);
            }
            CanonicalStreamEvent::TextStart { index } => {
                self.ensure_started(&mut out);
                let blk = self.alloc_block(*index);
                out.push(Self::event(
                    "content_block_start",
                    json!({
                        "type": "content_block_start",
                        "index": blk,
                        "content_block": {"type": "text", "text": ""}
                    }),
                ));
            }
            CanonicalStreamEvent::TextDelta { index, text } => {
                self.ensure_started(&mut out);
                let blk = match self.index_map.get(index).copied() {
                    Some(b) => b,
                    None => {
                        let b = self.alloc_block(*index);
                        out.push(Self::event(
                            "content_block_start",
                            json!({
                                "type": "content_block_start",
                                "index": b,
                                "content_block": {"type": "text", "text": ""}
                            }),
                        ));
                        b
                    }
                };
                out.push(Self::event(
                    "content_block_delta",
                    json!({
                        "type": "content_block_delta",
                        "index": blk,
                        "delta": {"type": "text_delta", "text": text}
                    }),
                ));
            }
            CanonicalStreamEvent::TextEnd { index } => {
                self.close_block(*index, &mut out);
            }
            CanonicalStreamEvent::ToolCallStart { index, id, name } => {
                self.ensure_started(&mut out);
                // Anthropic content blocks are strictly sequential; close any still-open block first.
                let prev_open: Vec<usize> = std::mem::take(&mut self.open_blocks);
                for prev in prev_open {
                    out.push(Self::event(
                        "content_block_stop",
                        json!({"type": "content_block_stop", "index": prev}),
                    ));
                }
                self.saw_tool_use = true;
                let blk = self.alloc_block(*index);
                let tool_id = if id.is_empty() {
                    format!("toolu_{}", blk)
                } else {
                    id.clone()
                };
                out.push(Self::event(
                    "content_block_start",
                    json!({
                        "type": "content_block_start",
                        "index": blk,
                        "content_block": {
                            "type": "tool_use",
                            "id": tool_id,
                            "name": name,
                            "input": {}
                        }
                    }),
                ));
            }
            CanonicalStreamEvent::ToolCallArgsDelta {
                index,
                partial_json,
            } => {
                if let Some(&blk) = self.index_map.get(index) {
                    out.push(Self::event(
                        "content_block_delta",
                        json!({
                            "type": "content_block_delta",
                            "index": blk,
                            "delta": {"type": "input_json_delta", "partial_json": partial_json}
                        }),
                    ));
                }
            }
            CanonicalStreamEvent::ToolCallEnd { index } => {
                self.close_block(*index, &mut out);
            }
            CanonicalStreamEvent::UsageUpdate(u) => {
                self.last_usage.merge_usage(u);
            }
            CanonicalStreamEvent::MessageEnd { stop_reason, usage } => {
                if let Some(u) = usage {
                    self.last_usage.merge_usage(u);
                }
                if !self.finished && self.msg_started {
                    self.finished = true;
                    let remaining: Vec<usize> = std::mem::take(&mut self.open_blocks);
                    for blk in remaining {
                        out.push(Self::event(
                            "content_block_stop",
                            json!({"type": "content_block_stop", "index": blk}),
                        ));
                    }
                    let sr = match stop_reason {
                        StopReason::ToolUse => "tool_use",
                        StopReason::MaxTokens => "max_tokens",
                        StopReason::StopSequence => "stop_sequence",
                        _ if self.saw_tool_use => "tool_use",
                        _ => "end_turn",
                    };
                    let uncached_input = if self.last_usage.input_includes_cache {
                        self.last_usage
                            .input_tokens
                            .saturating_sub(self.last_usage.cache_read_tokens)
                    } else {
                        self.last_usage.input_tokens
                    };
                    let mut delta_usage = json!({
                        "input_tokens": uncached_input,
                        "output_tokens": self.last_usage.output_tokens,
                    });
                    if self.last_usage.cache_read_tokens > 0 {
                        delta_usage["cache_read_input_tokens"] =
                            json!(self.last_usage.cache_read_tokens);
                    }
                    if self.last_usage.cache_creation_tokens > 0 {
                        delta_usage["cache_creation_input_tokens"] =
                            json!(self.last_usage.cache_creation_tokens);
                    }
                    out.push(Self::event(
                        "message_delta",
                        json!({
                            "type": "message_delta",
                            "delta": {"stop_reason": sr, "stop_sequence": null},
                            "usage": delta_usage
                        }),
                    ));
                    out.push(Self::event("message_stop", json!({"type": "message_stop"})));
                }
            }
            CanonicalStreamEvent::Error { message } => {
                out.push(Self::event(
                    "error",
                    json!({"type": "error", "error": {"type": "api_error", "message": message}}),
                ));
            }
        }
        out
    }

    fn finish(&mut self) -> Vec<Vec<u8>> {
        if self.finished || !self.msg_started {
            return vec![];
        }
        self.encode_event(&CanonicalStreamEvent::MessageEnd {
            stop_reason: StopReason::EndTurn,
            usage: Some(self.last_usage.clone()),
        })
    }
}
