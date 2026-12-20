//! Streaming decoder and encoder for this wire protocol.

use crate::protocol::ir::*;
use crate::protocol::{StreamDecoder, StreamEncoder};
use serde_json::{json, Value};
use std::collections::HashMap;

// ---------- Stream Decoder (OpenAI Responses SSE -> CanonicalStreamEvent) ----------

#[derive(Clone, Copy, PartialEq, Eq)]
enum RespItemKind {
    Reasoning,
    Message,
    FunctionCall,
}

pub(super) struct OpenAiResponsesStreamDecoder {
    fallback_model: String,
    started: bool,
    finished: bool,
    items: HashMap<usize, RespItemKind>,
    has_tool: bool,
    stop_reason: StopReason,
    usage: Usage,
}

impl OpenAiResponsesStreamDecoder {
    pub(super) fn new(fallback_model: &str) -> Self {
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
                if !self.started {
                    self.started = true;
                    out.push(CanonicalStreamEvent::MessageStart {
                        id: "resp_proxy".to_string(),
                        model: self.fallback_model.clone(),
                    });
                }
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
                if !self.started {
                    self.started = true;
                    out.push(CanonicalStreamEvent::MessageStart {
                        id: "resp_proxy".to_string(),
                        model: self.fallback_model.clone(),
                    });
                }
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
                if !self.started {
                    self.started = true;
                    out.push(CanonicalStreamEvent::MessageStart {
                        id: "resp_proxy".to_string(),
                        model: self.fallback_model.clone(),
                    });
                }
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
                if !self.started {
                    self.started = true;
                    out.push(CanonicalStreamEvent::MessageStart {
                        id: "resp_proxy".to_string(),
                        model: self.fallback_model.clone(),
                    });
                }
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
                self.drain_open_items(&mut out);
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
        self.drain_open_items(&mut out);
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

impl OpenAiResponsesStreamDecoder {
    fn drain_open_items(&mut self, out: &mut Vec<CanonicalStreamEvent>) {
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

pub(super) struct OpenAiResponsesStreamEncoder {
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
    pub(super) fn new(model: &str) -> Self {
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
                let summary_part = json!({"type": "summary_text", "text": text});
                out.push(Self::event(
                    "response.reasoning_summary_part.done",
                    json!({
                        "type": "response.reasoning_summary_part.done",
                        "item_id": item_id,
                        "output_index": output_index,
                        "summary_index": 0,
                        "part": summary_part,
                    }),
                ));
                let done_item = json!({
                    "id": item_id,
                    "type": "reasoning",
                    "status": "completed",
                    "summary": [summary_part],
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
                self.close_item(*index, &mut out);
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
                out.push(Self::event(
                    "response.reasoning_summary_part.added",
                    json!({
                        "type": "response.reasoning_summary_part.added",
                        "item_id": item_id,
                        "output_index": output_index,
                        "summary_index": 0,
                        "part": {"type": "summary_text", "text": ""}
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
                self.close_item(*index, &mut out);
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
                self.close_item(*index, &mut out);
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
                self.finished = true;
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
