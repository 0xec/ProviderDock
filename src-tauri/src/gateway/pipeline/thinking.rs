//! 思考档位自动映射的运行时改写：从入站请求识别 harness 档位，按用户选择的缺失方向
//!（向高一档 / 向低一档）落到模型实际声明的档位，再分别改写跨协议 canonical 与同协议透传体。
//!
//! 职责分层：
//! - 识别/自动解析：本模块负责；
//! - 协议编码：跨协议交给上游 codec，同协议走 `apply_passthrough_thinking_override`；
//! - Anthropic 强约束：强制工具调用、max_tokens、采样参数统一在本模块处理。

use crate::agents::config_io::resolve_reasoning_level;
use crate::agents::{Agent, IncomingThinking, ThinkingForwardMode};
use crate::gateway::router::RouteResolution;
use crate::model::WireProtocol;
use crate::protocol::ir::{CanonicalRequest, ReasoningConfig};
use serde_json::{json, Value};

/// 自动映射解析结果。
pub(super) struct ResolvedThinking {
    pub mapped: String,
    pub fell_back: bool,
}

/// 为一次请求解析最终应使用的模型思考档位。
///
/// 返回 `None` 表示无需改写（后台探针、入站未带思考参数、模型未声明思考档位或无法识别）。
pub(super) fn resolve_mapped_option(
    req: &Value,
    protocol: WireProtocol,
    agent: &dyn Agent,
    route: &RouteResolution,
) -> Option<ResolvedThinking> {
    // 仅代理模式的流量会进入网关；后台探针保持轻量，不注入高预算思考。
    if route.probe_redirected {
        return None;
    }
    if route.model_spec.reasoning_levels.is_empty() {
        return None;
    }

    let incoming = match agent.incoming_tier_of(req, protocol) {
        IncomingThinking::Tier(t) => {
            if t.eq_ignore_ascii_case("off") {
                String::from("none")
            } else {
                t
            }
        }
        IncomingThinking::ExplicitOff => String::from("none"),
        // 入站请求未携带任何思考字段时，保持请求原样，不凭空注入思考参数。
        IncomingThinking::Absent => return None,
    };
    let mapped = resolve_reasoning_level(
        &incoming,
        &route.model_spec.reasoning_levels,
        route.thinking_fallback_direction,
    )?;
    let fell_back = mapped != incoming;
    if fell_back {
        crate::logger::info(
            "providerdock.gateway",
            &format!(
                "思考档位自动映射: agent={} model={} {}->{} (dir={})",
                route.agent_id,
                route.model_id,
                incoming,
                mapped,
                route.thinking_fallback_direction.as_str()
            ),
        );
    }
    Some(ResolvedThinking {
        mapped: mapped.to_string(),
        fell_back,
    })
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
                let mut changed = obj.remove("reasoning_effort").is_some();
                changed |= obj.remove("enable_thinking").is_some();
                changed |= obj.remove("thinking").is_some();
                let remove_reasoning = match obj.get_mut("reasoning").and_then(|r| r.as_object_mut())
                {
                    Some(r) => {
                        changed |= r.remove("effort").is_some();
                        r.is_empty()
                    }
                    None => false,
                };
                if remove_reasoning {
                    obj.remove("reasoning");
                }
                let remove_kwargs = match obj
                    .get_mut("chat_template_kwargs")
                    .and_then(|k| k.as_object_mut())
                {
                    Some(k) => {
                        changed |= k.remove("reasoning_effort").is_some();
                        changed |= k.remove("enable_thinking").is_some();
                        k.is_empty()
                    }
                    None => false,
                };
                if remove_kwargs {
                    obj.remove("chat_template_kwargs");
                }
                return changed;
            }
            let mut changed =
                obj.get("reasoning_effort").and_then(|v| v.as_str()) != Some(mapped_option_id);
            obj.insert("reasoning_effort".into(), json!(mapped_option_id));
            if obj.get("enable_thinking").and_then(|v| v.as_bool()) == Some(false) {
                changed |= obj.remove("enable_thinking").is_some();
            }
            changed |= obj.remove("thinking").is_some();
            let remove_reasoning = match obj.get_mut("reasoning").and_then(|r| r.as_object_mut()) {
                Some(r) => {
                    changed |= r.remove("effort").is_some();
                    r.is_empty()
                }
                None => false,
            };
            if remove_reasoning {
                obj.remove("reasoning");
            }
            let remove_kwargs = match obj
                .get_mut("chat_template_kwargs")
                .and_then(|k| k.as_object_mut())
            {
                Some(k) => {
                    changed |= k.remove("reasoning_effort").is_some();
                    if k.get("enable_thinking").and_then(|v| v.as_bool()) == Some(false) {
                        changed |= k.remove("enable_thinking").is_some();
                    }
                    k.is_empty()
                }
                None => false,
            };
            if remove_kwargs {
                obj.remove("chat_template_kwargs");
            }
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
                let mut remove_output_config = false;
                let output_changed = obj
                    .get_mut("output_config")
                    .and_then(|o| o.as_object_mut())
                    .map(|o| {
                        let removed = o.remove("effort").is_some();
                        remove_output_config = o.is_empty();
                        removed
                    })
                    .unwrap_or(false);
                if remove_output_config {
                    obj.remove("output_config");
                }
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
            obj.remove("top_k");
            obj.insert(
                "thinking".into(),
                json!({"type": "enabled", "budget_tokens": budget}),
            );
            let mut remove_output_config = false;
            if let Some(output_config) =
                obj.get_mut("output_config").and_then(|o| o.as_object_mut())
            {
                output_config.remove("effort");
                remove_output_config = output_config.is_empty();
            }
            if remove_output_config {
                obj.remove("output_config");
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

        let mut dialect = json!({
            "model": "m",
            "enable_thinking": true,
            "chat_template_kwargs": {"enable_thinking": true, "reasoning_effort": "xhigh"}
        });
        assert!(apply_passthrough_thinking_override(
            &mut dialect,
            WireProtocol::OpenAiChat,
            "none"
        ));
        assert!(dialect.get("enable_thinking").is_none());
        assert!(dialect.get("chat_template_kwargs").is_none());

        let mut dialect_up = json!({
            "model": "m",
            "enable_thinking": false,
            "chat_template_kwargs": {"reasoning_effort": "low", "enable_thinking": false}
        });
        assert!(apply_passthrough_thinking_override(
            &mut dialect_up,
            WireProtocol::OpenAiChat,
            "high"
        ));
        assert_eq!(dialect_up["reasoning_effort"], "high");
        assert!(dialect_up.get("enable_thinking").is_none());
        assert!(dialect_up.get("chat_template_kwargs").is_none());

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
    fn resolve_level_respects_direction_and_clamps() {
        use crate::model::ThinkingFallbackDirection;
        let levels: Vec<String> = ["none", "low", "high", "max"]
            .iter()
            .map(|s| s.to_string())
            .collect();

        // 精确命中不受方向影响
        assert_eq!(
            resolve_reasoning_level("low", &levels, ThinkingFallbackDirection::Up),
            Some("low")
        );
        assert_eq!(
            resolve_reasoning_level("high", &levels, ThinkingFallbackDirection::Down),
            Some("high")
        );
        assert_eq!(
            resolve_reasoning_level("off", &levels, ThinkingFallbackDirection::Up),
            Some("none")
        );

        // 缺失时向高一档映射
        assert_eq!(
            resolve_reasoning_level("minimal", &levels, ThinkingFallbackDirection::Up),
            Some("low")
        );
        assert_eq!(
            resolve_reasoning_level("medium", &levels, ThinkingFallbackDirection::Up),
            Some("high")
        );
        assert_eq!(
            resolve_reasoning_level("xhigh", &levels, ThinkingFallbackDirection::Up),
            Some("max")
        );

        // 缺失时向低一档映射
        assert_eq!(
            resolve_reasoning_level("minimal", &levels, ThinkingFallbackDirection::Down),
            Some("none")
        );
        assert_eq!(
            resolve_reasoning_level("medium", &levels, ThinkingFallbackDirection::Down),
            Some("low")
        );
        assert_eq!(
            resolve_reasoning_level("xhigh", &levels, ThinkingFallbackDirection::Down),
            Some("high")
        );

        // 边界钳制：高于最高档 / 低于最低档
        let no_none_no_max: Vec<String> = ["low", "high"].iter().map(|s| s.to_string()).collect();
        assert_eq!(
            resolve_reasoning_level("max", &no_none_no_max, ThinkingFallbackDirection::Up),
            Some("high")
        );
        assert_eq!(
            resolve_reasoning_level("off", &no_none_no_max, ThinkingFallbackDirection::Down),
            Some("low")
        );
        assert_eq!(
            resolve_reasoning_level("off", &no_none_no_max, ThinkingFallbackDirection::Up),
            Some("low")
        );

        // 未知档位与空清单
        assert_eq!(
            resolve_reasoning_level("unknown", &levels, ThinkingFallbackDirection::Up),
            None
        );
        assert_eq!(
            resolve_reasoning_level("high", &[], ThinkingFallbackDirection::Up),
            None
        );
    }

    #[test]
    fn default_incoming_thinking_handles_chat_template_and_enable_thinking() {
        use crate::agents::default_read_incoming_thinking;
        assert_eq!(
            default_read_incoming_thinking(
                &json!({"chat_template_kwargs": {"reasoning_effort": "xhigh"}}),
                WireProtocol::OpenAiChat,
            ),
            IncomingThinking::Tier("xhigh".into())
        );
        assert_eq!(
            default_read_incoming_thinking(
                &json!({"enable_thinking": false}),
                WireProtocol::OpenAiChat,
            ),
            IncomingThinking::ExplicitOff
        );
        assert_eq!(
            default_read_incoming_thinking(
                &json!({"chat_template_kwargs": {"enable_thinking": false}}),
                WireProtocol::OpenAiChat,
            ),
            IncomingThinking::ExplicitOff
        );
    }
}
