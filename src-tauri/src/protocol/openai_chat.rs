use crate::model::WireProtocol;
use crate::protocol::ir::*;
use crate::protocol::{ProtocolCodec, ProtocolError, StreamDecoder, StreamEncoder};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

pub struct OpenAiChatCodec;

impl ProtocolCodec for OpenAiChatCodec {
    fn protocol(&self) -> WireProtocol {
        WireProtocol::OpenAiChat
    }

    fn default_path(&self) -> &'static str {
        "/v1/chat/completions"
    }

    fn decode_request(&self, raw: &Value) -> Result<CanonicalRequest, ProtocolError> {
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
                .or_else(|| obj.get("max_tokens"))
                .and_then(|v| v.as_i64()),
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

        if let Some(effort) = obj.get("reasoning_effort").and_then(|v| v.as_str()) {
            req.reasoning = Some(ReasoningConfig {
                effort: Some(effort.to_string()),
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
                        let text = extract_text_from_chat_content(m.get("content"));
                        req.messages.push(CanonicalMessage {
                            role: Role::Tool,
                            content: vec![ContentPart::ToolResult {
                                tool_call_id,
                                content: text,
                                is_error: false,
                            }],
                        });
                    }
                    "assistant" => {
                        let mut parts = vec![];
                        if let Some(r) = m
                            .get("reasoning_content")
                            .or_else(|| m.get("reasoning"))
                            .and_then(|v| v.as_str())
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

        Ok(req)
    }

    fn encode_request(&self, req: &CanonicalRequest) -> Result<Value, ProtocolError> {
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
        if let Some(t) = req.temperature {
            out.insert("temperature".into(), json!(t));
        }
        if let Some(p) = req.top_p {
            out.insert("top_p".into(), json!(p));
        }
        if !req.stop_sequences.is_empty() {
            out.insert("stop".into(), json!(req.stop_sequences));
        }
        if let Some(r) = &req.reasoning {
            if let Some(effort) = &r.effort {
                out.insert("reasoning_effort".into(), json!(effort));
            }
        }
        if let Some(key) = &req.prompt_cache_key {
            out.insert("prompt_cache_key".into(), json!(key));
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
                            ..
                        } = p
                        {
                            msgs.push(json!({
                                "role": "tool",
                                "tool_call_id": tool_call_id,
                                "content": content,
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
                                ..
                            } => {
                                tool_results.push(json!({
                                    "role": "tool",
                                    "tool_call_id": tool_call_id,
                                    "content": content,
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
                                user_parts.push(
                                    json!({"type": "image_url", "image_url": {"url": data_url}}),
                                );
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

    fn decode_response(&self, raw: &Value) -> Result<CanonicalResponse, ProtocolError> {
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
                    .or_else(|| msg.get("reasoning"))
                    .and_then(|v| v.as_str())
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

    fn encode_response(&self, resp: &CanonicalResponse) -> Result<Value, ProtocolError> {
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

    fn create_stream_decoder(&self, fallback_model: &str) -> Box<dyn StreamDecoder> {
        Box::new(OpenAiChatStreamDecoder::new(fallback_model))
    }

    fn create_stream_encoder(&self, model: &str) -> Box<dyn StreamEncoder> {
        Box::new(OpenAiChatStreamEncoder::new(model))
    }

    fn patch_passthrough_request(
        &self,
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

    fn encode_error(&self, status: u16, message: &str) -> Value {
        json!({
            "error": {
                "message": message,
                "type": if status >= 500 { "server_error" } else { "invalid_request_error" },
                "code": status,
            }
        })
    }
}

// ---------- Helpers ----------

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

struct OpenAiChatStreamDecoder {
    fallback_model: String,
    started: bool,
    finished: bool,
    next_index: usize,
    active_thinking: Option<usize>,
    active_text: Option<usize>,
    active_tool: Option<usize>,
    tool_indices: HashMap<i64, usize>,
    closed_tools: std::collections::HashSet<usize>,
    next_synthetic_tool_raw: i64,
    stop_reason: StopReason,
    usage: Usage,
}

impl OpenAiChatStreamDecoder {
    fn new(fallback_model: &str) -> Self {
        Self {
            fallback_model: fallback_model.to_string(),
            started: false,
            finished: false,
            next_index: 0,
            active_thinking: None,
            active_text: None,
            active_tool: None,
            tool_indices: HashMap::new(),
            closed_tools: std::collections::HashSet::new(),
            next_synthetic_tool_raw: -1,
            stop_reason: StopReason::EndTurn,
            usage: Usage::default(),
        }
    }

    fn close_thinking(&mut self, out: &mut Vec<CanonicalStreamEvent>) {
        if let Some(idx) = self.active_thinking.take() {
            out.push(CanonicalStreamEvent::ThinkingEnd { index: idx });
        }
    }

    fn close_text(&mut self, out: &mut Vec<CanonicalStreamEvent>) {
        if let Some(idx) = self.active_text.take() {
            out.push(CanonicalStreamEvent::TextEnd { index: idx });
        }
    }
}

impl StreamDecoder for OpenAiChatStreamDecoder {
    fn push_sse_event(
        &mut self,
        _event_name: Option<&str>,
        data: &str,
    ) -> Vec<CanonicalStreamEvent> {
        let mut out = vec![];
        let trimmed = data.trim();
        if trimmed.is_empty() || trimmed == "[DONE]" {
            return out;
        }
        let Ok(obj) = serde_json::from_str::<Value>(trimmed) else {
            return out;
        };

        if !self.started {
            self.started = true;
            let id = obj
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("msg_proxy")
                .to_string();
            let model = obj
                .get("model")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(&self.fallback_model)
                .to_string();
            out.push(CanonicalStreamEvent::MessageStart { id, model });
        }

        if let Some(u) = obj.get("usage") {
            if u.is_object() {
                self.usage.merge_json(u, None);
                out.push(CanonicalStreamEvent::UsageUpdate(self.usage.clone()));
            }
        }

        let Some(ch) = obj
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|a| a.first())
        else {
            return out;
        };

        let delta = ch.get("delta").unwrap_or(&Value::Null);
        let reasoning = delta
            .get("reasoning_content")
            .and_then(|v| v.as_str())
            .or_else(|| delta.get("reasoning").and_then(|v| v.as_str()))
            .unwrap_or("");
        if !reasoning.is_empty() {
            let idx = match self.active_thinking {
                Some(i) => i,
                None => {
                    let i = self.next_index;
                    self.next_index += 1;
                    self.active_thinking = Some(i);
                    out.push(CanonicalStreamEvent::ThinkingStart { index: i });
                    i
                }
            };
            out.push(CanonicalStreamEvent::ThinkingDelta {
                index: idx,
                text: reasoning.to_string(),
            });
        }

        let text = delta.get("content").and_then(|v| v.as_str()).unwrap_or("");
        if !text.is_empty() {
            self.close_thinking(&mut out);
            let idx = match self.active_text {
                Some(i) => i,
                None => {
                    let i = self.next_index;
                    self.next_index += 1;
                    self.active_text = Some(i);
                    out.push(CanonicalStreamEvent::TextStart { index: i });
                    i
                }
            };
            out.push(CanonicalStreamEvent::TextDelta {
                index: idx,
                text: text.to_string(),
            });
        }

        if let Some(tcs) = delta.get("tool_calls").and_then(|v| v.as_array()) {
            self.close_thinking(&mut out);
            self.close_text(&mut out);
            for tc in tcs {
                let raw_idx = match tc.get("index").and_then(|v| v.as_i64()) {
                    Some(idx) => idx,
                    None => {
                        // Some OpenAI-compatible streams omit `index` on subsequent tool calls.
                        let has_new_id = tc
                            .get("id")
                            .and_then(|v| v.as_str())
                            .map(|s| !s.is_empty())
                            .unwrap_or(false);
                        if has_new_id || self.tool_indices.is_empty() {
                            let syn = self.next_synthetic_tool_raw;
                            self.next_synthetic_tool_raw -= 1;
                            syn
                        } else {
                            self.next_synthetic_tool_raw + 1
                        }
                    }
                };
                let f = tc.get("function").unwrap_or(&Value::Null);
                let blk = match self.tool_indices.get(&raw_idx) {
                    Some(&i) => i,
                    None => {
                        if let Some(prev) = self.active_tool.take() {
                            if self.closed_tools.insert(prev) {
                                out.push(CanonicalStreamEvent::ToolCallEnd { index: prev });
                            }
                        }
                        let i = self.next_index;
                        self.next_index += 1;
                        self.tool_indices.insert(raw_idx, i);
                        self.active_tool = Some(i);
                        let id = tc
                            .get("id")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| format!("call_{}", i));
                        let name = f
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        out.push(CanonicalStreamEvent::ToolCallStart { index: i, id, name });
                        i
                    }
                };
                if let Some(args) = f.get("arguments").and_then(|v| v.as_str()) {
                    if !args.is_empty() {
                        out.push(CanonicalStreamEvent::ToolCallArgsDelta {
                            index: blk,
                            partial_json: args.to_string(),
                        });
                    }
                }
            }
        }

        if let Some(fr) = ch.get("finish_reason").and_then(|v| v.as_str()) {
            self.stop_reason = match fr {
                "tool_calls" | "function_call" => StopReason::ToolUse,
                "length" => StopReason::MaxTokens,
                "content_filter" => StopReason::ContentFilter,
                "stop" => StopReason::EndTurn,
                other => StopReason::Other(other.to_string()),
            };
        }

        out
    }

    fn finish(&mut self) -> Vec<CanonicalStreamEvent> {
        if self.finished || !self.started {
            return vec![];
        }
        self.finished = true;
        let mut out = vec![];
        self.close_thinking(&mut out);
        self.close_text(&mut out);
        let mut tool_idxs: Vec<usize> = self.tool_indices.values().copied().collect();
        tool_idxs.sort();
        let has_tools = !tool_idxs.is_empty();
        for idx in tool_idxs {
            if self.closed_tools.insert(idx) {
                out.push(CanonicalStreamEvent::ToolCallEnd { index: idx });
            }
        }
        let stop_reason = match &self.stop_reason {
            StopReason::EndTurn if has_tools => StopReason::ToolUse,
            other => other.clone(),
        };
        out.push(CanonicalStreamEvent::MessageEnd {
            stop_reason,
            usage: Some(self.usage.clone()),
        });
        out
    }
}

// ---------- Stream Encoder (CanonicalStreamEvent -> OpenAI Chat SSE) ----------

struct OpenAiChatStreamEncoder {
    id: String,
    model: String,
    sent_role: bool,
    finished: bool,
    tool_slot_map: HashMap<usize, usize>,
    tool_has_args: std::collections::HashSet<usize>,
    next_tool_slot: usize,
    last_usage: Option<Usage>,
}

impl OpenAiChatStreamEncoder {
    fn new(model: &str) -> Self {
        Self {
            id: format!(
                "chatcmpl_{}",
                &uuid::Uuid::new_v4().simple().to_string()[..16]
            ),
            model: model.to_string(),
            sent_role: false,
            finished: false,
            tool_slot_map: HashMap::new(),
            tool_has_args: std::collections::HashSet::new(),
            next_tool_slot: 0,
            last_usage: None,
        }
    }

    fn sse_data(payload: Value) -> Vec<u8> {
        format!("data: {}\n\n", payload).into_bytes()
    }

    fn chunk_with_delta(&mut self, delta: Value, finish_reason: Value) -> Vec<u8> {
        let mut d = delta;
        if !self.sent_role {
            self.sent_role = true;
            if let Some(obj) = d.as_object_mut() {
                obj.insert("role".into(), json!("assistant"));
            }
        }
        Self::sse_data(json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "model": self.model,
            "choices": [{
                "index": 0,
                "delta": d,
                "finish_reason": finish_reason,
            }]
        }))
    }
}

impl StreamEncoder for OpenAiChatStreamEncoder {
    fn encode_event(&mut self, event: &CanonicalStreamEvent) -> Vec<Vec<u8>> {
        let mut out = vec![];
        match event {
            CanonicalStreamEvent::MessageStart { id, model } => {
                if !id.is_empty() {
                    self.id = id.clone();
                }
                if !model.is_empty() {
                    self.model = model.clone();
                }
            }
            CanonicalStreamEvent::ThinkingDelta { text, .. } => {
                if !text.is_empty() {
                    out.push(
                        self.chunk_with_delta(json!({"reasoning_content": text}), Value::Null),
                    );
                }
            }
            CanonicalStreamEvent::TextDelta { text, .. } => {
                if !text.is_empty() {
                    out.push(self.chunk_with_delta(json!({"content": text}), Value::Null));
                }
            }
            CanonicalStreamEvent::ToolCallStart { index, id, name } => {
                let slot = *self.tool_slot_map.entry(*index).or_insert_with(|| {
                    let s = self.next_tool_slot;
                    self.next_tool_slot += 1;
                    s
                });
                out.push(self.chunk_with_delta(
                    json!({
                        "tool_calls": [{
                            "index": slot,
                            "id": id,
                            "type": "function",
                            "function": {
                                "name": name,
                                "arguments": ""
                            }
                        }]
                    }),
                    Value::Null,
                ));
            }
            CanonicalStreamEvent::ToolCallArgsDelta {
                index,
                partial_json,
            } => {
                let slot = *self.tool_slot_map.entry(*index).or_insert_with(|| {
                    let s = self.next_tool_slot;
                    self.next_tool_slot += 1;
                    s
                });
                if !partial_json.is_empty() {
                    self.tool_has_args.insert(*index);
                }
                out.push(self.chunk_with_delta(
                    json!({
                        "tool_calls": [{
                            "index": slot,
                            "function": {
                                "arguments": partial_json
                            }
                        }]
                    }),
                    Value::Null,
                ));
            }
            CanonicalStreamEvent::ToolCallEnd { index } => {
                if let Some(&slot) = self.tool_slot_map.get(index) {
                    if !self.tool_has_args.contains(index) {
                        self.tool_has_args.insert(*index);
                        out.push(self.chunk_with_delta(
                            json!({
                                "tool_calls": [{
                                    "index": slot,
                                    "function": {
                                        "arguments": "{}"
                                    }
                                }]
                            }),
                            Value::Null,
                        ));
                    }
                }
            }
            CanonicalStreamEvent::UsageUpdate(u) => {
                self.last_usage = Some(u.clone());
            }
            CanonicalStreamEvent::MessageEnd { stop_reason, usage } => {
                if let Some(u) = usage {
                    self.last_usage = Some(u.clone());
                }
                if !self.finished {
                    self.finished = true;
                    let fr = match stop_reason {
                        StopReason::ToolUse => "tool_calls",
                        StopReason::MaxTokens => "length",
                        StopReason::ContentFilter => "content_filter",
                        _ => "stop",
                    };
                    out.push(self.chunk_with_delta(json!({}), json!(fr)));
                    if let Some(u) = &self.last_usage {
                        let prompt = total_input_tokens(u);
                        let mut u_json = json!({
                            "prompt_tokens": prompt,
                            "completion_tokens": u.output_tokens,
                            "total_tokens": prompt + u.output_tokens,
                        });
                        if u.cache_read_tokens > 0 {
                            u_json["prompt_tokens_details"] =
                                json!({"cached_tokens": u.cache_read_tokens});
                        }
                        out.push(Self::sse_data(json!({
                            "id": self.id,
                            "object": "chat.completion.chunk",
                            "model": self.model,
                            "choices": [],
                            "usage": u_json,
                        })));
                    }
                    out.push(b"data: [DONE]\n\n".to_vec());
                }
            }
            CanonicalStreamEvent::Error { message } => {
                out.push(Self::sse_data(json!({"error": {"message": message}})));
            }
            _ => {}
        }
        out
    }

    fn finish(&mut self) -> Vec<Vec<u8>> {
        if self.finished {
            return vec![];
        }
        self.encode_event(&CanonicalStreamEvent::MessageEnd {
            stop_reason: StopReason::EndTurn,
            usage: self.last_usage.clone(),
        })
    }
}
