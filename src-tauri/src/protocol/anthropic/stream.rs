//! Streaming decoder and encoder for this wire protocol.

use crate::protocol::ir::*;
use crate::protocol::{StreamDecoder, StreamEncoder};
use serde_json::{json, Value};
use std::collections::HashMap;

enum AnthBlockKind {
    Thinking,
    Text,
    ToolCall,
}

pub(super) struct AnthropicStreamDecoder {
    fallback_model: String,
    started: bool,
    finished: bool,
    blocks: HashMap<usize, AnthBlockKind>,
    stop_reason: StopReason,
    usage: Usage,
}

impl AnthropicStreamDecoder {
    pub(super) fn new(fallback_model: &str) -> Self {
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
                let mut remaining: Vec<(usize, AnthBlockKind)> = self.blocks.drain().collect();
                remaining.sort_by_key(|(i, _)| *i);
                for (index, kind) in remaining {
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

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
enum BlockKind {
    Thinking,
    Text,
    ToolCall,
}

struct PendingTool {
    id: String,
    name: String,
    args: Vec<String>,
    ended: bool,
}

pub(super) struct AnthropicStreamEncoder {
    model_id: String,
    msg_id: String,
    msg_started: bool,
    finished: bool,
    saw_tool_use: bool,
    next_block: usize,
    index_map: HashMap<(BlockKind, usize), usize>,
    open_blocks: Vec<usize>,
    active_tool: Option<usize>,
    pending_tools: Vec<(usize, PendingTool)>,
    last_usage: Usage,
}

impl AnthropicStreamEncoder {
    pub(super) fn new(model_id: &str) -> Self {
        Self {
            model_id: model_id.to_string(),
            msg_id: format!("msg_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]),
            msg_started: false,
            finished: false,
            saw_tool_use: false,
            next_block: 0,
            index_map: HashMap::new(),
            open_blocks: vec![],
            active_tool: None,
            pending_tools: vec![],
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

    fn close_all_open(&mut self, out: &mut Vec<Vec<u8>>) {
        let prev_open: Vec<usize> = std::mem::take(&mut self.open_blocks);
        for prev in prev_open {
            out.push(Self::event(
                "content_block_stop",
                json!({"type": "content_block_stop", "index": prev}),
            ));
        }
        self.active_tool = None;
    }

    fn alloc_block(&mut self, kind: BlockKind, canonical_idx: usize) -> usize {
        let blk = self.next_block;
        self.next_block += 1;
        self.index_map.insert((kind, canonical_idx), blk);
        self.open_blocks.push(blk);
        blk
    }

    fn close_block(&mut self, kind: BlockKind, canonical_idx: usize, out: &mut Vec<Vec<u8>>) {
        if let Some(&blk) = self.index_map.get(&(kind, canonical_idx)) {
            if let Some(pos) = self.open_blocks.iter().position(|&b| b == blk) {
                self.open_blocks.remove(pos);
                out.push(Self::event(
                    "content_block_stop",
                    json!({"type": "content_block_stop", "index": blk}),
                ));
            }
            if kind == BlockKind::ToolCall && self.active_tool == Some(canonical_idx) {
                self.active_tool = None;
            }
        }
    }

    fn emit_tool_start(
        &mut self,
        canonical_idx: usize,
        id: &str,
        name: &str,
        out: &mut Vec<Vec<u8>>,
    ) -> usize {
        self.saw_tool_use = true;
        let blk = self.alloc_block(BlockKind::ToolCall, canonical_idx);
        let tool_id = if id.is_empty() {
            format!("toolu_{}", blk)
        } else {
            id.to_string()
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
        blk
    }

    fn flush_pending_tools(&mut self, force_close: bool, out: &mut Vec<Vec<u8>>) {
        while self.active_tool.is_none() && !self.pending_tools.is_empty() {
            let (canon_idx, tool) = self.pending_tools.remove(0);
            let blk = self.emit_tool_start(canon_idx, &tool.id, &tool.name, out);
            for partial_json in tool.args {
                out.push(Self::event(
                    "content_block_delta",
                    json!({
                        "type": "content_block_delta",
                        "index": blk,
                        "delta": {"type": "input_json_delta", "partial_json": partial_json}
                    }),
                ));
            }
            if tool.ended || force_close {
                self.close_block(BlockKind::ToolCall, canon_idx, out);
            } else {
                self.active_tool = Some(canon_idx);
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
                self.close_all_open(&mut out);
                let blk = self.alloc_block(BlockKind::Thinking, *index);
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
                let blk = match self
                    .index_map
                    .get(&(BlockKind::Thinking, *index))
                    .copied()
                    .filter(|b| self.open_blocks.contains(b))
                {
                    Some(b) => b,
                    None => {
                        self.close_all_open(&mut out);
                        let b = self.alloc_block(BlockKind::Thinking, *index);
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
                if let Some(&blk) = self
                    .index_map
                    .get(&(BlockKind::Thinking, *index))
                    .filter(|b| self.open_blocks.contains(b))
                {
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
                self.close_block(BlockKind::Thinking, *index, &mut out);
            }
            CanonicalStreamEvent::TextStart { index } => {
                self.ensure_started(&mut out);
                self.close_all_open(&mut out);
                let blk = self.alloc_block(BlockKind::Text, *index);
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
                let blk = match self
                    .index_map
                    .get(&(BlockKind::Text, *index))
                    .copied()
                    .filter(|b| self.open_blocks.contains(b))
                {
                    Some(b) => b,
                    None => {
                        self.close_all_open(&mut out);
                        let b = self.alloc_block(BlockKind::Text, *index);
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
                self.close_block(BlockKind::Text, *index, &mut out);
            }
            CanonicalStreamEvent::ToolCallStart { index, id, name } => {
                self.ensure_started(&mut out);
                // Anthropic content blocks are strictly sequential. If another tool call
                // block is still open (interleaved parallel calls), buffer this tool until
                // the active tool ends so deltas never target a closed block.
                if self.active_tool == Some(*index) {
                    // Duplicate start for the already-active tool block.
                } else if self.active_tool.is_some() {
                    if let Some((_, tool)) =
                        self.pending_tools.iter_mut().find(|(i, _)| i == index)
                    {
                        if tool.id.is_empty() && !id.is_empty() {
                            tool.id = id.clone();
                        }
                        if tool.name.is_empty() && !name.is_empty() {
                            tool.name = name.clone();
                        }
                    } else {
                        self.pending_tools.push((
                            *index,
                            PendingTool {
                                id: id.clone(),
                                name: name.clone(),
                                args: vec![],
                                ended: false,
                            },
                        ));
                    }
                } else {
                    self.close_all_open(&mut out);
                    let buffered_pos = self.pending_tools.iter().position(|(i, _)| i == index);
                    let (final_id, final_name, buffered_args, buffered_ended) = match buffered_pos {
                        Some(pos) => {
                            let (_, tool) = self.pending_tools.remove(pos);
                            (
                                if id.is_empty() { tool.id } else { id.clone() },
                                if name.is_empty() { tool.name } else { name.clone() },
                                tool.args,
                                tool.ended,
                            )
                        }
                        None => (id.clone(), name.clone(), vec![], false),
                    };
                    self.emit_tool_start(*index, &final_id, &final_name, &mut out);
                    self.active_tool = Some(*index);
                    if let Some(&blk) = self.index_map.get(&(BlockKind::ToolCall, *index)) {
                        for chunk in buffered_args {
                            out.push(Self::event(
                                "content_block_delta",
                                json!({
                                    "type": "content_block_delta",
                                    "index": blk,
                                    "delta": {"type": "input_json_delta", "partial_json": chunk}
                                }),
                            ));
                        }
                    }
                    if buffered_ended {
                        self.close_block(BlockKind::ToolCall, *index, &mut out);
                        self.flush_pending_tools(false, &mut out);
                    }
                }
            }
            CanonicalStreamEvent::ToolCallArgsDelta {
                index,
                partial_json,
            } => {
                if self.active_tool == Some(*index) {
                    if let Some(&blk) = self.index_map.get(&(BlockKind::ToolCall, *index)) {
                        if self.open_blocks.contains(&blk) {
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
                } else if let Some((_, tool)) =
                    self.pending_tools.iter_mut().find(|(i, _)| i == index)
                {
                    tool.args.push(partial_json.clone());
                } else {
                    self.pending_tools.push((
                        *index,
                        PendingTool {
                            id: String::new(),
                            name: String::new(),
                            args: vec![partial_json.clone()],
                            ended: false,
                        },
                    ));
                }
            }
            CanonicalStreamEvent::ToolCallEnd { index } => {
                if self.active_tool == Some(*index) {
                    self.close_block(BlockKind::ToolCall, *index, &mut out);
                    self.flush_pending_tools(false, &mut out);
                } else if let Some((_, tool)) =
                    self.pending_tools.iter_mut().find(|(i, _)| i == index)
                {
                    tool.ended = true;
                } else {
                    self.close_block(BlockKind::ToolCall, *index, &mut out);
                }
            }
            CanonicalStreamEvent::UsageUpdate(u) => {
                self.last_usage.merge_usage(u);
            }
            CanonicalStreamEvent::MessageEnd { stop_reason, usage } => {
                if let Some(u) = usage {
                    self.last_usage.merge_usage(u);
                }
                if !self.finished {
                    self.ensure_started(&mut out);
                    self.finished = true;
                    self.close_all_open(&mut out);
                    self.flush_pending_tools(true, &mut out);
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
                            .max(0)
                    } else {
                        self.last_usage.input_tokens.max(0)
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
                self.finished = true;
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
