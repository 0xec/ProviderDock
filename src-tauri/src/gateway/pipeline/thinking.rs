//! 思考档位映射的运行时改写：从入站请求识别 harness 档位，查找该绑定的映射，
//! 按就近原则落到模型实际声明的档位，再分别改写跨协议 canonical 与同协议透传体。
//!
//! 职责分层：
//! - 识别/查找：本模块负责；
//! - 协议编码：跨协议交给上游 codec，同协议走 `apply_passthrough_thinking_override`；
//! - Anthropic 强约束：强制工具调用、max_tokens、采样参数统一在本模块处理。

use crate::agents::config_io::nearest_reasoning_level;
use crate::agents::{Agent, IncomingThinking, ThinkingForwardMode};
use crate::gateway::router::RouteResolution;
use crate::model::WireProtocol;
use crate::protocol::ir::{CanonicalRequest, ReasoningConfig};
use serde_json::{json, Value};

/// 为一次请求解析最终应使用的模型思考档位。
///
/// 返回 `None` 表示无需改写（未配置映射、未命中档位、模型无档位等，保持原始请求）。
/// 返回 `Some("none")` 表示显式关闭，Some(其它) 表示模型原生档位名。
pub(super) fn resolve_mapped_option(
    req: &Value,
    protocol: WireProtocol,
    agent: &dyn Agent,
    route: &RouteResolution,
) -> Option<String> {
    // 仅代理模式的流量会进入网关；后台探针保持轻量，不注入高预算思考。
    if route.probe_redirected {
        return None;
    }
    let mappings = route.thinking_mappings.as_ref()?;
    let sub = route.sub.as_ref()?;
    let binding_key = format!("{}::{}", sub.id, route.model_id);
    let tier_map = mappings.get(&binding_key)?;

    let incoming = agent.incoming_tier_of(req, protocol);
    let (tier_id, explicit_off) = match incoming {
        IncomingThinking::Tier(t) => (t, false),
        IncomingThinking::ExplicitOff => (String::from("off"), true),
        IncomingThinking::Absent => (String::from("off"), false),
    };
    let mapped = tier_map.get(&tier_id)?;

    // Absent + off→none：保持请求原样，避免无故修改普通请求。
    // ExplicitOff + off→none：仍返回 Some("none")，让协议层执行显式关闭。
    if tier_id == "off" && mapped == "none" && !explicit_off {
        return None;
    }
    if mapped != "none"
        && !route
            .model_spec
            .reasoning_levels
            .iter()
            .any(|l| l == mapped)
    {
        // 配置漂移：映射目标已被模型移除，按就近原则落到模型现存档位。
        return nearest_reasoning_level(mapped, &route.model_spec.reasoning_levels)
            .map(str::to_string);
    }
    crate::logger::info(
        "providerdock.gateway",
        &format!(
            "思考档位映射: agent={} binding={} tier={}->{}",
            route.agent_id, binding_key, tier_id, mapped
        ),
    );
    Some(mapped.clone())
}

/// 跨协议路径：把映射结果写入 canonical IR，清空旧 budget，由目标 codec 按目标 effort 重算。
pub(super) fn apply_to_canonical(canonical: &mut CanonicalRequest, mapped_option_id: &str) {
    let reasoning = if mapped_option_id == "none" {
        ReasoningConfig {
            effort: Some("none".into()),
            budget_tokens: None,
        }
    } else {
        ReasoningConfig {
            effort: Some(mapped_option_id.to_string()),
            budget_tokens: None,
        }
    };
    canonical.reasoning = Some(reasoning);
}

/// 同协议透传路径：按上游线协议把映射结果写入原始 JSON 体。
/// 返回是否实际修改了请求体（供上层决定是否需要重新序列化）。
pub(super) fn apply_passthrough_thinking_override(
    out_body: &mut Value,
    upstream_protocol: WireProtocol,
    mapped_option_id: &str,
) -> bool {
    let Some(obj) = out_body.as_object_mut() else {
        return false;
    };
    match upstream_protocol {
        WireProtocol::OpenAiChat => {
            if mapped_option_id == "none" {
                let changed = obj.remove("reasoning_effort").is_some();
                return changed;
            }
            let changed =
                obj.get("reasoning_effort").and_then(|v| v.as_str()) != Some(mapped_option_id);
            obj.insert("reasoning_effort".into(), json!(mapped_option_id));
            changed
        }
        WireProtocol::OpenAiResponses => {
            if mapped_option_id == "none" {
                let changed = match obj.get_mut("reasoning").and_then(|r| r.as_object_mut()) {
                    Some(r) => {
                        let removed = r.remove("effort").is_some();
                        if r.is_empty() {
                            obj.remove("reasoning");
                        }
                        removed
                    }
                    None => false,
                };
                return changed;
            }
            let changed = obj
                .get("reasoning")
                .and_then(|r| r.get("effort"))
                .and_then(|v| v.as_str())
                != Some(mapped_option_id);
            if !obj.get("reasoning").map(Value::is_object).unwrap_or(false) {
                obj.insert("reasoning".into(), json!({}));
            }
            if let Some(r) = obj.get_mut("reasoning").and_then(|r| r.as_object_mut()) {
                r.insert("effort".into(), json!(mapped_option_id));
            }
            changed
        }
        WireProtocol::Anthropic => {
            // 强制工具调用与 thinking 互斥（Anthropic 400 防护）。
            let forced_tool = obj
                .get("tool_choice")
                .and_then(|t| t.get("type"))
                .and_then(|v| v.as_str())
                .is_some_and(|t| t == "any" || t == "tool");
            if forced_tool && mapped_option_id != "none" {
                crate::logger::warn(
                    "providerdock.gateway",
                    "Thinking mapping skipped: Anthropic forbids forced tool_choice with thinking",
                );
                return false;
            }
            if mapped_option_id == "none" {
                // 先改 output_config，再移 thinking；避免短路求值留下 effort。
                let output_changed = obj
                    .get_mut("output_config")
                    .and_then(|o| o.as_object_mut())
                    .map(|o| o.remove("effort").is_some())
                    .unwrap_or(false);
                let thinking_changed = obj.remove("thinking").is_some();
                return output_changed || thinking_changed;
            }
            let budget = reasoning_budget(mapped_option_id).unwrap_or(8192).max(1024);
            // Anthropic 启用 thinking 时 max_tokens 必须大于 budget；采样参数不能是非 1 值。
            let current = obj.get("max_tokens").and_then(|v| v.as_i64()).unwrap_or(0);
            if current <= budget {
                obj.insert("max_tokens".into(), json!(budget + 4096));
            }
            obj.remove("temperature");
            obj.remove("top_p");
            obj.insert(
                "thinking".into(),
                json!({"type": "enabled", "budget_tokens": budget}),
            );
            if let Some(output_config) =
                obj.get_mut("output_config").and_then(|o| o.as_object_mut())
            {
                output_config.remove("effort");
            }
            true
        }
    }
}

/// 与 `protocol/anthropic/request.rs` 编码表同尺的档位→预算映射。
fn reasoning_budget(effort: &str) -> Option<i64> {
    match effort {
        "minimal" => Some(1024),
        "low" => Some(2048),
        "medium" => Some(8192),
        "high" => Some(16384),
        "xhigh" => Some(24576),
        "max" => Some(32768),
        _ => None,
    }
}

/// 转发模式门控：别名继承派只在存在显式映射时改写；无思考支持的 harness 不干预。
pub(super) fn mode_allows_rewrite(mode: ThinkingForwardMode) -> bool {
    matches!(
        mode,
        ThinkingForwardMode::CanonicalPassthrough
            | ThinkingForwardMode::PrivateSchema
            | ThinkingForwardMode::AliasInherited
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_chat_and_responses_rewrite() {
        let mut body = json!({"model": "m", "reasoning_effort": "low"});
        assert!(apply_passthrough_thinking_override(
            &mut body,
            WireProtocol::OpenAiChat,
            "high"
        ));
        assert_eq!(body["reasoning_effort"], "high");
        assert!(apply_passthrough_thinking_override(
            &mut body,
            WireProtocol::OpenAiChat,
            "none"
        ));
        assert!(body.get("reasoning_effort").is_none());

        let mut body = json!({"reasoning": {"effort": "low", "summary": "auto"}});
        assert!(apply_passthrough_thinking_override(
            &mut body,
            WireProtocol::OpenAiResponses,
            "max"
        ));
        assert_eq!(
            body["reasoning"],
            json!({"effort": "max", "summary": "auto"})
        );
    }

    #[test]
    fn anthropic_rewrite_enforces_400_guards() {
        let mut body = json!({
            "max_tokens": 1024,
            "temperature": 0.7,
            "top_p": 0.9,
            "thinking": {"type": "disabled"},
        });
        assert!(apply_passthrough_thinking_override(
            &mut body,
            WireProtocol::Anthropic,
            "high"
        ));
        assert_eq!(body["thinking"]["budget_tokens"], 16384);
        assert_eq!(body["max_tokens"], 20480);
        assert!(body.get("temperature").is_none());
        assert!(body.get("top_p").is_none());

        let mut forced = json!({"tool_choice": {"type": "any"}, "thinking": {"type": "disabled"}});
        assert!(!apply_passthrough_thinking_override(
            &mut forced,
            WireProtocol::Anthropic,
            "high"
        ));
        assert_eq!(forced["thinking"]["type"], "disabled");
    }

    #[test]
    fn nearest_level_is_conservative_and_deterministic() {
        let levels: Vec<String> = ["none", "low", "high", "max"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(nearest_reasoning_level("xhigh", &levels), Some("max")); // 等距取更高，避免 Extra 被降级到 High
        assert_eq!(nearest_reasoning_level("medium", &levels), Some("high")); // 距离更近，取 High
        assert_eq!(nearest_reasoning_level("low", &levels), Some("low"));
        assert_eq!(nearest_reasoning_level("minimal", &levels), Some("low"));
        assert_eq!(
            nearest_reasoning_level("high", &["none".to_string()]),
            Some("none")
        );
        assert_eq!(nearest_reasoning_level("high", &[]), None);
    }
}
