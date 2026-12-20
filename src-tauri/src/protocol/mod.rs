pub mod anthropic;
pub mod ir;
pub mod openai_chat;
pub mod openai_responses;

use crate::model::WireProtocol;
use ir::{CanonicalRequest, CanonicalResponse, CanonicalStreamEvent};
use serde_json::Value;

pub use ir::{
    cache_hit_percent, estimate_cost, extract_usage_with_vendor, total_input_tokens, Pricing, Usage,
};

#[derive(Clone, Debug)]
pub struct ProtocolError {
    pub status: u16,
    pub message: String,
}

impl ProtocolError {
    pub fn bad_request(msg: impl Into<String>) -> Self {
        Self {
            status: 400,
            message: msg.into(),
        }
    }
}

/// Stateful decoder transforming upstream SSE events into `CanonicalStreamEvent`s.
pub trait StreamDecoder: Send {
    fn push_sse_event(&mut self, event_name: Option<&str>, data: &str)
        -> Vec<CanonicalStreamEvent>;
    fn finish(&mut self) -> Vec<CanonicalStreamEvent>;
}

/// Stateful encoder transforming `CanonicalStreamEvent`s into downstream SSE frames.
pub trait StreamEncoder: Send {
    fn encode_event(&mut self, event: &CanonicalStreamEvent) -> Vec<Vec<u8>>;
    fn finish(&mut self) -> Vec<Vec<u8>>;
}

/// Bidirectional codec for a wire protocol (`OpenAiChat`, `OpenAiResponses`, `Anthropic`).
pub trait ProtocolCodec: Send + Sync {
    #[allow(dead_code)]
    fn protocol(&self) -> WireProtocol;
    fn default_path(&self) -> &'static str;

    fn decode_request(&self, raw: &Value) -> Result<CanonicalRequest, ProtocolError>;
    fn encode_request(&self, req: &CanonicalRequest) -> Result<Value, ProtocolError>;

    fn decode_response(&self, raw: &Value) -> Result<CanonicalResponse, ProtocolError>;
    fn encode_response(&self, resp: &CanonicalResponse) -> Result<Value, ProtocolError>;

    fn create_stream_decoder(&self, fallback_model: &str) -> Box<dyn StreamDecoder>;
    fn create_stream_encoder(&self, model: &str) -> Box<dyn StreamEncoder>;

    /// Lossless fast-path mutation when incoming and upstream protocols match.
    /// Returns `true` if `raw` was modified.
    fn patch_passthrough_request(
        &self,
        raw: &mut Value,
        model_id: &str,
        default_max_output_tokens: Option<i64>,
    ) -> bool;

    /// Format a gateway error payload in this protocol's expected error JSON shape.
    fn encode_error(&self, status: u16, message: &str) -> Value;
}

pub fn codec_for(protocol: WireProtocol) -> &'static dyn ProtocolCodec {
    match protocol {
        WireProtocol::OpenAiChat => &openai_chat::OpenAiChatCodec,
        WireProtocol::OpenAiResponses => &openai_responses::OpenAiResponsesCodec,
        WireProtocol::Anthropic => &anthropic::AnthropicCodec,
    }
}

/// Incremental SSE frame parser resilient to arbitrary chunk boundaries.
#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
    current_event: Option<String>,
    data_lines: Vec<String>,
    data_bytes: usize,
}

const MAX_SSE_LINE_BYTES: usize = 8 * 1024 * 1024;
const MAX_SSE_EVENT_BYTES: usize = 16 * 1024 * 1024;

impl SseParser {
    pub fn push_bytes(&mut self, chunk: &[u8]) -> Vec<(Option<String>, String)> {
        if self.buf.len().saturating_add(chunk.len()) <= MAX_SSE_LINE_BYTES {
            self.buf.extend_from_slice(chunk);
        } else {
            let room = MAX_SSE_LINE_BYTES.saturating_sub(self.buf.len());
            if room > 0 {
                self.buf.extend_from_slice(&chunk[..room]);
            }
            // Drop oversized unterminated line to bound memory usage.
            if !self.buf.contains(&b'\n') {
                self.buf.clear();
                self.data_lines.clear();
                self.data_bytes = 0;
                self.current_event = None;
                return vec![];
            }
        }
        let mut events = vec![];
        while let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            while matches!(line.last(), Some(b'\n' | b'\r')) {
                line.pop();
            }
            let text = String::from_utf8_lossy(&line);
            if text.is_empty() {
                if !self.data_lines.is_empty() {
                    let ev = self.current_event.take();
                    let data = self.data_lines.join("\n");
                    self.data_lines.clear();
                    self.data_bytes = 0;
                    events.push((ev, data));
                } else {
                    self.current_event = None;
                }
            } else if text.starts_with(':') {
                // SSE comment / keep-alive ping
            } else if let Some(rest) = text.strip_prefix("event:") {
                self.current_event = Some(rest.trim().to_string());
            } else if let Some(rest) = text.strip_prefix("data:") {
                let payload = rest.strip_prefix(' ').unwrap_or(rest);
                if self.data_bytes.saturating_add(payload.len()) <= MAX_SSE_EVENT_BYTES {
                    self.data_bytes = self.data_bytes.saturating_add(payload.len());
                    self.data_lines.push(payload.to_string());
                } else {
                    self.data_lines.clear();
                    self.data_bytes = 0;
                    self.current_event = None;
                }
            }
        }
        events
    }

    pub fn flush(&mut self) -> Vec<(Option<String>, String)> {
        let mut events = vec![];
        if !self.buf.is_empty() {
            let remaining = std::mem::take(&mut self.buf);
            let text = String::from_utf8_lossy(&remaining);
            let trimmed = text.trim();
            if let Some(rest) = trimmed.strip_prefix("data:") {
                let payload = rest.strip_prefix(' ').unwrap_or(rest);
                if self.data_bytes.saturating_add(payload.len()) <= MAX_SSE_EVENT_BYTES {
                    self.data_bytes = self.data_bytes.saturating_add(payload.len());
                    self.data_lines.push(payload.to_string());
                }
            }
        }
        if !self.data_lines.is_empty() {
            let ev = self.current_event.take();
            let data = self.data_lines.join("\n");
            self.data_lines.clear();
            self.data_bytes = 0;
            events.push((ev, data));
        }
        events
    }
}
