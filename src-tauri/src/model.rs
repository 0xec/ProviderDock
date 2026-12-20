use crate::quota_types::QuotaSnapshot;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuotaMode {
    Window,
    Balance,
    None,
}

impl QuotaMode {
    pub fn as_int(self) -> i64 {
        match self {
            QuotaMode::Window => 0,
            QuotaMode::Balance => 1,
            QuotaMode::None => 2,
        }
    }
    pub fn from_int(v: i64) -> Self {
        match v {
            0 => QuotaMode::Window,
            1 => QuotaMode::Balance,
            _ => QuotaMode::None,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            QuotaMode::Window => "window",
            QuotaMode::Balance => "balance",
            QuotaMode::None => "none",
        }
    }
    pub fn from_str(s: &str) -> Self {
        match s {
            "window" => QuotaMode::Window,
            "balance" => QuotaMode::Balance,
            "none" => QuotaMode::None,
            _ => QuotaMode::Balance,
        }
    }
}

/// Strongly-typed wire protocol supported by the gateway, agents, and providers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WireProtocol {
    OpenAiChat,
    OpenAiResponses,
    Anthropic,
}

impl WireProtocol {
    pub fn display_label(self) -> &'static str {
        match self {
            WireProtocol::OpenAiChat => "OpenAI Chat",
            WireProtocol::OpenAiResponses => "OpenAI Responses",
            WireProtocol::Anthropic => "Anthropic",
        }
    }

    pub fn config_key(self) -> &'static str {
        match self {
            WireProtocol::OpenAiChat => "openai-completions",
            WireProtocol::OpenAiResponses => "openai-responses",
            WireProtocol::Anthropic => "anthropic-messages",
        }
    }

    /// Parse protocol from persisted strings, UI labels, or config keys.
    pub fn from_label(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_lowercase();
        if lower.is_empty() {
            return None;
        }
        if lower == "openai-responses" || lower == "responses" || lower.contains("responses") {
            return Some(WireProtocol::OpenAiResponses);
        }
        if lower == "anthropic-messages"
            || lower == "anthropic"
            || (lower.contains("anthropic") && !lower.contains("openai"))
        {
            return Some(WireProtocol::Anthropic);
        }
        if lower == "openai-completions"
            || lower == "openai-chat"
            || lower == "openai chat"
            || lower == "openai"
            || lower.contains("chat")
        {
            return Some(WireProtocol::OpenAiChat);
        }
        None
    }

    /// Detect wire protocol from an HTTP request path.
    pub fn detect_from_path(path: &str) -> Option<Self> {
        let clean = path.split('?').next().unwrap_or(path);
        if clean.ends_with("/messages") || clean.contains("/messages/") {
            Some(WireProtocol::Anthropic)
        } else if clean.ends_with("/responses") || clean.contains("/responses/") {
            Some(WireProtocol::OpenAiResponses)
        } else if clean.ends_with("/chat/completions") || clean.ends_with("/completions") {
            Some(WireProtocol::OpenAiChat)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSpec {
    pub id: String,
    /// 面向用户的显示名称；空字符串表示未设置，展示时回退为模型 ID。
    /// 仅用于展示，内部表示（请求/Agent 配置）仍使用 id。
    #[serde(default)]
    pub display_name: String,
    pub context_limit_k: i32,
    pub max_output_tokens_k: i32,
    pub input_modalities: Vec<String>,
    pub reasoning_levels: Vec<String>,
    #[serde(skip)]
    pub input_cost_per_m: f64,
    #[serde(skip)]
    pub output_cost_per_m: f64,
    #[serde(skip)]
    pub cache_read_cost_per_m: f64,
    #[serde(skip)]
    pub cache_write_cost_per_m: f64,
    #[serde(skip)]
    pub has_pricing: bool,
}

impl ModelSpec {
    pub fn new(
        id: &str,
        context_limit_k: i32,
        max_output_tokens_k: i32,
        modalities: &[&str],
        reasoning_levels: &[&str],
    ) -> Self {
        Self {
            id: id.to_string(),
            display_name: String::new(),
            context_limit_k,
            max_output_tokens_k,
            input_modalities: modalities.iter().map(|s| s.to_string()).collect(),
            reasoning_levels: reasoning_levels.iter().map(|s| s.to_string()).collect(),
            input_cost_per_m: 0.0,
            output_cost_per_m: 0.0,
            cache_read_cost_per_m: 0.0,
            cache_write_cost_per_m: 0.0,
            has_pricing: false,
        }
    }

    pub fn to_json_value(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id,
            "displayName": self.display_name_for_user(),
            "contextLimitK": self.context_limit_k,
            "maxOutputTokensK": self.max_output_tokens_k,
            "inputModalities": self.input_modalities,
            "reasoningLevels": self.reasoning_levels,
        })
    }

    /// 用户可见的显示名称：未设置时回退为模型 ID。
    pub fn display_name_for_user(&self) -> &str {
        if self.display_name.is_empty() {
            &self.id
        } else {
            &self.display_name
        }
    }
}

/// Legacy/UI-compatible quota window view item.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindow {
    pub label: String,
    pub remaining_percent: i32,
    pub reset_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_at_ms: Option<i64>,
}

impl QuotaWindow {
    pub fn new(
        label: impl Into<String>,
        remaining_percent: i32,
        reset_text: impl Into<String>,
    ) -> Self {
        Self {
            label: label.into(),
            remaining_percent,
            reset_text: reset_text.into(),
            period_key: None,
            reset_at_ms: None,
        }
    }

    pub fn with_metadata(
        mut self,
        period_key: impl Into<String>,
        reset_at_ms: Option<i64>,
    ) -> Self {
        self.period_key = Some(period_key.into());
        self.reset_at_ms = reset_at_ms;
        self
    }

    pub fn to_json_value(&self) -> serde_json::Value {
        let mut obj = serde_json::json!({
            "label": self.label,
            "remainingPercent": self.remaining_percent,
            "resetText": self.reset_text,
        });
        if let Some(ref pk) = self.period_key {
            obj["period"] = serde_json::json!(pk);
        }
        if let Some(ms) = self.reset_at_ms {
            obj["resetAtMs"] = serde_json::json!(ms);
        }
        obj
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaMetric {
    pub label: String,
    pub value: String,
    pub kind: String,
    pub remaining_percent: i32,
}

impl QuotaMetric {
    pub fn text(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
            kind: "text".to_string(),
            remaining_percent: -1,
        }
    }
    pub fn percent(label: impl Into<String>, percent: i32) -> Self {
        Self {
            label: label.into(),
            value: format!("{}%", percent),
            kind: "percent".to_string(),
            remaining_percent: percent,
        }
    }
    pub fn to_json_value(&self) -> serde_json::Value {
        serde_json::json!({
            "label": self.label,
            "value": self.value,
            "kind": self.kind,
            "remainingPercent": self.remaining_percent,
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionAccount {
    pub id: String,
    pub provider_id: String,
    pub name: String,
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub quota_endpoint: String,
    #[serde(default)]
    pub api_key: String,
    /// True when the persisted ciphertext could not be decrypted on load. Kept
    /// out of serialized payloads; used to avoid wiping the stored secret.
    #[serde(skip)]
    pub key_unavailable: bool,
    #[serde(default)]
    pub team_id: String,
    #[serde(default)]
    pub project_id: String,
    #[serde(default = "default_quota_mode")]
    pub quota_mode: QuotaMode,
    #[serde(default)]
    pub windows: Vec<QuotaWindow>,
    #[serde(default)]
    pub balance_text: String,
    #[serde(default)]
    pub metrics: Vec<QuotaMetric>,
    #[serde(default)]
    pub quota_snapshot: Option<QuotaSnapshot>,
    #[serde(default)]
    pub last_quota_refresh_text: String,
    #[serde(default = "default_refresh_minutes")]
    pub refresh_interval_minutes: i32,
    #[serde(default = "default_true")]
    pub show_in_floating: bool,
    #[serde(default)]
    pub models: Vec<ModelSpec>,
}

fn default_quota_mode() -> QuotaMode {
    QuotaMode::Window
}
fn default_refresh_minutes() -> i32 {
    15
}
fn default_true() -> bool {
    true
}

impl Default for SubscriptionAccount {
    fn default() -> Self {
        Self {
            id: String::new(),
            provider_id: String::new(),
            name: String::new(),
            protocol: String::new(),
            endpoint: String::new(),
            quota_endpoint: String::new(),
            api_key: String::new(),
            key_unavailable: false,
            team_id: String::new(),
            project_id: String::new(),
            quota_mode: QuotaMode::Window,
            windows: vec![],
            balance_text: String::new(),
            metrics: vec![],
            quota_snapshot: None,
            last_quota_refresh_text: String::new(),
            refresh_interval_minutes: 15,
            show_in_floating: true,
            models: vec![],
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentBinding {
    #[serde(default)]
    pub sub_id: String,
    #[serde(default)]
    pub model_id: String,
}

/// 思考档位缺失时的自动映射方向：向高一档或向低一档。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ThinkingFallbackDirection {
    #[default]
    Up,
    Down,
}

impl ThinkingFallbackDirection {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Up => "up",
            Self::Down => "down",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("down") {
            Self::Down
        } else {
            Self::Up
        }
    }

    pub fn try_parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "up" => Ok(Self::Up),
            "down" => Ok(Self::Down),
            other => Err(format!("无效的思考档位映射方向：{}", other)),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentConfigPlan {
    pub agent_id: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_route_mode")]
    pub route_mode: String,
    #[serde(default = "default_gateway_port")]
    pub gateway_port: u16,
    #[serde(default)]
    pub bindings: Vec<AgentBinding>,
    #[serde(default)]
    pub default_binding: AgentBinding,
    /// 锁定辅助模型为当前活跃模型。默认关闭，仅 Claude Desktop 与 Antigravity 读取。
    #[serde(default)]
    pub lock_auxiliary_model: bool,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
    /// 思考档位缺失时的自动映射方向（仅支持思考档位映射的 Agent 消费）。
    #[serde(default)]
    pub thinking_fallback_direction: ThinkingFallbackDirection,
}

fn default_route_mode() -> String {
    "direct".to_string()
}
fn default_gateway_port() -> u16 {
    18080
}

pub fn ordered_bindings_default_first(plan: &AgentConfigPlan) -> Vec<AgentBinding> {
    if !plan.bindings.is_empty() {
        return plan.bindings.clone();
    }
    if !plan.default_binding.model_id.is_empty() {
        return vec![plan.default_binding.clone()];
    }
    vec![]
}

#[derive(Clone, Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ProviderDescriptor {
    pub id: String,
    pub display_name: String,
    pub icon_glyph: String,
    pub supported_protocols: Vec<String>,
    pub quota_mode: String,
    pub default_endpoint: String,
    pub default_models: Vec<ModelSpec>,
}

/// Information about the latest available application release.
#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub download_url: String,
    pub has_update: bool,
}
