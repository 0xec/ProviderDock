//! Streaming decoder and encoder for this wire protocol.

use crate::protocol::ir::*;
use crate::protocol::{StreamDecoder, StreamEncoder};
use serde_json::{json, Value};
use std::collections::HashMap;

struct PendingChatTool {
    id: Option<String>,
    name: Option<String>,
    args: Vec<String>,
}

pub(super) struct OpenAiChatStreamDecoder {
    fallback_model: String,
    started: bool,
    finished: bool,
    next_index: usize,
    active_thinking: Option<usize>,
    active_text: Option<usize>,
    tool_indices: HashMap<i64, usize>,
    pending_tools: HashMap<i64, PendingChatTool>,
    last_tool_raw_idx: Option<i64>,
    closed_tools: std::collections::HashSet<usize>,
    next_synthetic_tool_raw: i64,
    stop_reason: StopReason,
    usage: Usage,
}

impl OpenAiChatStreamDecoder {
    pub(super) fn new(fallback_model: &str) -> Self {
        Self {
            fallback_model: fallback_model.to_string(),
            started: false,
            finished: false,
            next_index: 0,
            active_thinking: None,
            active_text: None,
            tool_indices: HashMap::new(),
            pending_tools: HashMap::new(),
            last_tool_raw_idx: None,
            closed_tools: std::collections::HashSet::new(),
            next_synthetic_tool_raw: -1,
            stop_reason: StopReason::EndTurn,
            usage: Usage::default(),
        }
    }

    fn flush_pending_tool(&mut self, raw_idx: i64, out: &mut Vec<CanonicalStreamEvent>) {
        if let Some(pending) = self.pending_tools.remove(&raw_idx) {
            let blk = self.next_index;
            self.next_index += 1;
            self.tool_indices.insert(raw_idx, blk);
            let id = pending
                .id
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("call_{}", blk));
            let name = pending.name.unwrap_or_default();
            out.push(CanonicalStreamEvent::ToolCallStart {
                index: blk,
                id,
                name,
            });
            for partial_json in pending.args {
                out.push(CanonicalStreamEvent::ToolCallArgsDelta {
                    index: blk,
                    partial_json,
                });
            }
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

        if let Some(err) = obj.get("error").filter(|v| !v.is_null()) {
            let msg = err
                .get("message")
                .and_then(|v| v.as_str())
                .or_else(|| err.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| err.to_string());
            self.finished = true;
            out.push(CanonicalStreamEvent::Error { message: msg });
            return out;
        }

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
            self.close_text(&mut out);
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
                    Some(idx) => {
                        self.last_tool_raw_idx = Some(idx);
                        idx
                    }
                    None => {
                        // Some OpenAI-compatible streams omit `index` on subsequent tool calls.
                        let has_new_id = tc
                            .get("id")
                            .and_then(|v| v.as_str())
                            .map(|s| !s.is_empty())
                            .unwrap_or(false);
                        if has_new_id || self.last_tool_raw_idx.is_none() {
                            let syn = self.next_synthetic_tool_raw;
                            self.next_synthetic_tool_raw -= 1;
                            self.last_tool_raw_idx = Some(syn);
                            syn
                        } else {
                            self.last_tool_raw_idx.unwrap_or(0)
                        }
                    }
                };
                let f = tc.get("function").unwrap_or(&Value::Null);
                let chunk_id = tc
                    .get("id")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty());
                let chunk_name = f
                    .get("name")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty());
                let chunk_args = f
                    .get("arguments")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty());

                if let Some(&blk) = self.tool_indices.get(&raw_idx) {
                    if let Some(args) = chunk_args {
                        out.push(CanonicalStreamEvent::ToolCallArgsDelta {
                            index: blk,
                            partial_json: args.to_string(),
                        });
                    }
                } else {
                    let entry = self
                        .pending_tools
                        .entry(raw_idx)
                        .or_insert_with(|| PendingChatTool {
                            id: None,
                            name: None,
                            args: vec![],
                        });
                    if let Some(id) = chunk_id {
                        if entry.id.is_none() {
                            entry.id = Some(id.to_string());
                        }
                    }
                    if let Some(name) = chunk_name {
                        entry.name = Some(name.to_string());
                    }
                    if let Some(args) = chunk_args {
                        entry.args.push(args.to_string());
                    }
                    if entry.name.is_some() {
                        self.flush_pending_tool(raw_idx, &mut out);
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
        let mut pending_keys: Vec<i64> = self.pending_tools.keys().copied().collect();
        pending_keys.sort();
        for raw_idx in pending_keys {
            self.flush_pending_tool(raw_idx, &mut out);
        }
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

pub(super) struct OpenAiChatStreamEncoder {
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
    pub(super) fn new(model: &str) -> Self {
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
                if let Some(existing) = &mut self.last_usage {
                    existing.merge_usage(u);
                } else {
                    self.last_usage = Some(u.clone());
                }
            }
            CanonicalStreamEvent::MessageEnd { stop_reason, usage } => {
                if let Some(u) = usage {
                    if let Some(existing) = &mut self.last_usage {
                        existing.merge_usage(u);
                    } else {
                        self.last_usage = Some(u.clone());
                    }
                }
                if !self.finished {
                    self.finished = true;
                    let fr = match stop_reason {
                        StopReason::ToolUse => "tool_calls",
                        StopReason::MaxTokens => "length",
                        StopReason::ContentFilter => "content_filter",
                        StopReason::EndTurn if !self.tool_slot_map.is_empty() => "tool_calls",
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
                self.finished = true;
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
