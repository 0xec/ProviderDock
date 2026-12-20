//! Canonical request/response/stream IR shared by every protocol codec.

use super::usage::Usage;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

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
        /// Multimodal parts attached to the tool result (e.g. MCP screenshots).
        media: Vec<ToolResultMedia>,
    },
}

/// Non-text content carried inside a tool result.
#[derive(Clone, Debug)]
pub enum ToolResultMedia {
    ImageUrl {
        url: String,
        detail: Option<String>,
    },
    ImageBase64 {
        media_type: String,
        data: String,
    },
}

/// Structured-output constraint (`response_format` / `text.format` / `output_config.format`).
#[derive(Clone, Debug, PartialEq)]
pub enum ResponseFormat {
    Text,
    JsonObject,
    JsonSchema {
        name: String,
        description: Option<String>,
        schema: Value,
        strict: Option<bool>,
    },
}

impl ResponseFormat {
    /// Parse OpenAI Chat Completions `response_format` (`{"type":"json_schema","json_schema":{...}}`).
    pub fn from_openai_chat(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        match obj.get("type").and_then(|t| t.as_str())? {
            "text" => Some(Self::Text),
            "json_object" => Some(Self::JsonObject),
            "json_schema" => {
                let spec = obj.get("json_schema").and_then(|s| s.as_object())?;
                Some(Self::JsonSchema {
                    name: spec
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("response")
                        .to_string(),
                    description: spec
                        .get("description")
                        .and_then(|d| d.as_str())
                        .map(str::to_string),
                    schema: spec
                        .get("schema")
                        .cloned()
                        .unwrap_or_else(|| json!({"type": "object"})),
                    strict: spec.get("strict").and_then(|s| s.as_bool()),
                })
            }
            _ => None,
        }
    }

    pub fn to_openai_chat_value(&self) -> Option<Value> {
        match self {
            Self::Text => Some(json!({"type": "text"})),
            Self::JsonObject => Some(json!({"type": "json_object"})),
            Self::JsonSchema {
                name,
                description,
                schema,
                strict,
            } => {
                let mut spec = Map::new();
                spec.insert(
                    "name".into(),
                    json!(if name.is_empty() { "response" } else { name.as_str() }),
                );
                spec.insert("schema".into(), schema.clone());
                if let Some(d) = description {
                    spec.insert("description".into(), json!(d));
                }
                if let Some(s) = strict {
                    spec.insert("strict".into(), json!(s));
                }
                Some(json!({"type": "json_schema", "json_schema": Value::Object(spec)}))
            }
        }
    }

    /// Parse OpenAI Responses `text.format` (json_schema fields live at top level).
    pub fn from_responses_format(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        match obj.get("type").and_then(|t| t.as_str())? {
            "text" => Some(Self::Text),
            "json_object" => Some(Self::JsonObject),
            "json_schema" => {
                let spec = obj
                    .get("json_schema")
                    .and_then(|s| s.as_object())
                    .unwrap_or(obj);
                Some(Self::JsonSchema {
                    name: spec
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("response")
                        .to_string(),
                    description: spec
                        .get("description")
                        .and_then(|d| d.as_str())
                        .map(str::to_string),
                    schema: spec
                        .get("schema")
                        .cloned()
                        .unwrap_or_else(|| json!({"type": "object"})),
                    strict: spec.get("strict").and_then(|s| s.as_bool()),
                })
            }
            _ => None,
        }
    }

    pub fn to_responses_format_value(&self) -> Option<Value> {
        match self {
            Self::Text => Some(json!({"type": "text"})),
            Self::JsonObject => Some(json!({"type": "json_object"})),
            Self::JsonSchema {
                name,
                description,
                schema,
                strict,
            } => {
                let mut spec = Map::new();
                spec.insert("type".into(), json!("json_schema"));
                spec.insert(
                    "name".into(),
                    json!(if name.is_empty() { "response" } else { name.as_str() }),
                );
                spec.insert("schema".into(), schema.clone());
                if let Some(d) = description {
                    spec.insert("description".into(), json!(d));
                }
                if let Some(s) = strict {
                    spec.insert("strict".into(), json!(s));
                }
                Some(Value::Object(spec))
            }
        }
    }

    /// Parse Anthropic `output_config.format`.
    pub fn from_anthropic_format(v: &Value) -> Option<Self> {
        let obj = v.as_object()?;
        match obj.get("type").and_then(|t| t.as_str())? {
            "text" => Some(Self::Text),
            "json_object" => Some(Self::JsonObject),
            "json_schema" => Some(Self::JsonSchema {
                name: obj
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("response")
                    .to_string(),
                description: obj
                    .get("description")
                    .and_then(|d| d.as_str())
                    .map(str::to_string),
                schema: obj
                    .get("schema")
                    .cloned()
                    .unwrap_or_else(|| json!({"type": "object"})),
                strict: obj.get("strict").and_then(|s| s.as_bool()),
            }),
            _ => None,
        }
    }

    /// Anthropic only supports `json_schema` structured output; other variants
    /// return `None` so the encoder can log the degradation.
    pub fn to_anthropic_format_value(&self) -> Option<Value> {
        match self {
            Self::JsonSchema { schema, .. } => Some(json!({"type": "json_schema", "schema": schema})),
            Self::Text | Self::JsonObject => None,
        }
    }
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
    pub response_format: Option<ResponseFormat>,
    #[allow(dead_code)]
    pub extra: Map<String, Value>,
}

/// Cache-affinity key for OpenAI-compatible upstreams (Chat Completions / Responses).
///
/// A client-supplied `prompt_cache_key` is always passed through untouched. When the client
/// sends none (e.g. Anthropic-wire harnesses such as Claude Desktop), derive a stable key
/// from the stable parts of the request — model, system prompt and tools — hashed with
/// SHA-256. The hash depends only on content, so every turn of one conversation yields the
/// same upstream cache-sharding bucket while distinct harness configurations shard apart.
/// Sampling knobs (temperature, stream flags, token caps) are deliberately excluded: they
/// vary mid-conversation and would needlessly break affinity.
pub fn cache_affinity_key(req: &CanonicalRequest) -> Option<String> {
    if let Some(key) = req
        .prompt_cache_key
        .as_deref()
        .map(str::trim)
        .filter(|k| !k.is_empty())
    {
        return Some(key.to_string());
    }
    let system = req
        .system
        .iter()
        .map(|s| s.text.as_str())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    if system.is_empty() && req.tools.is_empty() {
        // Nothing stable left to shard on; leave the field absent rather than inventing one.
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(req.model.as_bytes());
    hasher.update([0]);
    hasher.update(system.as_bytes());
    if !req.tools.is_empty() {
        hasher.update([1]);
        for tool in &req.tools {
            hasher.update(tool.name.as_bytes());
            hasher.update([0]);
            hasher.update(tool.description.as_bytes());
            hasher.update([0]);
            hasher.update(tool.parameters.to_string().as_bytes());
        }
    }
    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|b| format!("{:02x}", b)).collect();
    Some(format!("pd-{}", &hex[..24]))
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
