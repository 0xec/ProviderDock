use crate::model::WireProtocol;
use crate::protocol::ir::{
    CanonicalMessage, CanonicalRequest, CanonicalResponse, CanonicalStreamEvent, ContentPart,
    ReasoningConfig, Role, StopReason, SystemBlock, ToolChoice, ToolDefinition, Usage,
};
use crate::protocol::{ProtocolCodec, ProtocolError, StreamDecoder, StreamEncoder};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, VecDeque};

pub struct GeminiCodec;

impl ProtocolCodec for GeminiCodec {
    fn protocol(&self) -> WireProtocol {
        WireProtocol::Gemini
    }

    fn default_path(&self) -> &'static str {
        "/v1beta/models/gemini-2.5-pro:generateContent"
    }

    fn decode_request(&self, raw: &Value) -> Result<CanonicalRequest, ProtocolError> {
        let obj = raw
            .as_object()
            .ok_or_else(|| ProtocolError::bad_request("Request body must be a JSON object"))?;

        let mut system = Vec::new();
        if let Some(sys) = obj
            .get("systemInstruction")
            .or_else(|| obj.get("system_instruction"))
        {
            extract_system_instruction(sys, &mut system);
        }

        let mut messages = Vec::new();
        let mut pending_calls_by_name: HashMap<String, VecDeque<String>> = HashMap::new();
        let mut synthetic_call_seq: usize = 0;

        if let Some(contents) = obj.get("contents").and_then(|v| v.as_array()) {
            for item in contents {
                let role_str = item.get("role").and_then(|v| v.as_str()).unwrap_or("user");
                let mut parts_out = Vec::new();
                if let Some(parts) = item.get("parts").and_then(|v| v.as_array()) {
                    for part in parts {
                        decode_part(
                            part,
                            &mut parts_out,
                            &mut pending_calls_by_name,
                            &mut synthetic_call_seq,
                        );
                    }
                }
                if parts_out.is_empty() {
                    continue;
                }
                let all_tool_results = parts_out
                    .iter()
                    .all(|p| matches!(p, ContentPart::ToolResult { .. }));
                let role = if all_tool_results || role_str == "function" || role_str == "tool" {
                    Role::Tool
                } else if role_str == "model" || role_str == "assistant" {
                    Role::Assistant
                } else {
                    Role::User
                };
                messages.push(CanonicalMessage {
                    role,
                    content: parts_out,
                });
            }
        }

        let mut tools = Vec::new();
        if let Some(tool_arr) = obj.get("tools").and_then(|v| v.as_array()) {
            for t in tool_arr {
                let decls = t
                    .get("functionDeclarations")
                    .or_else(|| t.get("function_declarations"))
                    .and_then(|v| v.as_array());
                if let Some(decls) = decls {
                    for d in decls {
                        let name = d
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if name.is_empty() {
                            continue;
                        }
                        let description = d
                            .get("description")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let parameters = d
                            .get("parameters")
                            .or_else(|| d.get("parametersJsonSchema"))
                            .or_else(|| d.get("parameters_json_schema"))
                            .cloned()
                            .unwrap_or_else(|| json!({"type": "object", "properties": {}}));
                        tools.push(ToolDefinition {
                            name,
                            description,
                            parameters,
                            strict: None,
                        });
                    }
                }
            }
        }

        let tool_choice = obj
            .get("toolConfig")
            .or_else(|| obj.get("tool_config"))
            .and_then(|tc| {
                tc.get("functionCallingConfig")
                    .or_else(|| tc.get("function_calling_config"))
            })
            .and_then(|fcc| {
                let mode = fcc
                    .get("mode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_uppercase();
                match mode.as_str() {
                    "AUTO" => Some(ToolChoice::Auto),
                    "NONE" => Some(ToolChoice::None),
                    "ANY" => {
                        let allowed = fcc
                            .get("allowedFunctionNames")
                            .or_else(|| fcc.get("allowed_function_names"))
                            .and_then(|v| v.as_array());
                        if let Some(arr) = allowed {
                            if arr.len() == 1 {
                                if let Some(name) = arr[0].as_str() {
                                    return Some(ToolChoice::Named(name.to_string()));
                                }
                            }
                        }
                        Some(ToolChoice::Required)
                    }
                    _ => None,
                }
            });

        let gen_cfg = obj
            .get("generationConfig")
            .or_else(|| obj.get("generation_config"));
        let max_output_tokens = gen_cfg
            .and_then(|g| {
                g.get("maxOutputTokens")
                    .or_else(|| g.get("max_output_tokens"))
            })
            .and_then(|v| v.as_i64());
        let temperature = gen_cfg
            .and_then(|g| g.get("temperature"))
            .and_then(|v| v.as_f64());
        let top_p = gen_cfg
            .and_then(|g| g.get("topP").or_else(|| g.get("top_p")))
            .and_then(|v| v.as_f64());
        let stop_sequences = gen_cfg
            .and_then(|g| g.get("stopSequences").or_else(|| g.get("stop_sequences")))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();

        let reasoning = gen_cfg
            .and_then(|g| g.get("thinkingConfig").or_else(|| g.get("thinking_config")))
            .map(|tc| {
                let budget_tokens = tc
                    .get("thinkingBudget")
                    .or_else(|| tc.get("thinking_budget"))
                    .and_then(|v| v.as_i64());
                let effort = tc
                    .get("thinkingLevel")
                    .or_else(|| tc.get("thinking_level"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_lowercase());
                ReasoningConfig {
                    effort,
                    budget_tokens,
                }
            });

        let model = obj
            .get("model")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        Ok(CanonicalRequest {
            model,
            system,
            messages,
            tools,
            tool_choice,
            stream: obj.get("stream").and_then(|v| v.as_bool()).unwrap_or(false),
            max_output_tokens,
            temperature,
            top_p,
            stop_sequences,
            reasoning,
            prompt_cache_key: None,
            extra: Map::new(),
        })
    }

    fn encode_request(&self, req: &CanonicalRequest) -> Result<Value, ProtocolError> {
        let mut root = Map::new();

        if !req.system.is_empty() {
            let parts: Vec<Value> = req
                .system
                .iter()
                .filter(|s| !s.text.is_empty())
                .map(|s| json!({"text": s.text}))
                .collect();
            if !parts.is_empty() {
                root.insert("systemInstruction".into(), json!({"parts": parts}));
            }
        }

        let mut contents = Vec::new();
        for msg in &req.messages {
            let role = match msg.role {
                Role::Assistant => "model",
                Role::User | Role::Tool => "user",
            };
            let mut parts = Vec::new();
            for p in &msg.content {
                match p {
                    ContentPart::Text { text, .. } => {
                        parts.push(json!({"text": text}));
                    }
                    ContentPart::Thinking { text, signature } => {
                        let mut obj = json!({"text": text, "thought": true});
                        if let Some(sig) = signature {
                            obj["thoughtSignature"] = json!(sig);
                        }
                        parts.push(obj);
                    }
                    ContentPart::ImageBase64 { media_type, data } => {
                        parts.push(json!({
                            "inlineData": {
                                "mimeType": media_type,
                                "data": data
                            }
                        }));
                    }
                    ContentPart::ImageUrl { url, .. } => {
                        if let Some((media_type, data)) =
                            crate::protocol::openai_chat::parse_data_uri_base64(url)
                        {
                            parts.push(json!({
                                "inlineData": {
                                    "mimeType": media_type,
                                    "data": data
                                }
                            }));
                        } else {
                            parts.push(json!({
                                "fileData": {
                                    "fileUri": url
                                }
                            }));
                        }
                    }
                    ContentPart::ToolCall {
                        id,
                        name,
                        arguments,
                    } => {
                        let mut fc = json!({
                            "name": name,
                            "args": arguments
                        });
                        if !id.is_empty() {
                            fc["id"] = json!(id);
                        }
                        parts.push(json!({"functionCall": fc}));
                    }
                    ContentPart::ToolResult {
                        tool_call_id,
                        content,
                        is_error,
                    } => {
                        let resp_val: Value = serde_json::from_str(content).unwrap_or_else(|_| {
                            if *is_error {
                                json!({"error": content})
                            } else {
                                json!({"result": content})
                            }
                        });
                        let mut fr = json!({
                            "name": tool_call_id,
                            "response": resp_val
                        });
                        if !tool_call_id.is_empty() {
                            fr["id"] = json!(tool_call_id);
                        }
                        parts.push(json!({"functionResponse": fr}));
                    }
                }
            }
            if !parts.is_empty() {
                contents.push(json!({"role": role, "parts": parts}));
            }
        }
        root.insert("contents".into(), json!(contents));

        if !req.tools.is_empty() {
            let decls: Vec<Value> = req
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "parameters": t.parameters
                    })
                })
                .collect();
            root.insert("tools".into(), json!([{"functionDeclarations": decls}]));
        }

        if let Some(tc) = &req.tool_choice {
            let fcc = match tc {
                ToolChoice::Auto => json!({"mode": "AUTO"}),
                ToolChoice::None => json!({"mode": "NONE"}),
                ToolChoice::Required => json!({"mode": "ANY"}),
                ToolChoice::Named(name) => {
                    json!({"mode": "ANY", "allowedFunctionNames": [name]})
                }
            };
            root.insert("toolConfig".into(), json!({"functionCallingConfig": fcc}));
        }

        let mut gen_cfg = Map::new();
        if let Some(max_tok) = req.max_output_tokens {
            gen_cfg.insert("maxOutputTokens".into(), json!(max_tok));
        }
        if let Some(temp) = req.temperature {
            gen_cfg.insert("temperature".into(), json!(temp));
        }
        if let Some(top_p) = req.top_p {
            gen_cfg.insert("topP".into(), json!(top_p));
        }
        if !req.stop_sequences.is_empty() {
            gen_cfg.insert("stopSequences".into(), json!(req.stop_sequences));
        }
        if let Some(r) = &req.reasoning {
            let mut tc = Map::new();
            if let Some(b) = r.budget_tokens {
                tc.insert("thinkingBudget".into(), json!(b));
            }
            if let Some(e) = &r.effort {
                tc.insert("thinkingLevel".into(), json!(e.to_uppercase()));
            }
            if !tc.is_empty() {
                gen_cfg.insert("thinkingConfig".into(), Value::Object(tc));
            }
        }
        if !gen_cfg.is_empty() {
            root.insert("generationConfig".into(), Value::Object(gen_cfg));
        }

        Ok(Value::Object(root))
    }

    fn decode_response(&self, raw: &Value) -> Result<CanonicalResponse, ProtocolError> {
        let mut content = Vec::new();
        let mut stop_reason = StopReason::EndTurn;
        let mut seq = 0usize;
        let mut dummy_map = HashMap::new();

        if let Some(cand) = raw
            .get("candidates")
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
        {
            if let Some(parts) = cand
                .get("content")
                .and_then(|c| c.get("parts"))
                .and_then(|p| p.as_array())
            {
                for part in parts {
                    decode_part(part, &mut content, &mut dummy_map, &mut seq);
                }
            }
            if let Some(fr) = cand.get("finishReason").and_then(|v| v.as_str()) {
                stop_reason = parse_finish_reason(fr, &content);
            }
        }

        let usage = raw
            .get("usageMetadata")
            .map(parse_usage_metadata)
            .unwrap_or_default();

        let model = raw
            .get("modelVersion")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        Ok(CanonicalResponse {
            id: raw
                .get("responseId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            model,
            content,
            stop_reason,
            usage,
        })
    }

    fn encode_response(&self, resp: &CanonicalResponse) -> Result<Value, ProtocolError> {
        let mut parts = Vec::new();
        for p in &resp.content {
            match p {
                ContentPart::Thinking { text, signature } => {
                    let mut obj = json!({"text": text, "thought": true});
                    if let Some(sig) = signature {
                        obj["thoughtSignature"] = json!(sig);
                    }
                    parts.push(obj);
                }
                ContentPart::Text { text, .. } => {
                    parts.push(json!({"text": text}));
                }
                ContentPart::ToolCall {
                    id,
                    name,
                    arguments,
                } => {
                    let mut fc = json!({"name": name, "args": arguments});
                    if !id.is_empty() {
                        fc["id"] = json!(id);
                    }
                    parts.push(json!({"functionCall": fc}));
                }
                _ => {}
            }
        }

        let finish_reason = encode_finish_reason(&resp.stop_reason);
        let usage = encode_usage_metadata(&resp.usage);

        let mut out = json!({
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": parts
                },
                "finishReason": finish_reason,
                "index": 0
            }],
            "usageMetadata": usage
        });
        if !resp.model.is_empty() {
            out["modelVersion"] = json!(resp.model);
        }
        if !resp.id.is_empty() {
            out["responseId"] = json!(resp.id);
        }
        Ok(out)
    }

    fn create_stream_decoder(&self, fallback_model: &str) -> Box<dyn StreamDecoder> {
        Box::new(GeminiStreamDecoder::new(fallback_model))
    }

    fn create_stream_encoder(&self, model: &str) -> Box<dyn StreamEncoder> {
        Box::new(GeminiStreamEncoder::new(model))
    }

    fn patch_passthrough_request(
        &self,
        raw: &mut Value,
        _model_id: &str,
        default_max_output_tokens: Option<i64>,
    ) -> bool {
        let Some(obj) = raw.as_object_mut() else {
            return false;
        };
        let mut modified = false;
        if let Some(max_out) = default_max_output_tokens.filter(|&v| v > 0) {
            let gen_cfg = obj
                .entry("generationConfig")
                .or_insert_with(|| json!({}));
            if let Some(g) = gen_cfg.as_object_mut() {
                if g.get("maxOutputTokens").is_none() && g.get("max_output_tokens").is_none() {
                    g.insert("maxOutputTokens".into(), json!(max_out));
                    modified = true;
                }
            }
        }
        modified
    }

    fn encode_error(&self, status: u16, message: &str) -> Value {
        let grpc_status = match status {
            400 => "INVALID_ARGUMENT",
            401 => "UNAUTHENTICATED",
            403 => "PERMISSION_DENIED",
            404 => "NOT_FOUND",
            429 => "RESOURCE_EXHAUSTED",
            502 | 503 => "UNAVAILABLE",
            504 => "DEADLINE_EXCEEDED",
            _ => "INTERNAL",
        };
        json!({
            "error": {
                "code": status,
                "message": message,
                "status": grpc_status
            }
        })
    }
}

fn extract_system_instruction(sys: &Value, out: &mut Vec<SystemBlock>) {
    if let Some(s) = sys.as_str() {
        if !s.is_empty() {
            out.push(SystemBlock {
                text: s.to_string(),
                cache_control: None,
            });
        }
        return;
    }
    if let Some(parts) = sys.get("parts").and_then(|v| v.as_array()) {
        for p in parts {
            if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                if !t.is_empty() {
                    out.push(SystemBlock {
                        text: t.to_string(),
                        cache_control: None,
                    });
                }
            }
        }
    }
}

fn decode_part(
    part: &Value,
    out: &mut Vec<ContentPart>,
    pending_calls_by_name: &mut HashMap<String, VecDeque<String>>,
    synthetic_call_seq: &mut usize,
) {
    let is_thought = part
        .get("thought")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if is_thought {
        let text = part
            .get("text")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let signature = part
            .get("thoughtSignature")
            .or_else(|| part.get("thought_signature"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        if !text.is_empty() || signature.is_some() {
            out.push(ContentPart::Thinking { text, signature });
        }
        return;
    }

    if let Some(text) = part.get("text").and_then(|v| v.as_str()) {
        out.push(ContentPart::Text {
            text: text.to_string(),
            cache_control: None,
        });
        return;
    }

    if let Some(inline) = part
        .get("inlineData")
        .or_else(|| part.get("inline_data"))
    {
        let media_type = inline
            .get("mimeType")
            .or_else(|| inline.get("mime_type"))
            .and_then(|v| v.as_str())
            .unwrap_or("image/png")
            .to_string();
        let data = inline
            .get("data")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if !data.is_empty() {
            out.push(ContentPart::ImageBase64 { media_type, data });
        }
        return;
    }

    if let Some(file_data) = part.get("fileData").or_else(|| part.get("file_data")) {
        if let Some(uri) = file_data
            .get("fileUri")
            .or_else(|| file_data.get("file_uri"))
            .and_then(|v| v.as_str())
        {
            if !uri.is_empty() {
                out.push(ContentPart::ImageUrl {
                    url: uri.to_string(),
                    detail: None,
                });
            }
        }
        return;
    }

    if let Some(fc) = part
        .get("functionCall")
        .or_else(|| part.get("function_call"))
    {
        let name = fc
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let explicit_id = fc
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let id = if !explicit_id.is_empty() {
            explicit_id
        } else {
            *synthetic_call_seq += 1;
            let gen_id = format!("call_{}_{}", synthetic_call_seq, name);
            pending_calls_by_name
                .entry(name.clone())
                .or_default()
                .push_back(gen_id.clone());
            gen_id
        };
        let arguments = fc.get("args").cloned().unwrap_or_else(|| json!({}));
        out.push(ContentPart::ToolCall {
            id,
            name,
            arguments,
        });
        return;
    }

    if let Some(fr) = part
        .get("functionResponse")
        .or_else(|| part.get("function_response"))
    {
        let name = fr
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let explicit_id = fr
            .get("id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let tool_call_id = if !explicit_id.is_empty() {
            explicit_id
        } else if let Some(q) = pending_calls_by_name.get_mut(&name) {
            q.pop_front().unwrap_or_else(|| name.clone())
        } else {
            name.clone()
        };
        let resp_val = fr.get("response").unwrap_or(&Value::Null);
        let is_error = resp_val.get("error").is_some();
        let content = if let Some(s) = resp_val.as_str() {
            s.to_string()
        } else {
            serde_json::to_string(resp_val).unwrap_or_default()
        };
        out.push(ContentPart::ToolResult {
            tool_call_id,
            content,
            is_error,
        });
    }
}

fn parse_finish_reason(fr: &str, content: &[ContentPart]) -> StopReason {
    let has_tool = content
        .iter()
        .any(|p| matches!(p, ContentPart::ToolCall { .. }));
    match fr.to_uppercase().as_str() {
        "MAX_TOKENS" => StopReason::MaxTokens,
        "SAFETY" | "RECITATION" | "BLOCKLIST" | "PROHIBITED_CONTENT" | "SPII" => {
            StopReason::ContentFilter
        }
        "STOP" => {
            if has_tool {
                StopReason::ToolUse
            } else {
                StopReason::EndTurn
            }
        }
        other => StopReason::Other(other.to_string()),
    }
}

fn encode_finish_reason(sr: &StopReason) -> &'static str {
    match sr {
        StopReason::MaxTokens => "MAX_TOKENS",
        StopReason::ContentFilter => "SAFETY",
        StopReason::EndTurn | StopReason::ToolUse | StopReason::StopSequence => "STOP",
        StopReason::Other(_) => "OTHER",
    }
}

fn parse_usage_metadata(u: &Value) -> Usage {
    let input_tokens = u
        .get("promptTokenCount")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let output_tokens = u
        .get("candidatesTokenCount")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    let cache_read_tokens = u
        .get("cachedContentTokenCount")
        .and_then(|v| v.as_i64())
        .unwrap_or(0);
    Usage {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_creation_tokens: 0,
        input_includes_cache: true,
        upstream_cost: 0.0,
    }
}

fn encode_usage_metadata(u: &Usage) -> Value {
    let total_in = crate::protocol::total_input_tokens(u);
    let mut obj = json!({
        "promptTokenCount": total_in,
        "candidatesTokenCount": u.output_tokens,
        "totalTokenCount": total_in + u.output_tokens
    });
    if u.cache_read_tokens > 0 {
        obj["cachedContentTokenCount"] = json!(u.cache_read_tokens);
    }
    obj
}

// ---------- Stream Decoder ----------

struct GeminiStreamDecoder {
    fallback_model: String,
    started: bool,
    next_index: usize,
    latest_usage: Option<Usage>,
    last_stop_reason: StopReason,
}

impl GeminiStreamDecoder {
    fn new(fallback_model: &str) -> Self {
        Self {
            fallback_model: fallback_model.to_string(),
            started: false,
            next_index: 0,
            latest_usage: None,
            last_stop_reason: StopReason::EndTurn,
        }
    }
}

impl StreamDecoder for GeminiStreamDecoder {
    fn push_sse_event(
        &mut self,
        _event_name: Option<&str>,
        data: &str,
    ) -> Vec<CanonicalStreamEvent> {
        let mut out = Vec::new();
        let trimmed = data.trim();
        if trimmed.is_empty() || trimmed == "[DONE]" {
            return out;
        }
        let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
            return out;
        };
        if !self.started {
            self.started = true;
            let model = v
                .get("modelVersion")
                .and_then(|m| m.as_str())
                .unwrap_or(&self.fallback_model)
                .to_string();
            let id = v
                .get("responseId")
                .and_then(|m| m.as_str())
                .unwrap_or("")
                .to_string();
            out.push(CanonicalStreamEvent::MessageStart { id, model });
        }

        if let Some(u) = v.get("usageMetadata") {
            let parsed = parse_usage_metadata(u);
            self.latest_usage = Some(parsed.clone());
            out.push(CanonicalStreamEvent::UsageUpdate(parsed));
        }

        if let Some(cand) = v
            .get("candidates")
            .and_then(|c| c.as_array())
            .and_then(|arr| arr.first())
        {
            let mut dummy_map = HashMap::new();
            let mut seq = 0usize;
            if let Some(parts) = cand
                .get("content")
                .and_then(|c| c.get("parts"))
                .and_then(|p| p.as_array())
            {
                let mut decoded = Vec::new();
                for p in parts {
                    decode_part(p, &mut decoded, &mut dummy_map, &mut seq);
                }
                for part in decoded {
                    let idx = self.next_index;
                    self.next_index += 1;
                    match part {
                        ContentPart::Thinking { text, signature } => {
                            out.push(CanonicalStreamEvent::ThinkingStart { index: idx });
                            if !text.is_empty() {
                                out.push(CanonicalStreamEvent::ThinkingDelta { index: idx, text });
                            }
                            if let Some(sig) = signature {
                                out.push(CanonicalStreamEvent::ThinkingSignatureDelta {
                                    index: idx,
                                    signature: sig,
                                });
                            }
                            out.push(CanonicalStreamEvent::ThinkingEnd { index: idx });
                        }
                        ContentPart::Text { text, .. } => {
                            out.push(CanonicalStreamEvent::TextStart { index: idx });
                            out.push(CanonicalStreamEvent::TextDelta { index: idx, text });
                            out.push(CanonicalStreamEvent::TextEnd { index: idx });
                        }
                        ContentPart::ToolCall {
                            id,
                            name,
                            arguments,
                        } => {
                            out.push(CanonicalStreamEvent::ToolCallStart {
                                index: idx,
                                id,
                                name,
                            });
                            let partial_json =
                                serde_json::to_string(&arguments).unwrap_or_else(|_| "{}".into());
                            out.push(CanonicalStreamEvent::ToolCallArgsDelta {
                                index: idx,
                                partial_json,
                            });
                            out.push(CanonicalStreamEvent::ToolCallEnd { index: idx });
                            self.last_stop_reason = StopReason::ToolUse;
                        }
                        _ => {}
                    }
                }
            }
            if let Some(fr) = cand.get("finishReason").and_then(|v| v.as_str()) {
                self.last_stop_reason = match fr.to_uppercase().as_str() {
                    "MAX_TOKENS" => StopReason::MaxTokens,
                    "SAFETY" | "RECITATION" => StopReason::ContentFilter,
                    "STOP" => {
                        if matches!(self.last_stop_reason, StopReason::ToolUse) {
                            StopReason::ToolUse
                        } else {
                            StopReason::EndTurn
                        }
                    }
                    other => StopReason::Other(other.to_string()),
                };
            }
        }
        out
    }

    fn finish(&mut self) -> Vec<CanonicalStreamEvent> {
        vec![CanonicalStreamEvent::MessageEnd {
            stop_reason: self.last_stop_reason.clone(),
            usage: self.latest_usage.clone(),
        }]
    }
}

// ---------- Stream Encoder ----------

struct PendingToolCall {
    id: String,
    name: String,
    args_buf: String,
    flushed: bool,
}

struct GeminiStreamEncoder {
    model: String,
    response_id: String,
    tool_calls: HashMap<usize, PendingToolCall>,
    latest_usage: Option<Usage>,
    finished: bool,
}

impl GeminiStreamEncoder {
    fn new(model: &str) -> Self {
        Self {
            model: model.to_string(),
            response_id: String::new(),
            tool_calls: HashMap::new(),
            latest_usage: None,
            finished: false,
        }
    }

    fn sse_frame(&self, payload: &Value) -> Vec<u8> {
        let json_str = serde_json::to_string(payload).unwrap_or_else(|_| "{}".into());
        format!("data: {}\n\n", json_str).into_bytes()
    }

    fn make_chunk(
        &self,
        parts: Vec<Value>,
        finish_reason: Option<&str>,
        usage: Option<&Usage>,
    ) -> Value {
        let mut cand = json!({
            "content": {
                "role": "model",
                "parts": parts
            },
            "index": 0
        });
        if let Some(fr) = finish_reason {
            cand["finishReason"] = json!(fr);
        }
        let mut obj = json!({
            "candidates": [cand]
        });
        if !self.model.is_empty() {
            obj["modelVersion"] = json!(self.model);
        }
        if !self.response_id.is_empty() {
            obj["responseId"] = json!(self.response_id);
        }
        if let Some(u) = usage {
            obj["usageMetadata"] = encode_usage_metadata(u);
        }
        obj
    }

    fn flush_tool_call(&mut self, index: usize) -> Option<Value> {
        let tc = self.tool_calls.get_mut(&index)?;
        if tc.flushed {
            return None;
        }
        tc.flushed = true;
        let args: Value = if tc.args_buf.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(&tc.args_buf).unwrap_or_else(|_| json!({}))
        };
        let mut fc = json!({
            "name": tc.name,
            "args": args
        });
        if !tc.id.is_empty() {
            fc["id"] = json!(tc.id);
        }
        Some(json!({"functionCall": fc}))
    }
}

impl StreamEncoder for GeminiStreamEncoder {
    fn encode_event(&mut self, event: &CanonicalStreamEvent) -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        match event {
            CanonicalStreamEvent::MessageStart { id, model } => {
                if !id.is_empty() {
                    self.response_id = id.clone();
                }
                if !model.is_empty() {
                    self.model = model.clone();
                }
            }
            CanonicalStreamEvent::ThinkingDelta { text, .. } => {
                if !text.is_empty() {
                    let chunk = self.make_chunk(
                        vec![json!({"text": text, "thought": true})],
                        None,
                        None,
                    );
                    frames.push(self.sse_frame(&chunk));
                }
            }
            CanonicalStreamEvent::ThinkingSignatureDelta { signature, .. } => {
                if !signature.is_empty() {
                    let chunk = self.make_chunk(
                        vec![json!({"thought": true, "thoughtSignature": signature})],
                        None,
                        None,
                    );
                    frames.push(self.sse_frame(&chunk));
                }
            }
            CanonicalStreamEvent::TextDelta { text, .. } => {
                if !text.is_empty() {
                    let chunk = self.make_chunk(vec![json!({"text": text})], None, None);
                    frames.push(self.sse_frame(&chunk));
                }
            }
            CanonicalStreamEvent::ToolCallStart { index, id, name } => {
                self.tool_calls.insert(
                    *index,
                    PendingToolCall {
                        id: id.clone(),
                        name: name.clone(),
                        args_buf: String::new(),
                        flushed: false,
                    },
                );
            }
            CanonicalStreamEvent::ToolCallArgsDelta {
                index,
                partial_json,
            } => {
                if let Some(tc) = self.tool_calls.get_mut(index) {
                    tc.args_buf.push_str(partial_json);
                }
            }
            CanonicalStreamEvent::ToolCallEnd { index } => {
                if let Some(part) = self.flush_tool_call(*index) {
                    let chunk = self.make_chunk(vec![part], None, None);
                    frames.push(self.sse_frame(&chunk));
                }
            }
            CanonicalStreamEvent::UsageUpdate(u) => {
                self.latest_usage = Some(u.clone());
            }
            CanonicalStreamEvent::MessageEnd { stop_reason, usage } => {
                self.finished = true;
                let mut un_flushed_indices: Vec<usize> = self
                    .tool_calls
                    .iter()
                    .filter(|(_, tc)| !tc.flushed)
                    .map(|(k, _)| *k)
                    .collect();
                un_flushed_indices.sort_unstable();
                let mut parts = Vec::new();
                for idx in un_flushed_indices {
                    if let Some(part) = self.flush_tool_call(idx) {
                        parts.push(part);
                    }
                }
                let final_usage = usage.as_ref().or(self.latest_usage.as_ref());
                let chunk = self.make_chunk(
                    parts,
                    Some(encode_finish_reason(stop_reason)),
                    final_usage,
                );
                frames.push(self.sse_frame(&chunk));
            }
            CanonicalStreamEvent::Error { message } => {
                let err = GeminiCodec.encode_error(500, message);
                frames.push(self.sse_frame(&err));
            }
            CanonicalStreamEvent::ThinkingStart { .. }
            | CanonicalStreamEvent::ThinkingEnd { .. }
            | CanonicalStreamEvent::TextStart { .. }
            | CanonicalStreamEvent::TextEnd { .. } => {}
        }
        frames
    }

    fn finish(&mut self) -> Vec<Vec<u8>> {
        if self.finished {
            return Vec::new();
        }
        self.finished = true;
        let usage = self.latest_usage.clone();
        let chunk = self.make_chunk(Vec::new(), Some("STOP"), usage.as_ref());
        vec![self.sse_frame(&chunk)]
    }
}
