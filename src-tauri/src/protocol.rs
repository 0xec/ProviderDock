use serde_json::{json, Map, Value};

#[derive(Clone, Debug, Default)]
pub struct Usage {
    pub input_tokens: i64,
    pub output_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_creation_tokens: i64,
    pub input_includes_cache: bool,
    pub upstream_cost: f64,
}

impl Usage {
    fn merge(&mut self, u: &Value) {
        if !u.is_object() {
            return;
        }
        let has_prompt = u.get("prompt_tokens").is_some();
        let has_input = u.get("input_tokens").is_some();
        let get_i = |k: &str| u.get(k).and_then(|v| v.as_i64());
        let in_t = u
            .get("input_tokens")
            .and_then(|v| v.as_i64())
            .or_else(|| u.get("prompt_tokens").and_then(|v| v.as_i64()));
        let out_t = u
            .get("output_tokens")
            .and_then(|v| v.as_i64())
            .or_else(|| u.get("completion_tokens").and_then(|v| v.as_i64()));
        if let Some(i) = in_t {
            self.input_tokens = i;
        }
        if let Some(o) = out_t {
            self.output_tokens = o;
        }
        if has_prompt
            || u.get("input_tokens_details").is_some()
            || u.get("prompt_cache_hit_tokens").is_some()
        {
            self.input_includes_cache = true;
        } else if has_input
            && (u.get("cache_read_input_tokens").is_some()
                || u.get("cache_creation_input_tokens").is_some())
        {
            self.input_includes_cache = false;
        }
        if let Some(v) = get_i("cache_read_input_tokens") {
            self.cache_read_tokens = self.cache_read_tokens.max(v);
        }
        if let Some(v) = get_i("cache_creation_input_tokens") {
            self.cache_creation_tokens = self.cache_creation_tokens.max(v);
        }
        for key in ["prompt_tokens_details", "input_tokens_details"] {
            if let Some(v) = u.get(key).and_then(|d| d.get("cached_tokens")).and_then(|v| v.as_i64()) {
                self.cache_read_tokens = self.cache_read_tokens.max(v);
            }
        }
        if let Some(v) = get_i("prompt_cache_hit_tokens") {
            self.cache_read_tokens = self.cache_read_tokens.max(v);
        }
        if let Some(v) = u
            .get("opencode")
            .and_then(|o| o.get("list_cost"))
            .and_then(|v| v.as_f64())
        {
            if v > 0.0 {
                self.upstream_cost = v;
            }
        } else if let Some(v) = u.get("cost").and_then(|v| v.as_f64()) {
            if v > 0.0 {
                self.upstream_cost = v;
            }
        }
    }
}

pub fn extract_usage(payload: &[u8]) -> Usage {
    let mut out = Usage::default();
    let text = String::from_utf8_lossy(payload);
    let trimmed = text.trim_start();
    if trimmed.starts_with('{') {
        if let Ok(root) = serde_json::from_str::<Value>(trimmed) {
            if let Some(u) = root.get("usage") {
                out.merge(u);
            } else if let Some(u) = root.get("response").and_then(|r| r.get("usage")) {
                out.merge(u);
            }
            return out;
        }
    }
    for line in text.split('\n') {
        let line = line.trim();
        if !line.starts_with("data:") {
            continue;
        }
        let json_part = line[5..].trim();
        if json_part == "[DONE]" {
            continue;
        }
        if let Ok(obj) = serde_json::from_str::<Value>(json_part) {
            if let Some(u) = obj.get("usage") {
                out.merge(u);
            } else if let Some(u) = obj.get("message").and_then(|m| m.get("usage")) {
                out.merge(u);
            } else if let Some(u) = obj.get("response").and_then(|r| r.get("usage")) {
                out.merge(u);
            }
        }
    }
    out
}

pub fn total_input_tokens(u: &Usage) -> i64 {
    if u.input_includes_cache {
        u.input_tokens.max(u.cache_read_tokens)
    } else {
        u.input_tokens + u.cache_read_tokens + u.cache_creation_tokens
    }
}

pub fn cache_hit_percent(u: &Usage) -> f64 {
    let total = total_input_tokens(u);
    if total <= 0 || u.cache_read_tokens <= 0 {
        return 0.0;
    }
    (100.0 * u.cache_read_tokens as f64 / total as f64).clamp(0.0, 100.0)
}

pub struct Pricing {
    pub has_pricing: bool,
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

pub fn estimate_cost(u: &Usage, p: &Pricing) -> f64 {
    if u.upstream_cost > 0.0 {
        return u.upstream_cost;
    }
    let total = total_input_tokens(u);
    let uncached = (total - u.cache_read_tokens - u.cache_creation_tokens).max(0);
    let in_per_m = if p.has_pricing { p.input } else { 1.5 };
    let out_per_m = if p.has_pricing { p.output } else { 6.0 };
    let cr_per_m = if p.has_pricing { p.cache_read } else { 0.15 };
    let cw_per_m = if p.has_pricing { p.cache_write } else { 1.5 };
    (uncached as f64 * in_per_m
        + u.cache_read_tokens as f64 * cr_per_m
        + u.cache_creation_tokens as f64 * cw_per_m
        + u.output_tokens as f64 * out_per_m)
        / 1_000_000.0
}

pub fn translate_openai_to_anthropic_request(req: &Value) -> Value {
    let mut out = Map::new();
    out.insert("model".into(), req.get("model").cloned().unwrap_or(json!("")));
    out.insert(
        "max_tokens".into(),
        json!(req.get("max_tokens").and_then(|v| v.as_i64()).unwrap_or(4096)),
    );
    if let Some(s) = req.get("stream") {
        out.insert("stream".into(), s.clone());
    }
    if let Some(t) = req.get("temperature") {
        out.insert("temperature".into(), t.clone());
    }
    let mut sys_parts = vec![];
    let mut messages = vec![];
    if let Some(msgs) = req.get("messages").and_then(|m| m.as_array()) {
        for m in msgs {
            let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("");
            let content = m.get("content").cloned().unwrap_or(json!(""));
            if role == "system" {
                if let Some(s) = content.as_str() {
                    sys_parts.push(s.to_string());
                }
            } else {
                messages.push(json!({
                    "role": if role == "assistant" { "assistant" } else { "user" },
                    "content": content,
                }));
            }
        }
    }
    if !sys_parts.is_empty() {
        out.insert("system".into(), json!(sys_parts.join("\n\n")));
    }
    out.insert("messages".into(), Value::Array(messages));
    Value::Object(out)
}

pub fn translate_openai_to_anthropic_response(resp: &Value, model_id: &str) -> Value {
    let mut text = String::new();
    if let Some(content) = resp.get("content").and_then(|c| c.as_array()) {
        for c in content {
            if c.get("type").and_then(|t| t.as_str()) == Some("text") {
                text.push_str(c.get("text").and_then(|t| t.as_str()).unwrap_or(""));
            }
        }
    }
    let anth_usage = resp.get("usage").cloned().unwrap_or(json!({}));
    let prompt = anth_usage.get("input_tokens").and_then(|v| v.as_i64()).unwrap_or(0);
    let completion = anth_usage.get("output_tokens").and_then(|v| v.as_i64()).unwrap_or(0);
    let usage = json!({
        "prompt_tokens": prompt,
        "completion_tokens": completion,
        "total_tokens": prompt + completion,
    });
    json!({
        "id": resp.get("id").cloned().unwrap_or(json!("")),
        "object": "chat.completion",
        "model": if model_id.is_empty() { resp.get("model").cloned().unwrap_or(json!("")) } else { json!(model_id) },
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": text},
            "finish_reason": "stop"
        }],
        "usage": usage,
    })
}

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

pub fn translate_anthropic_to_openai_request(req: &Value) -> Value {
    let mut out = Map::new();
    out.insert("model".into(), req.get("model").cloned().unwrap_or(json!("")));
    if let Some(mt) = req.get("max_tokens") {
        out.insert("max_tokens".into(), mt.clone());
    }
    let is_stream = req.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
    out.insert("stream".into(), json!(is_stream));
    if is_stream {
        out.insert("stream_options".into(), json!({"include_usage": true}));
    }
    if let Some(t) = req.get("temperature") {
        out.insert("temperature".into(), t.clone());
    }
    let mut msgs = vec![];
    if let Some(sys) = req.get("system") {
        if let Some(s) = sys.as_str() {
            if !s.is_empty() {
                msgs.push(json!({"role": "system", "content": s}));
            }
        } else if let Some(arr) = sys.as_array() {
            let texts: Vec<String> = arr
                .iter()
                .filter_map(|b| b.get("text").and_then(|t| t.as_str()).map(|s| s.to_string()))
                .filter(|s| !s.is_empty())
                .collect();
            if !texts.is_empty() {
                msgs.push(json!({"role": "system", "content": texts.join("\n\n")}));
            }
        }
    }
    if let Some(messages) = req.get("messages").and_then(|m| m.as_array()) {
        for m in messages {
            let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("user");
            let content = m.get("content").cloned().unwrap_or(Value::Null);
            if let Some(s) = content.as_str() {
                msgs.push(json!({"role": role, "content": s}));
                continue;
            }
            let blocks = match content.as_array() {
                Some(b) => b,
                None => continue,
            };
            let mut text_parts = vec![];
            let mut tool_calls = vec![];
            let mut tool_results = vec![];
            for b in blocks {
                let btype = b.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if btype == "text" {
                    text_parts.push(b.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string());
                } else if btype == "tool_use" {
                    tool_calls.push(json!({
                        "id": b.get("id").cloned().unwrap_or(json!("")),
                        "type": "function",
                        "function": {
                            "name": b.get("name").cloned().unwrap_or(json!("")),
                            "arguments": serde_json::to_string(b.get("input").unwrap_or(&json!({}))).unwrap_or_default()
                        }
                    }));
                } else if btype == "tool_result" {
                    let mut tr_text = String::new();
                    if let Some(c) = b.get("content") {
                        if let Some(s) = c.as_str() {
                            tr_text = s.to_string();
                        } else if let Some(arr) = c.as_array() {
                            tr_text = arr
                                .iter()
                                .filter_map(|p| p.get("text").and_then(|t| t.as_str()).map(|s| s.to_string()))
                                .collect::<Vec<_>>()
                                .join("\n");
                        }
                    }
                    tool_results.push(json!({
                        "role": "tool",
                        "tool_call_id": b.get("tool_use_id").cloned().unwrap_or(json!("")),
                        "content": tr_text,
                    }));
                }
            }
            if !text_parts.is_empty() || !tool_calls.is_empty() {
                let mut om = Map::new();
                om.insert("role".into(), json!(role));
                om.insert(
                    "content".into(),
                    if text_parts.is_empty() {
                        Value::Null
                    } else {
                        json!(text_parts.join("\n"))
                    },
                );
                if !tool_calls.is_empty() {
                    om.insert("tool_calls".into(), Value::Array(tool_calls));
                }
                msgs.push(Value::Object(om));
            }
            for tr in tool_results {
                msgs.push(tr);
            }
        }
    }
    out.insert("messages".into(), Value::Array(msgs));
    if let Some(tools) = req.get("tools").and_then(|t| t.as_array()) {
        let mapped: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "function": {
                        "name": t.get("name").cloned().unwrap_or(json!("")),
                        "description": t.get("description").cloned().unwrap_or(json!("")),
                        "parameters": t.get("input_schema").cloned().unwrap_or(json!({})),
                    }
                })
            })
            .collect();
        if !mapped.is_empty() {
            out.insert("tools".into(), Value::Array(mapped));
        }
    }
    Value::Object(out)
}

pub fn translate_anthropic_to_openai_response(resp: &Value, model_id: &str) -> Value {
    let mut content = vec![];
    let mut stop_reason = "end_turn".to_string();
    if let Some(choices) = resp.get("choices").and_then(|c| c.as_array()) {
        if let Some(ch) = choices.first() {
            if let Some(msg) = ch.get("message") {
                if let Some(text) = msg.get("content").and_then(|v| v.as_str()) {
                    if !text.is_empty() {
                        content.push(json!({"type": "text", "text": text}));
                    }
                }
                if let Some(tcs) = msg.get("tool_calls").and_then(|t| t.as_array()) {
                    for tc in tcs {
                        let f = tc.get("function").cloned().unwrap_or(json!({}));
                        let input = f
                            .get("arguments")
                            .and_then(|a| a.as_str())
                            .and_then(|s| serde_json::from_str::<Value>(s).ok())
                            .unwrap_or(json!({}));
                        content.push(json!({
                            "type": "tool_use",
                            "id": tc.get("id").cloned().unwrap_or(json!("")),
                            "name": f.get("name").cloned().unwrap_or(json!("")),
                            "input": input,
                        }));
                        stop_reason = "tool_use".into();
                    }
                }
            }
        }
    }
    let u = resp.get("usage").cloned().unwrap_or(json!({}));
    json!({
        "id": resp.get("id").cloned().unwrap_or(json!("msg_proxy")),
        "type": "message",
        "role": "assistant",
        "model": if model_id.is_empty() { resp.get("model").cloned().unwrap_or(json!("")) } else { json!(model_id) },
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": null,
        "usage": {
            "input_tokens": u.get("prompt_tokens").and_then(|v| v.as_i64()).unwrap_or(0),
            "output_tokens": u.get("completion_tokens").and_then(|v| v.as_i64()).unwrap_or(0),
        }
    })
}
