//! Canonical request/response/stream IR shared by every protocol codec.

use super::usage::Usage;
use serde_json::{Map, Value};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Role {
    User,
    Assistant,
    Tool,
}

#[derive(Clone, Debug)]
pub struct SystemBlock {
    pub text: String,
    pub cache_control: Option<Value>,
}

#[derive(Clone, Debug)]
pub enum ContentPart {
    Text {
        text: String,
        cache_control: Option<Value>,
    },
    Thinking {
        text: String,
        signature: Option<String>,
    },
    ImageUrl {
        url: String,
        detail: Option<String>,
    },
    ImageBase64 {
        media_type: String,
        data: String,
    },
    ToolCall {
        id: String,
        name: String,
        arguments: Value,
    },
    ToolResult {
        tool_call_id: String,
        content: String,
        is_error: bool,
    },
}

#[derive(Clone, Debug)]
pub struct CanonicalMessage {
    pub role: Role,
    pub content: Vec<ContentPart>,
}

#[derive(Clone, Debug)]
pub struct ToolDefinition {
    pub name: String,
    pub description: String,
    pub parameters: Value,
    pub strict: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolChoice {
    Auto,
    None,
    Required,
    Named(String),
}

#[derive(Clone, Debug, Default)]
pub struct ReasoningConfig {
    pub effort: Option<String>,
    pub budget_tokens: Option<i64>,
}

#[derive(Clone, Debug, Default)]
pub struct CanonicalRequest {
    pub model: String,
    pub system: Vec<SystemBlock>,
    pub messages: Vec<CanonicalMessage>,
    pub tools: Vec<ToolDefinition>,
    pub tool_choice: Option<ToolChoice>,
    pub stream: bool,
    pub max_output_tokens: Option<i64>,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub stop_sequences: Vec<String>,
    pub reasoning: Option<ReasoningConfig>,
    pub prompt_cache_key: Option<String>,
    #[allow(dead_code)]
    pub extra: Map<String, Value>,
}

// ---------- Canonical Response IR ----------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum StopReason {
    #[default]
    EndTurn,
    MaxTokens,
    ToolUse,
    StopSequence,
    ContentFilter,
    Other(String),
}

#[derive(Clone, Debug, Default)]
pub struct CanonicalResponse {
    pub id: String,
    pub model: String,
    pub content: Vec<ContentPart>,
    pub stop_reason: StopReason,
    pub usage: Usage,
}

// ---------- Canonical Streaming Event IR ----------

#[derive(Clone, Debug)]
pub enum CanonicalStreamEvent {
    MessageStart {
        id: String,
        model: String,
    },
    ThinkingStart {
        index: usize,
    },
    ThinkingDelta {
        index: usize,
        text: String,
    },
    ThinkingSignatureDelta {
        index: usize,
        signature: String,
    },
    ThinkingEnd {
        index: usize,
    },
    TextStart {
        index: usize,
    },
    TextDelta {
        index: usize,
        text: String,
    },
    TextEnd {
        index: usize,
    },
    ToolCallStart {
        index: usize,
        id: String,
        name: String,
    },
    ToolCallArgsDelta {
        index: usize,
        partial_json: String,
    },
    ToolCallEnd {
        index: usize,
    },
    UsageUpdate(Usage),
    MessageEnd {
        stop_reason: StopReason,
        usage: Option<Usage>,
    },
    Error {
        message: String,
    },
}
