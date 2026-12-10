use crate::model::WireProtocol;
use crate::protocol::ir::*;
use crate::protocol::openai_chat::parse_data_uri_base64;
use crate::protocol::{ProtocolCodec, ProtocolError, StreamDecoder, StreamEncoder};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

pub struct OpenAiResponsesCodec;

impl ProtocolCodec for OpenAiResponsesCodec {
    fn protocol(&self) -> WireProtocol {
        WireProtocol::OpenAiResponses
    }

    fn default_path(&self) -> &'static str {
        "/v1/responses"
    }

    fn decode_request(&self, raw: &Value) -> Result<CanonicalRequest, ProtocolError> {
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
                            let output = match item.get("output") {
                                Some(Value::String(s)) => s.clone(),
                                Some(other) => serde_json::to_string(other).unwrap_or_default(),
                                None => String::new(),
                            };
                            req.messages.push(CanonicalMessage {
                                role: Role::Tool,
                                content: vec![ContentPart::ToolResult {
                                    tool_call_id: call_id,
                                    content: output,
                                    is_error: false,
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
                            let role_str =
                                item.get("role").and_then(|v| v.as_str()).unwrap_or("user");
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

        Ok(req)
    }

    fn encode_request(&self, req: &CanonicalRequest) -> Result<Value, ProtocolError> {
        let mut out = Map::new();
        out.insert("model".into(), json!(req.model));
        out.insert("stream".into(), json!(req.stream));
        out.insert("store".into(), json!(false));

        if let Some(mt) = req.max_output_tokens {
            if mt > 0 {
                out.insert("max_output_tokens".into(), json!(mt));
            }
        }
        if let Some(t) = req.temperature {
            out.insert("temperature".into(), json!(t));
        }
        if let Some(p) = req.top_p {
            out.insert("top_p".into(), json!(p));
        }
        if let Some(r) = &req.reasoning {
            if let Some(effort) = &r.effort {
                out.insert("reasoning".into(), json!({"effort": effort}));
            }
        }
        if let Some(key) = &req.prompt_cache_key {
            out.insert("prompt_cache_key".into(), json!(key));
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
                            ..
                        } = p
                        {
                            input_items.push(json!({
                                "type": "function_call_output",
                                "call_id": tool_call_id,
                                "output": content,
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
                                ..
                            } => {
                                tool_outputs.push(json!({
                                    "type": "function_call_output",
                                    "call_id": tool_call_id,
                                    "output": content,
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

    fn decode_response(&self, raw: &Value) -> Result<CanonicalResponse, ProtocolError> {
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

    fn encode_response(&self, resp: &CanonicalResponse) -> Result<Value, ProtocolError> {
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

    fn create_stream_decoder(&self, fallback_model: &str) -> Box<dyn StreamDecoder> {
        Box::new(OpenAiResponsesStreamDecoder::new(fallback_model))
    }

    fn create_stream_encoder(&self, model: &str) -> Box<dyn StreamEncoder> {
        Box::new(OpenAiResponsesStreamEncoder::new(model))
    }

    fn patch_passthrough_request(
        &self,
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

// ---------- Stream Decoder (OpenAI Responses SSE -> CanonicalStreamEvent) ----------

#[derive(Clone, Copy, PartialEq, Eq)]
enum RespItemKind {
    Reasoning,
    Message,
    FunctionCall,
}

struct OpenAiResponsesStreamDecoder {
    fallback_model: String,
    started: bool,
    finished: bool,
    items: HashMap<usize, RespItemKind>,
    has_tool: bool,
    stop_reason: StopReason,
    usage: Usage,
}

impl OpenAiResponsesStreamDecoder {
    fn new(fallback_model: &str) -> Self {
        Self {
            fallback_model: fallback_model.to_string(),
            started: false,
            finished: false,
            items: HashMap::new(),
            has_tool: false,
            stop_reason: StopReason::EndTurn,
            usage: Usage::default(),
        }
    }
}

impl StreamDecoder for OpenAiResponsesStreamDecoder {
    fn push_sse_event(
        &mut self,
        event_name: Option<&str>,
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
        let ev_type = obj
            .get("type")
            .and_then(|v| v.as_str())
            .or(event_name)
            .unwrap_or("");

        match ev_type {
            "response.created" => {
                if !self.started {
                    self.started = true;
                    let r = obj.get("response").unwrap_or(&Value::Null);
                    let id = r
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("resp_proxy")
                        .to_string();
                    let model = r
                        .get("model")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&self.fallback_model)
                        .to_string();
                    out.push(CanonicalStreamEvent::MessageStart { id, model });
                }
            }
            "response.output_item.added" => {
                let idx = obj
                    .get("output_index")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as usize;
                let item = obj.get("item").unwrap_or(&Value::Null);
                let itype = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
                match itype {
                    "reasoning" => {
                        self.items.insert(idx, RespItemKind::Reasoning);
                        out.push(CanonicalStreamEvent::ThinkingStart { index: idx });
                    }
                    "message" => {
                        self.items.insert(idx, RespItemKind::Message);
                        out.push(CanonicalStreamEvent::TextStart { index: idx });
                    }
                    "function_call" => {
                        self.has_tool = true;
                        self.items.insert(idx, RespItemKind::FunctionCall);
                        let id = item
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
                        out.push(CanonicalStreamEvent::ToolCallStart {
                            index: idx,
                            id,
                            name,
                        });
                    }
                    _ => {}
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                let idx = obj
                    .get("output_index")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as usize;
                if let Some(d) = obj.get("delta").and_then(|v| v.as_str()) {
                    if !d.is_empty() {
                        out.push(CanonicalStreamEvent::ThinkingDelta {
                            index: idx,
                            text: d.to_string(),
                        });
                    }
                }
            }
            "response.output_text.delta" => {
                let idx = obj
                    .get("output_index")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as usize;
                if let Some(d) = obj.get("delta").and_then(|v| v.as_str()) {
                    if !d.is_empty() {
                        out.push(CanonicalStreamEvent::TextDelta {
                            index: idx,
                            text: d.to_string(),
                        });
                    }
                }
            }
            "response.function_call_arguments.delta" => {
                let idx = obj
                    .get("output_index")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as usize;
                if let Some(d) = obj.get("delta").and_then(|v| v.as_str()) {
                    if !d.is_empty() {
                        out.push(CanonicalStreamEvent::ToolCallArgsDelta {
                            index: idx,
                            partial_json: d.to_string(),
                        });
                    }
                }
            }
            "response.output_item.done" => {
                let idx = obj
                    .get("output_index")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as usize;
                if let Some(kind) = self.items.remove(&idx) {
                    match kind {
                        RespItemKind::Reasoning => {
                            out.push(CanonicalStreamEvent::ThinkingEnd { index: idx })
                        }
                        RespItemKind::Message => {
                            out.push(CanonicalStreamEvent::TextEnd { index: idx })
                        }
                        RespItemKind::FunctionCall => {
                            out.push(CanonicalStreamEvent::ToolCallEnd { index: idx })
                        }
                    }
                }
            }
            "response.completed" | "response.incomplete" => {
                let r = obj.get("response").unwrap_or(&Value::Null);
                if let Some(u) = r.get("usage") {
                    self.usage.merge_json(u, None);
                    out.push(CanonicalStreamEvent::UsageUpdate(self.usage.clone()));
                }
                self.stop_reason = if ev_type == "response.incomplete" {
                    StopReason::MaxTokens
                } else if self.has_tool {
                    StopReason::ToolUse
                } else {
                    StopReason::EndTurn
                };
                self.finished = true;
                out.push(CanonicalStreamEvent::MessageEnd {
                    stop_reason: self.stop_reason.clone(),
                    usage: Some(self.usage.clone()),
                });
            }
            "response.failed" | "error" => {
                let msg = obj
                    .get("response")
                    .and_then(|r| r.get("error"))
                    .and_then(|e| e.get("message"))
                    .and_then(|v| v.as_str())
                    .or_else(|| {
                        obj.get("error")
                            .and_then(|e| e.get("message"))
                            .and_then(|v| v.as_str())
                    })
                    .unwrap_or("upstream response failed")
                    .to_string();
                self.finished = true;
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
        let mut remaining: Vec<(usize, RespItemKind)> = self.items.drain().collect();
        remaining.sort_by_key(|(i, _)| *i);
        for (idx, kind) in remaining {
            match kind {
                RespItemKind::Reasoning => {
                    out.push(CanonicalStreamEvent::ThinkingEnd { index: idx })
                }
                RespItemKind::Message => out.push(CanonicalStreamEvent::TextEnd { index: idx }),
                RespItemKind::FunctionCall => {
                    out.push(CanonicalStreamEvent::ToolCallEnd { index: idx })
                }
            }
        }
        out.push(CanonicalStreamEvent::MessageEnd {
            stop_reason: if self.has_tool {
                StopReason::ToolUse
            } else {
                self.stop_reason.clone()
            },
            usage: Some(self.usage.clone()),
        });
        out
    }
}

// ---------- Stream Encoder (CanonicalStreamEvent -> OpenAI Responses SSE) ----------

enum RespEncItem {
    Reasoning {
        output_index: usize,
        item_id: String,
        text: String,
    },
    Message {
        output_index: usize,
        item_id: String,
        text: String,
    },
    FunctionCall {
        output_index: usize,
        item_id: String,
        call_id: String,
        name: String,
        arguments: String,
    },
}

struct OpenAiResponsesStreamEncoder {
    resp_id: String,
    model: String,
    started: bool,
    finished: bool,
    next_output_index: usize,
    active_items: HashMap<usize, RespEncItem>,
    completed_output: Vec<Value>,
    usage: Usage,
}

impl OpenAiResponsesStreamEncoder {
    fn new(model: &str) -> Self {
        Self {
            resp_id: format!("resp_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]),
            model: model.to_string(),
            started: false,
            finished: false,
            next_output_index: 0,
            active_items: HashMap::new(),
            completed_output: vec![],
            usage: Usage::default(),
        }
    }

    fn event(name: &str, payload: Value) -> Vec<u8> {
        format!("event: {}\ndata: {}\n\n", name, payload).into_bytes()
    }

    fn ensure_started(&mut self, out: &mut Vec<Vec<u8>>) {
        if self.started {
            return;
        }
        self.started = true;
        let base_resp = json!({
            "id": self.resp_id,
            "object": "response",
            "status": "in_progress",
            "model": self.model,
            "output": [],
        });
        out.push(Self::event(
            "response.created",
            json!({"type": "response.created", "response": base_resp}),
        ));
        out.push(Self::event(
            "response.in_progress",
            json!({"type": "response.in_progress", "response": base_resp}),
        ));
    }

    fn close_item(&mut self, canonical_idx: usize, out: &mut Vec<Vec<u8>>) {
        let Some(item) = self.active_items.remove(&canonical_idx) else {
            return;
        };
        match item {
            RespEncItem::Reasoning {
                output_index,
                item_id,
                text,
            } => {
                out.push(Self::event(
                    "response.reasoning_summary_text.done",
                    json!({
                        "type": "response.reasoning_summary_text.done",
                        "item_id": item_id,
                        "output_index": output_index,
                        "summary_index": 0,
                        "text": text,
                    }),
                ));
                let done_item = json!({
                    "id": item_id,
                    "type": "reasoning",
                    "status": "completed",
                    "summary": [{"type": "summary_text", "text": text}],
                });
                out.push(Self::event(
                    "response.output_item.done",
                    json!({
                        "type": "response.output_item.done",
                        "output_index": output_index,
                        "item": done_item,
                    }),
                ));
                self.completed_output.push(done_item);
            }
            RespEncItem::Message {
                output_index,
                item_id,
                text,
            } => {
                out.push(Self::event(
                    "response.output_text.done",
                    json!({
                        "type": "response.output_text.done",
                        "item_id": item_id,
                        "output_index": output_index,
                        "content_index": 0,
                        "text": text,
                    }),
                ));
                let part = json!({"type": "output_text", "text": text, "annotations": []});
                out.push(Self::event(
                    "response.content_part.done",
                    json!({
                        "type": "response.content_part.done",
                        "item_id": item_id,
                        "output_index": output_index,
                        "content_index": 0,
                        "part": part,
                    }),
                ));
                let done_item = json!({
                    "id": item_id,
                    "type": "message",
                    "status": "completed",
                    "role": "assistant",
                    "content": [part],
                });
                out.push(Self::event(
                    "response.output_item.done",
                    json!({
                        "type": "response.output_item.done",
                        "output_index": output_index,
                        "item": done_item,
                    }),
                ));
                self.completed_output.push(done_item);
            }
            RespEncItem::FunctionCall {
                output_index,
                item_id,
                call_id,
                name,
                arguments,
            } => {
                let final_args = if arguments.trim().is_empty() {
                    "{}".to_string()
                } else {
                    arguments
                };
                out.push(Self::event(
                    "response.function_call_arguments.done",
                    json!({
                        "type": "response.function_call_arguments.done",
                        "item_id": item_id,
                        "output_index": output_index,
                        "arguments": final_args,
                    }),
                ));
                let done_item = json!({
                    "id": item_id,
                    "type": "function_call",
                    "status": "completed",
                    "call_id": call_id,
                    "name": name,
                    "arguments": final_args,
                });
                out.push(Self::event(
                    "response.output_item.done",
                    json!({
                        "type": "response.output_item.done",
                        "output_index": output_index,
                        "item": done_item,
                    }),
                ));
                self.completed_output.push(done_item);
            }
        }
    }
}

impl StreamEncoder for OpenAiResponsesStreamEncoder {
    fn encode_event(&mut self, event: &CanonicalStreamEvent) -> Vec<Vec<u8>> {
        let mut out = vec![];
        match event {
            CanonicalStreamEvent::MessageStart { id, model } => {
                if !id.is_empty() {
                    self.resp_id = id.clone();
                }
                if !model.is_empty() {
                    self.model = model.clone();
                }
                self.ensure_started(&mut out);
            }
            CanonicalStreamEvent::ThinkingStart { index } => {
                self.ensure_started(&mut out);
                let output_index = self.next_output_index;
                self.next_output_index += 1;
                let item_id = format!("rs_{}", output_index);
                out.push(Self::event(
                    "response.output_item.added",
                    json!({
                        "type": "response.output_item.added",
                        "output_index": output_index,
                        "item": {
                            "id": item_id,
                            "type": "reasoning",
                            "status": "in_progress",
                            "summary": []
                        }
                    }),
                ));
                self.active_items.insert(
                    *index,
                    RespEncItem::Reasoning {
                        output_index,
                        item_id,
                        text: String::new(),
                    },
                );
            }
            CanonicalStreamEvent::ThinkingDelta { index, text } => {
                self.ensure_started(&mut out);
                if !self.active_items.contains_key(index) {
                    let evs =
                        self.encode_event(&CanonicalStreamEvent::ThinkingStart { index: *index });
                    out.extend(evs);
                }
                if let Some(RespEncItem::Reasoning {
                    output_index,
                    item_id,
                    text: acc,
                }) = self.active_items.get_mut(index)
                {
                    acc.push_str(text);
                    out.push(Self::event(
                        "response.reasoning_summary_text.delta",
                        json!({
                            "type": "response.reasoning_summary_text.delta",
                            "item_id": item_id,
                            "output_index": *output_index,
                            "summary_index": 0,
                            "delta": text,
                        }),
                    ));
                }
            }
            CanonicalStreamEvent::ThinkingEnd { index } => {
                self.close_item(*index, &mut out);
            }
            CanonicalStreamEvent::TextStart { index } => {
                self.ensure_started(&mut out);
                let output_index = self.next_output_index;
                self.next_output_index += 1;
                let item_id = format!("msg_{}", output_index);
                out.push(Self::event(
                    "response.output_item.added",
                    json!({
                        "type": "response.output_item.added",
                        "output_index": output_index,
                        "item": {
                            "id": item_id,
                            "type": "message",
                            "status": "in_progress",
                            "role": "assistant",
                            "content": []
                        }
                    }),
                ));
                out.push(Self::event(
                    "response.content_part.added",
                    json!({
                        "type": "response.content_part.added",
                        "item_id": item_id,
                        "output_index": output_index,
                        "content_index": 0,
                        "part": {"type": "output_text", "text": "", "annotations": []}
                    }),
                ));
                self.active_items.insert(
                    *index,
                    RespEncItem::Message {
                        output_index,
                        item_id,
                        text: String::new(),
                    },
                );
            }
            CanonicalStreamEvent::TextDelta { index, text } => {
                self.ensure_started(&mut out);
                if !self.active_items.contains_key(index) {
                    let evs = self.encode_event(&CanonicalStreamEvent::TextStart { index: *index });
                    out.extend(evs);
                }
                if let Some(RespEncItem::Message {
                    output_index,
                    item_id,
                    text: acc,
                }) = self.active_items.get_mut(index)
                {
                    acc.push_str(text);
                    out.push(Self::event(
                        "response.output_text.delta",
                        json!({
                            "type": "response.output_text.delta",
                            "item_id": item_id,
                            "output_index": *output_index,
                            "content_index": 0,
                            "delta": text,
                        }),
                    ));
                }
            }
            CanonicalStreamEvent::TextEnd { index } => {
                self.close_item(*index, &mut out);
            }
            CanonicalStreamEvent::ToolCallStart { index, id, name } => {
                self.ensure_started(&mut out);
                let output_index = self.next_output_index;
                self.next_output_index += 1;
                let item_id = format!("fc_{}", output_index);
                let call_id = if id.is_empty() {
                    format!("call_{}", output_index)
                } else {
                    id.clone()
                };
                out.push(Self::event(
                    "response.output_item.added",
                    json!({
                        "type": "response.output_item.added",
                        "output_index": output_index,
                        "item": {
                            "id": item_id,
                            "type": "function_call",
                            "status": "in_progress",
                            "call_id": call_id,
                            "name": name,
                            "arguments": ""
                        }
                    }),
                ));
                self.active_items.insert(
                    *index,
                    RespEncItem::FunctionCall {
                        output_index,
                        item_id,
                        call_id,
                        name: name.clone(),
                        arguments: String::new(),
                    },
                );
            }
            CanonicalStreamEvent::ToolCallArgsDelta {
                index,
                partial_json,
            } => {
                if let Some(RespEncItem::FunctionCall {
                    output_index,
                    item_id,
                    arguments,
                    ..
                }) = self.active_items.get_mut(index)
                {
                    arguments.push_str(partial_json);
                    out.push(Self::event(
                        "response.function_call_arguments.delta",
                        json!({
                            "type": "response.function_call_arguments.delta",
                            "item_id": item_id,
                            "output_index": *output_index,
                            "delta": partial_json,
                        }),
                    ));
                }
            }
            CanonicalStreamEvent::ToolCallEnd { index } => {
                self.close_item(*index, &mut out);
            }
            CanonicalStreamEvent::UsageUpdate(u) => {
                self.usage.merge_usage(u);
            }
            CanonicalStreamEvent::MessageEnd { stop_reason, usage } => {
                if let Some(u) = usage {
                    self.usage.merge_usage(u);
                }
                if !self.finished && self.started {
                    self.finished = true;
                    let mut open_keys: Vec<usize> = self.active_items.keys().copied().collect();
                    open_keys.sort();
                    for k in open_keys {
                        self.close_item(k, &mut out);
                    }
                    let status = if *stop_reason == StopReason::MaxTokens {
                        "incomplete"
                    } else {
                        "completed"
                    };
                    let in_t = total_input_tokens(&self.usage);
                    let mut usage_json = json!({
                        "input_tokens": in_t,
                        "output_tokens": self.usage.output_tokens,
                        "total_tokens": in_t + self.usage.output_tokens,
                    });
                    if self.usage.cache_read_tokens > 0 {
                        usage_json["input_tokens_details"] =
                            json!({"cached_tokens": self.usage.cache_read_tokens});
                    }
                    let ev_name = if status == "incomplete" {
                        "response.incomplete"
                    } else {
                        "response.completed"
                    };
                    out.push(Self::event(
                        ev_name,
                        json!({
                            "type": ev_name,
                            "response": {
                                "id": self.resp_id,
                                "object": "response",
                                "status": status,
                                "model": self.model,
                                "output": self.completed_output,
                                "usage": usage_json,
                            }
                        }),
                    ));
                }
            }
            CanonicalStreamEvent::Error { message } => {
                out.push(Self::event(
                    "error",
                    json!({"type": "error", "error": {"message": message}}),
                ));
            }
            _ => {}
        }
        out
    }

    fn finish(&mut self) -> Vec<Vec<u8>> {
        if self.finished || !self.started {
            return vec![];
        }
        self.encode_event(&CanonicalStreamEvent::MessageEnd {
            stop_reason: StopReason::EndTurn,
            usage: Some(self.usage.clone()),
        })
    }
}
