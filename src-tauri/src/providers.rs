use crate::model::*;
use chrono::{Local, TimeZone};
use serde_json::Value;

#[derive(Clone, Debug)]
pub struct QuotaRequest {
    pub url: String,
    pub post: bool,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

impl QuotaRequest {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            post: false,
            headers: vec![("Accept".into(), "application/json".into())],
            body: None,
        }
    }
    pub fn bearer(mut self, api_key: &str) -> Self {
        if !api_key.trim().is_empty() {
            self.headers.push((
                "Authorization".into(),
                format!("Bearer {}", strip_bearer(api_key)),
            ));
        }
        self
    }
    pub fn header(mut self, k: &str, v: &str) -> Self {
        if !v.is_empty() {
            self.headers.push((k.into(), v.into()));
        }
        self
    }
}

#[derive(Clone, Debug)]
pub struct UpstreamRequest {
    pub url: String,
    pub post: bool,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProviderKind {
    OpenCode,
    StepFun,
    DeepSeek,
    Command,
    Grok,
    Glm,
    MiniMax,
    Mimo,
    Custom,
    Generic,
}

#[derive(Clone, Debug)]
pub struct Provider {
    pub desc: ProviderDescriptor,
    pub kind: ProviderKind,
}

// ---------- helpers ----------

pub fn strip_bearer(token: &str) -> String {
    let t = token.trim();
    if t.len() >= 7 && t[..7].eq_ignore_ascii_case("Bearer ") {
        t[7..].trim().to_string()
    } else {
        t.to_string()
    }
}

fn js_num(v: &Value) -> Option<f64> {
    if let Some(n) = v.as_f64() {
        return Some(n);
    }
    if let Some(s) = v.as_str() {
        return s.trim().parse::<f64>().ok();
    }
    None
}

fn js_num_or(v: &Value, fallback: f64) -> f64 {
    js_num(v).unwrap_or(fallback)
}

fn num2(v: f64) -> String {
    format!("{:.2}", v)
}

fn pct_clamp(v: i64) -> i32 {
    v.clamp(0, 100) as i32
}

fn fmt_reset_ms(ms: i64) -> String {
    if ms <= 0 {
        return "自动重置".to_string();
    }
    let dt = Local.timestamp_millis_opt(ms).single();
    match dt {
        Some(dt) => {
            let now_year = Local::now().format("%Y").to_string();
            let fmt = if dt.format("%Y").to_string() == now_year {
                "%m-%d %H:%M"
            } else {
                "%Y-%m-%d %H:%M"
            };
            format!("{} 重置", dt.format(fmt))
        }
        None => "自动重置".to_string(),
    }
}

fn epoch_to_ms(raw: i64) -> i64 {
    if raw > 0 && raw < 1_000_000_000_000 {
        raw * 1000
    } else {
        raw
    }
}

fn parse_reset_str(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(raw) {
        return Some(dt.timestamp_millis());
    }
    for fmt in ["%Y-%m-%dT%H:%M:%S%.fZ", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(raw, fmt) {
            if let Some(local) = Local.from_local_datetime(&ndt).single() {
                return Some(local.timestamp_millis());
            }
        }
    }
    if let Ok(n) = raw.parse::<i64>() {
        if n > 0 {
            return Some(epoch_to_ms(n));
        }
    }
    None
}

fn remaining_percent_from_window_obj(obj: &Value) -> Option<i32> {
    if let Some(v) = obj.get("remaining_percent").and_then(js_num) {
        return Some(pct_clamp(v.round() as i64));
    }
    if let Some(v) = obj.get("remainingPercent").and_then(js_num) {
        return Some(pct_clamp(v.round() as i64));
    }
    for key in ["used_percent", "usedPercent", "usagePercent", "percentage", "percent"] {
        if let Some(v) = obj.get(key).and_then(js_num) {
            return Some(pct_clamp(100 - v.round() as i64));
        }
    }
    for key in ["rate", "ratio", "fraction"] {
        if let Some(v) = obj.get(key).and_then(js_num) {
            let percent = if v <= 1.0 { v * 100.0 } else { v };
            return Some(pct_clamp(100 - percent.round() as i64));
        }
    }
    let first = |keys: &[&str]| -> Option<f64> {
        for k in keys {
            if let Some(v) = obj.get(*k) {
                return js_num(v);
            }
        }
        None
    };
    let total = first(&["total", "limit", "max", "quota", "cap"]);
    let used = first(&["used", "usage", "consumed"]);
    let remaining = first(&["remaining", "left", "available"]);
    if let Some(total) = total {
        if total > 0.0 {
            if let Some(r) = remaining {
                if r >= 0.0 {
                    return Some(pct_clamp((r / total * 100.0).round() as i64));
                }
            }
            if let Some(u) = used {
                if u >= 0.0 {
                    return Some(pct_clamp(100 - (u / total * 100.0).round() as i64));
                }
            }
        }
    }
    None
}

fn reset_text_from_window_obj(obj: &Value, fallback: &Value) -> String {
    fn parse_from(target: &Value) -> Option<String> {
        if !target.is_object() {
            return None;
        }
        for key in [
            "resetInSec", "reset_in_sec", "resetInSeconds", "reset_in_seconds",
            "resetAfterSeconds", "reset_after_seconds", "resetsIn", "resets_in",
            "remainingSeconds", "remaining_seconds",
        ] {
            if let Some(v) = target.get(key) {
                if let Some(secs) = js_num(v) {
                    if secs > 0.0 {
                        return Some(fmt_reset_ms(Local::now().timestamp_millis() + (secs as i64) * 1000));
                    }
                }
            }
        }
        for key in ["resetInMs", "reset_in_ms", "remains_time"] {
            if let Some(v) = target.get(key) {
                if let Some(ms) = js_num(v) {
                    if ms > 0.0 {
                        return Some(fmt_reset_ms(Local::now().timestamp_millis() + ms as i64));
                    }
                }
            }
        }
        for key in [
            "resetsAt", "resets_at", "resetAt", "reset_at", "resetTime", "reset_time",
            "resets_at_ms", "reset_at_ms", "expiresAt", "expires_at", "expire_at",
            "next_reset_time", "nextResetTime",
        ] {
            if let Some(v) = target.get(key) {
                if let Some(s) = v.as_str() {
                    if let Some(ms) = parse_reset_str(s) {
                        return Some(fmt_reset_ms(ms));
                    }
                } else if let Some(n) = js_num(v) {
                    let n = n as i64;
                    if n > 0 {
                        return Some(fmt_reset_ms(epoch_to_ms(n)));
                    }
                }
            }
        }
        None
    }
    parse_from(obj)
        .or_else(|| parse_from(fallback))
        .unwrap_or_else(|| "自动重置".to_string())
}

fn quota_data_object(root: &Value) -> &Value {
    if let Some(d) = root.get("data") {
        if d.is_object() {
            return d;
        }
    }
    if let Some(u) = root.get("usage") {
        if u.is_object() {
            return u;
        }
    }
    root
}

fn parse_windowed_object(data: &Value) -> QuotaFetchResult {
    let mut result = QuotaFetchResult::default();
    let windows: [(&[&str], &str); 3] = [
        (
            &["rolling", "rollingUsage", "fiveHour", "five_hour", "5h", "rolling5h", "rolling_5h", "hour5", "short_term"],
            "5小时",
        ),
        (&["weekly", "weeklyUsage", "week", "7d", "rolling_weekly"], "本周"),
        (&["monthly", "monthlyUsage", "month", "30d", "billing_cycle"], "本月"),
    ];
    for (keys, label) in windows.iter() {
        for key in keys.iter() {
            if let Some(w) = data.get(*key) {
                if w.is_object() {
                    if let Some(percent) = remaining_percent_from_window_obj(w) {
                        result
                            .windows
                            .push(QuotaWindow::new(*label, percent, reset_text_from_window_obj(w, data)));
                        if let Some(status) = w.get("status").and_then(|s| s.as_str()) {
                            let status = status.trim();
                            if !status.is_empty() && !status.eq_ignore_ascii_case("ok") {
                                result
                                    .metrics
                                    .push(QuotaMetric::text(format!("{}状态", label), status));
                            }
                        }
                        break;
                    }
                }
            }
        }
    }

    if result.windows.is_empty() {
        for array_key in ["limits", "windows", "quotas", "items"] {
            if let Some(arr) = data.get(array_key).and_then(|a| a.as_array()) {
                for item in arr {
                    let raw = item
                        .get("window")
                        .and_then(|v| v.as_str())
                        .or_else(|| item.get("period").and_then(|v| v.as_str()))
                        .or_else(|| item.get("name").and_then(|v| v.as_str()))
                        .or_else(|| item.get("type").and_then(|v| v.as_str()))
                        .unwrap_or("额度");
                    if let Some(percent) = remaining_percent_from_window_obj(item) {
                        result
                            .windows
                            .push(QuotaWindow::new(raw, percent, reset_text_from_window_obj(item, data)));
                    }
                }
                if !result.windows.is_empty() {
                    break;
                }
            }
        }
    }

    if result.windows.is_empty() {
        if let Some(percent) = remaining_percent_from_window_obj(data) {
            result.windows.push(QuotaWindow::new(
                "当前额度",
                percent,
                reset_text_from_window_obj(data, data),
            ));
        }
    }

    result.ok = !result.windows.is_empty();
    result
}

pub fn parse_generic_quota_response(body: &str) -> QuotaFetchResult {
    let root: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => return QuotaFetchResult::failure("响应不是有效 JSON"),
    };
    if !root.is_object() {
        return QuotaFetchResult::failure("响应不是有效 JSON");
    }
    let data = quota_data_object(&root);
    let mut windowed = parse_windowed_object(data);
    if windowed.ok {
        if let Some(first) = windowed.windows.first().cloned() {
            windowed
                .metrics
                .push(QuotaMetric::percent(first.label.clone(), first.remaining_percent));
        }
        return windowed;
    }

    for key in ["balance", "credits", "remaining_credits"] {
        if let Some(v) = data.get(key) {
            if v.is_number() {
                let mut r = QuotaFetchResult::success();
                r.balance_text = format!("${}", num2(v.as_f64().unwrap_or(0.0)));
                r.metrics.push(QuotaMetric::text("余额", r.balance_text.clone()));
                return r;
            }
        }
    }

    if data.get("hard_limit_usd").is_some() || data.get("soft_limit_usd").is_some() {
        let hard = data.get("hard_limit_usd").and_then(js_num).unwrap_or(0.0);
        let soft = data.get("soft_limit_usd").and_then(js_num).unwrap_or(0.0);
        let unlimited = hard >= 10_000_000.0;
        let mut r = QuotaFetchResult::success();
        r.balance_text = if unlimited {
            "不限额度".to_string()
        } else {
            format!("${}", num2(hard))
        };
        r.metrics
            .push(QuotaMetric::text("硬性上限", r.balance_text.clone()));
        if soft > 0.0 && !unlimited {
            r.metrics
                .push(QuotaMetric::text("软性上限", format!("${}", num2(soft))));
        }
        if let Some(access_until) = data.get("access_until").and_then(js_num) {
            let n = access_until as i64;
            if n > 0 {
                let ms = epoch_to_ms(n);
                if let Some(dt) = Local.timestamp_millis_opt(ms).single() {
                    r.metrics
                        .push(QuotaMetric::text("有效期至", dt.format("%Y-%m-%d %H:%M").to_string()));
                }
            }
        }
        return r;
    }

    if let Some(total_usage) = data.get("total_usage").and_then(js_num) {
        let used = total_usage / 100.0;
        let mut r = QuotaFetchResult::success();
        r.balance_text = format!("已用 ${}", num2(used));
        r.metrics
            .push(QuotaMetric::text("累计已用", format!("${}", num2(used))));
        return r;
    }

    QuotaFetchResult::failure("未识别的额度响应结构")
}

fn default_window_card_metrics(a: &SubscriptionAccount) -> Vec<QuotaMetric> {
    match find_primary_window(a) {
        Some(w) => vec![QuotaMetric::percent(w.label.clone(), w.remaining_percent)],
        None => vec![],
    }
}

fn default_balance_card_metrics(a: &SubscriptionAccount) -> Vec<QuotaMetric> {
    let bal = a.balance_text.trim();
    if bal.is_empty() {
        return vec![];
    }
    if bal == "不限额度" || bal.starts_with("已用") || bal.starts_with("Key ") {
        return vec![QuotaMetric::text("", bal)];
    }
    vec![QuotaMetric::text("可用余额", bal)]
}

fn find_primary_window(a: &SubscriptionAccount) -> Option<&QuotaWindow> {
    if a.windows.is_empty() {
        return None;
    }
    a.windows
        .iter()
        .find(|w| w.label.contains('5'))
        .or_else(|| a.windows.first())
}

fn find_metric<'a>(a: &'a SubscriptionAccount, label: &str) -> Option<&'a QuotaMetric> {
    a.metrics
        .iter()
        .find(|m| m.label == label && !m.value.trim().is_empty())
}

fn compact_metric_value(value: &str) -> String {
    if let Some(idx) = value.find(" (余 ") {
        if idx > 0 {
            return value[..idx].trim().to_string();
        }
    }
    value.trim().to_string()
}

// ---------- descriptor catalog ----------

pub fn builtin_providers() -> Vec<Provider> {
    let mut out = vec![];

    out.push(Provider {
        kind: ProviderKind::OpenCode,
        desc: ProviderDescriptor {
            id: "opencode".into(),
            display_name: "OpenCode".into(),
            icon_glyph: "▣".into(),
            supported_protocols: vec!["OpenAI".into(), "Anthropic".into()],
            quota_mode: "window".into(),
            default_endpoint: "https://opencode.ai/zen/go/v1".into(),
            default_models: vec![
                ModelSpec::new("deepseek-chat", 128, 8, &["text"], &[]),
                ModelSpec::new("glm-4.7", 200, 16, &["text", "image", "pdf"], &["low", "medium", "high"]),
                ModelSpec::new("claude-sonnet-4", 200, 16, &["text", "image", "pdf"], &["low", "medium", "high"]),
            ],
            remote_catalog: [
                "deepseek-chat", "deepseek-reasoner", "glm-4.7", "glm-4.7-flash", "claude-sonnet-4",
                "claude-opus-4", "qwen3-coder-480b", "kimi-k2-thinking", "gpt-5-codex", "gemini-2.5-pro",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        },
    });

    out.push(Provider {
        kind: ProviderKind::DeepSeek,
        desc: ProviderDescriptor {
            id: "deepseek".into(),
            display_name: "DeepSeek".into(),
            icon_glyph: "◈".into(),
            supported_protocols: vec!["OpenAI".into(), "Anthropic".into()],
            quota_mode: "balance".into(),
            default_endpoint: "https://api.deepseek.com/v1".into(),
            default_models: vec![
                ModelSpec::new("deepseek-chat", 128, 8, &["text"], &[]),
                ModelSpec::new("deepseek-reasoner", 128, 16, &["text"], &["medium", "high"]),
            ],
            remote_catalog: vec!["deepseek-chat".into(), "deepseek-reasoner".into()],
        },
    });

    out.push(Provider {
        kind: ProviderKind::StepFun,
        desc: ProviderDescriptor {
            id: "stepfun".into(),
            display_name: "StepFun 阶跃星辰".into(),
            icon_glyph: "▤".into(),
            supported_protocols: vec!["OpenAI".into()],
            quota_mode: "window".into(),
            default_endpoint: "https://api.stepfun.com/v1".into(),
            default_models: vec![
                ModelSpec::new("step-2-16k", 16, 4, &["text"], &[]),
                ModelSpec::new("step-1o-turbo-vision", 32, 8, &["text", "image"], &[]),
            ],
            remote_catalog: ["step-2-16k", "step-2-mini", "step-1o-turbo-vision", "step-r1-v-mini"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        },
    });

    out.push(Provider {
        kind: ProviderKind::Command,
        desc: ProviderDescriptor {
            id: "command".into(),
            display_name: "Command Code".into(),
            icon_glyph: "⌘".into(),
            supported_protocols: vec!["OpenAI".into(), "Anthropic".into()],
            quota_mode: "window".into(),
            default_endpoint: "https://api.commandcode.ai/provider/v1".into(),
            default_models: vec![
                ModelSpec::new(
                    "gpt-5-codex", 200, 32, &["text", "image"],
                    &["low", "medium", "high", "xhigh"],
                ),
                ModelSpec::new("gpt-4.1", 128, 16, &["text", "image"], &[]),
            ],
            remote_catalog: ["gpt-5-codex", "gpt-4.1", "gpt-4.1-mini", "o4-mini", "o3-pro"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        },
    });

    out.push(Provider {
        kind: ProviderKind::Grok,
        desc: ProviderDescriptor {
            id: "grok".into(),
            display_name: "Grok (xAI)".into(),
            icon_glyph: "⚡".into(),
            supported_protocols: vec!["OpenAI".into()],
            quota_mode: "balance".into(),
            default_endpoint: "https://api.x.ai/v1".into(),
            default_models: vec![
                ModelSpec::new("grok-3", 131, 16, &["text", "image"], &["low", "high"]),
                ModelSpec::new("grok-3-mini", 131, 16, &["text"], &["low", "high"]),
            ],
            remote_catalog: ["grok-3", "grok-3-fast", "grok-3-mini", "grok-2-vision-1212"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        },
    });

    out.push(Provider {
        kind: ProviderKind::Glm,
        desc: ProviderDescriptor {
            id: "glm".into(),
            display_name: "GLM 智谱".into(),
            icon_glyph: "Z".into(),
            supported_protocols: vec!["Anthropic".into(), "OpenAI".into()],
            quota_mode: "window".into(),
            default_endpoint: "https://open.bigmodel.cn/api/paas/v4".into(),
            default_models: vec![
                ModelSpec::new("glm-4.7", 200, 16, &["text", "image", "pdf"], &["low", "medium", "high"]),
                ModelSpec::new("glm-4-plus", 128, 8, &["text", "image"], &[]),
            ],
            remote_catalog: ["glm-4.7", "glm-4-plus", "glm-4-air", "glm-4-flash"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        },
    });

    out.push(Provider {
        kind: ProviderKind::MiniMax,
        desc: ProviderDescriptor {
            id: "minimax".into(),
            display_name: "MiniMax".into(),
            icon_glyph: "⫼".into(),
            supported_protocols: vec!["OpenAI".into(), "Anthropic".into()],
            quota_mode: "window".into(),
            default_endpoint: "https://api.minimaxi.com/v1".into(),
            default_models: vec![
                ModelSpec::new("MiniMax-M2.5", 200, 16, &["text", "image"], &["low", "high"]),
                ModelSpec::new("MiniMax-M2.1", 200, 8, &["text"], &[]),
            ],
            remote_catalog: ["MiniMax-M2.5", "MiniMax-M2.1", "MiniMax-Text-01"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
        },
    });

    out.push(Provider {
        kind: ProviderKind::Mimo,
        desc: ProviderDescriptor {
            id: "mimo".into(),
            display_name: "小米 MiMo".into(),
            icon_glyph: "∞".into(),
            supported_protocols: vec!["OpenAI".into()],
            quota_mode: "window".into(),
            default_endpoint: "https://api.xiaomimimo.com/v1".into(),
            default_models: vec![
                ModelSpec::new("mimo-v2-flash", 128, 8, &["text"], &[]),
                ModelSpec::new("mimo-pro", 128, 16, &["text", "image"], &["low", "high"]),
            ],
            remote_catalog: vec!["mimo-v2-flash".into(), "mimo-pro".into()],
        },
    });

    out.push(Provider {
        kind: ProviderKind::Custom,
        desc: ProviderDescriptor {
            id: "custom".into(),
            display_name: "自定义 Provider".into(),
            icon_glyph: "⚙".into(),
            supported_protocols: vec!["OpenAI Chat".into(), "OpenAI Responses".into(), "Anthropic".into()],
            quota_mode: "none".into(),
            default_endpoint: String::new(),
            default_models: vec![],
            remote_catalog: vec![],
        },
    });

    out
}

// ---------- external JSON provider plugins ----------

/// Load user plugins from ~/.ai-sub-switch/plugins/providers/*.json.
/// Mirrors the reference's PluginRegistry::loadExternalJsonProviders.
fn external_providers() -> Vec<Provider> {
    let dir = crate::paths::providers_plugin_dir();
    let entries = match std::fs::read_dir(&dir) {
        Ok(e) => e,
        Err(_) => return vec![],
    };
    let mut out = vec![];
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                crate::logger::warn("aisub.plugin", &format!("无法读取外部 Provider {}: {}", path.display(), e));
                continue;
            }
        };
        let obj: Value = match serde_json::from_str(&text) {
            Ok(v @ Value::Object(_)) => v,
            _ => {
                crate::logger::warn("aisub.plugin", &format!("外部 Provider JSON 无效: {}", path.display()));
                continue;
            }
        };
        let id = obj.get("id").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        let name = obj.get("displayName").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
        if id.is_empty() || name.is_empty() {
            crate::logger::warn("aisub.plugin", &format!("外部 Provider 缺少 id/displayName: {}", path.display()));
            continue;
        }
        let mut protocols: Vec<String> = obj
            .get("protocols")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();
        if protocols.is_empty() {
            protocols.push("OpenAI".into());
        }
        let remote_catalog: Vec<String> = obj
            .get("models")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default();
        let default_models = remote_catalog
            .iter()
            .map(|m| ModelSpec::new(m, 128, 16, &["text"], &[]))
            .collect();
        let quota_mode = match obj.get("quotaMode").and_then(|v| v.as_str()).unwrap_or("balance") {
            "window" => "window",
            "none" => "none",
            _ => "balance",
        };
        out.push(Provider {
            kind: ProviderKind::Generic,
            desc: ProviderDescriptor {
                id,
                display_name: name,
                icon_glyph: obj.get("iconGlyph").and_then(|v| v.as_str()).unwrap_or("◈").to_string(),
                supported_protocols: protocols,
                quota_mode: quota_mode.to_string(),
                default_endpoint: obj.get("defaultEndpoint").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                default_models,
                remote_catalog,
            },
        });
    }
    for p in &out {
        crate::logger::info("aisub.plugin", &format!("已加载外部 Provider: {}", p.desc.id));
    }
    out
}

/// Built-ins plus user-supplied JSON plugins (plugins cannot shadow a built-in id).
/// External plugins are read once per process, as in the reference app.
pub fn all_providers() -> Vec<Provider> {
    static ALL: std::sync::OnceLock<Vec<Provider>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| {
        let mut out = builtin_providers();
        for p in external_providers() {
            if !out.iter().any(|b| b.desc.id == p.desc.id) {
                out.push(p);
            }
        }
        out
    })
    .clone()
}

// ---------- upstream request building (gateway) ----------

fn join_endpoint_path(endpoint: &str, path: &str) -> String {
    let mut ep = endpoint.trim_end_matches('/').to_string();
    let mut p = path.to_string();
    if p.starts_with("/v1") && ep.ends_with("/v1") {
        p = p[3..].to_string();
    }
    format!("{}{}", ep, p)
}

impl Provider {
    pub fn upstream_protocol(&self, a: &SubscriptionAccount, incoming: ApiProtocol, model_id: &str) -> ApiProtocol {
        match self.kind {
            ProviderKind::Grok | ProviderKind::Mimo | ProviderKind::StepFun => ApiProtocol::OpenAi,
            ProviderKind::Command => {
                if incoming == ApiProtocol::Anthropic && !model_id.to_lowercase().starts_with("claude") {
                    ApiProtocol::OpenAi
                } else if incoming == ApiProtocol::OpenAi
                    && a.endpoint.to_lowercase().contains("anthropic")
                {
                    ApiProtocol::Anthropic
                } else {
                    incoming
                }
            }
            ProviderKind::Custom => {
                if incoming == ApiProtocol::Anthropic && !a.endpoint.to_lowercase().contains("anthropic") {
                    ApiProtocol::OpenAi
                } else if incoming == ApiProtocol::OpenAi
                    && a.endpoint.to_lowercase().contains("anthropic")
                {
                    ApiProtocol::Anthropic
                } else {
                    incoming
                }
            }
            _ => {
                if incoming == ApiProtocol::OpenAi && a.endpoint.to_lowercase().contains("anthropic") {
                    ApiProtocol::Anthropic
                } else {
                    incoming
                }
            }
        }
    }

    pub fn build_upstream_request(
        &self,
        a: &SubscriptionAccount,
        client_headers: &[(String, String)],
        session_id: &str,
        upstream_path: &str,
        body: &[u8],
        upstream: ApiProtocol,
    ) -> UpstreamRequest {
        let mut req = UpstreamRequest {
            url: join_endpoint_path(&a.endpoint, upstream_path),
            post: !body.is_empty(),
            headers: vec![
                ("Content-Type".into(), "application/json".into()),
                ("Accept".into(), "application/json".into()),
            ],
            body: body.to_vec(),
        };

        let forwarded = [
            ("accept", "Accept"),
            ("anthropic-beta", "anthropic-beta"),
            ("anthropic-dangerous-direct-browser-access", "anthropic-dangerous-direct-browser-access"),
            ("anthropic-version", "anthropic-version"),
            ("user-agent", "User-Agent"),
            ("x-app", "x-app"),
        ];
        for (from, to) in forwarded {
            if let Some((_, v)) = client_headers.iter().find(|(k, _)| k == from) {
                if !v.is_empty() {
                    req.headers.push((to.to_string(), v.clone()));
                }
            }
        }

        let has_header = |headers: &Vec<(String, String)>, name: &str| headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name));

        if !a.api_key.is_empty() {
            if upstream == ApiProtocol::Anthropic {
                req.headers.push(("x-api-key".into(), a.api_key.clone()));
                req.headers.push(("Authorization".into(), format!("Bearer {}", strip_bearer(&a.api_key))));
                if !has_header(&req.headers, "anthropic-version") {
                    req.headers.push(("anthropic-version".into(), "2023-06-01".into()));
                }
            } else {
                req.headers.push(("Authorization".into(), format!("Bearer {}", strip_bearer(&a.api_key))));
            }
        }

        if self.kind == ProviderKind::OpenCode {
            let session = if session_id.trim().is_empty() {
                format!("ses_{}", uuid::Uuid::new_v4().simple().to_string()[..20].to_string())
            } else {
                session_id.trim().to_string()
            };
            req.headers.push(("x-opencode-session".into(), session));
            req.headers.push((
                "x-opencode-request".into(),
                format!("req_{}", &uuid::Uuid::new_v4().simple().to_string()[..20]),
            ));
            req.headers.push(("x-opencode-client".into(), "cli".into()));
            req.headers.push(("x-opencode-project".into(), "default".into()));
            if !has_header(&req.headers, "User-Agent") {
                req.headers.push(("User-Agent".into(), "opencode/1.2.0".into()));
            }
        }
        if !has_header(&req.headers, "User-Agent") {
            req.headers.push(("User-Agent".into(), "ai-sub-switch/1.0".into()));
        }
        req
    }
}
