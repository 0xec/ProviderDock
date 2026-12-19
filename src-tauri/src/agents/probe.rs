use crate::model::WireProtocol;
use serde_json::Value;

/// 探针请求的 body 大小上限（字节）。
///
/// 后台探针（标题生成、内部评审等）通常为独立单轮、极小体积的请求；
/// 将上限收紧至 4KB 并配合单轮约束，在拦截轻量后台探针的同时避免误伤
/// 普通纯聊天短对话与多轮续聊。仅对开启 `intercept_background_probes()` 的 Agent 生效。
pub const PROBE_MAX_BODY_BYTES: usize = 4 * 1024;

/// 极小输出预算（2..=5）可用性探针允许的最大用户文本字节数。
pub const HEALTH_PROBE_MAX_USER_TEXT_BYTES: usize = 16;

/// 极小输出预算（2..=5）可用性探针允许的最大 system/instructions 文本字节数。
pub const HEALTH_PROBE_MAX_SYSTEM_BYTES: usize = 512;

/// 后台探针请求的分类结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackgroundProbeKind {
    /// 客户端后台辅助任务（标题生成、摘要、内部评审等），允许网关改道到默认绑定。
    BackgroundTask,
    /// 客户端网关健康检查 / 模型切换可用性校验 / 额度探针，必须保留在目标模型绑定上。
    ModelAvailabilityCheck,
}

/// 仅当 `tools` 或 `functions` 为非空数组时才视为携带工具定义。
///
/// `"tools": []` 或 `"tools": null` 属于未启用工具的空声明，不应绕过探针检查。
pub fn has_non_empty_tools(req_json: &Value) -> bool {
    req_json
        .get("tools")
        .and_then(|v| v.as_array())
        .is_some_and(|a| !a.is_empty())
        || req_json
            .get("functions")
            .and_then(|v| v.as_array())
            .is_some_and(|a| !a.is_empty())
}

/// 判断请求是否满足后台探针候选的基础护栏（无非空工具、小 body、单轮）。
pub fn is_single_turn_candidate(req_json: &Value, body_len: usize) -> bool {
    if !req_json.is_object() {
        return false;
    }
    if has_non_empty_tools(req_json) {
        return false;
    }
    if body_len >= PROBE_MAX_BODY_BYTES {
        return false;
    }
    if req_json
        .get("messages")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| arr.len() > 2)
    {
        return false;
    }
    if req_json
        .get("input")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| arr.len() > 2)
    {
        return false;
    }
    true
}

fn json_positive_whole_int(v: &Value) -> Option<i64> {
    if let Some(n) = v.as_i64() {
        return (n > 0).then_some(n);
    }
    v.as_f64()
        .filter(|f| f.is_finite() && f.fract() == 0.0 && *f >= 1.0 && *f <= i64::MAX as f64)
        .map(|f| f as i64)
}

/// 按对应线协议一致的字段优先级提取显式声明的正整数输出预算。
pub fn explicit_max_output_tokens(req_json: &Value, protocol: WireProtocol) -> Option<i64> {
    let keys: [&str; 3] = match protocol {
        WireProtocol::OpenAiResponses => ["max_output_tokens", "max_completion_tokens", "max_tokens"],
        WireProtocol::OpenAiChat => ["max_completion_tokens", "max_tokens", "max_output_tokens"],
        WireProtocol::Anthropic => ["max_tokens", "max_completion_tokens", "max_output_tokens"],
    };
    for key in keys {
        if let Some(v) = req_json.get(key) {
            if let Some(n) = json_positive_whole_int(v) {
                return Some(n);
            }
        }
    }
    None
}

fn extract_text_only_content(content: &Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    let arr = content.as_array()?;
    let mut out = String::new();
    for part in arr {
        let obj = part.as_object()?;
        if let Some(ty) = obj.get("type").and_then(|v| v.as_str()) {
            if ty != "text" && ty != "input_text" {
                return None;
            }
        }
        let text = obj.get("text").and_then(|v| v.as_str())?;
        out.push_str(text);
    }
    Some(out)
}

fn inspect_message_list(items: &[Value], mut system_bytes: usize) -> Option<(String, usize)> {
    let mut user_text: Option<String> = None;
    let mut seen_system_msg = false;

    for item in items {
        let obj = item.as_object()?;
        match obj.get("role").and_then(|v| v.as_str()) {
            Some("system") | Some("developer") => {
                if seen_system_msg {
                    return None;
                }
                seen_system_msg = true;
                let content = obj.get("content")?;
                let txt = extract_text_only_content(content)?;
                system_bytes = system_bytes.saturating_add(txt.len());
            }
            Some("user") => {
                if user_text.is_some() {
                    return None;
                }
                let content = obj.get("content")?;
                user_text = Some(extract_text_only_content(content)?);
            }
            Some(_) => return None,
            None => {
                // 兼容 OpenAI Responses `input` 数组中无 role 的纯文本块（如 `{"type":"input_text","text":"..."}`），
                // 含非文本块或 tool/function_call 项则返回 None。
                if obj.get("type").and_then(|v| v.as_str()) != Some("input_text")
                    && obj.get("type").and_then(|v| v.as_str()) != Some("text")
                {
                    return None;
                }
                if user_text.is_some() {
                    return None;
                }
                let text = obj.get("text").and_then(|v| v.as_str())?;
                user_text = Some(text.to_string());
            }
        }
    }

    user_text.map(|t| (t, system_bytes))
}

fn inspect_single_user_turn(req_json: &Value) -> Option<(String, usize)> {
    let mut system_bytes: usize = 0;

    if let Some(sys) = req_json.get("system") {
        if !sys.is_null() {
            system_bytes = system_bytes.saturating_add(extract_text_only_content(sys)?.len());
        }
    }
    if let Some(inst) = req_json.get("instructions") {
        if !inst.is_null() {
            system_bytes = system_bytes.saturating_add(inst.as_str()?.len());
        }
    }

    if let Some(messages) = req_json.get("messages").and_then(|v| v.as_array()) {
        return inspect_message_list(messages, system_bytes);
    }

    if let Some(input) = req_json.get("input") {
        if let Some(s) = input.as_str() {
            return Some((s.to_string(), system_bytes));
        }
        if let Some(arr) = input.as_array() {
            return inspect_message_list(arr, system_bytes);
        }
    }

    None
}

/// 通用基类默认的模型可用性 / 健康检查探针判定。
///
/// 满足单轮探针护栏后，在确认仅含纯文本单用户轮次（无 `assistant`/`tool`、无图片/工具内容块）的前提下：
/// - 规则 A：显式输出预算 `== 1`（覆盖 Claude Desktop `"."`、Claude Code CLI `set_model` 校验、
///   OpenAI Chat `max_completion_tokens: 1`、Responses `max_output_tokens: 1`）；
/// - 规则 B：显式输出预算在 `2..=5`、`system/instructions <= 512B` 且用户文本去除空白后非空且 `<= 16B`。
pub fn default_is_model_availability_probe(
    req_json: &Value,
    body_len: usize,
    protocol: WireProtocol,
) -> bool {
    if !is_single_turn_candidate(req_json, body_len) {
        return false;
    }
    let Some(max_out) = explicit_max_output_tokens(req_json, protocol) else {
        return false;
    };
    let Some((user_text, system_bytes)) = inspect_single_user_turn(req_json) else {
        return false;
    };
    if max_out == 1 {
        return true;
    }
    if (2..=5).contains(&max_out) && system_bytes <= HEALTH_PROBE_MAX_SYSTEM_BYTES {
        let trimmed = user_text.trim();
        return !trimmed.is_empty() && trimmed.len() <= HEALTH_PROBE_MAX_USER_TEXT_BYTES;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agents::registry;
    use serde_json::json;

    fn locked_plan(agent_id: &str) -> crate::model::AgentConfigPlan {
        crate::model::AgentConfigPlan {
            agent_id: agent_id.into(),
            enabled: true,
            route_mode: "proxy".into(),
            gateway_port: 18080,
            bindings: vec![],
            default_binding: crate::model::AgentBinding::default(),
            lock_auxiliary_model: true,
            env: Default::default(),
            thinking_fallback_direction: Default::default(),
        }
    }

    fn classify_as_claude_desktop(body: &Value, len: usize, protocol: WireProtocol) -> Option<BackgroundProbeKind> {
        let plan = locked_plan("claude-desktop");
        registry()
            .get("claude-desktop")
            .unwrap()
            .classify_background_probe(body, len, protocol, Some(&plan))
    }

    #[test]
    fn toolless_small_request_is_background_task() {
        let body = json!({
            "model": "hy4-flash",
            "messages": [{"role": "user", "content": "generate a title"}],
            "stream": true
        });
        assert_eq!(
            classify_as_claude_desktop(&body, 256, WireProtocol::OpenAiChat),
            Some(BackgroundProbeKind::BackgroundTask)
        );
    }

    #[test]
    fn request_with_non_empty_tools_is_not_probe() {
        let body = json!({
            "model": "qwen-next",
            "messages": [{"role": "user", "content": "hi"}],
            "tools": [{"type": "function"}],
            "stream": true
        });
        assert_eq!(
            classify_as_claude_desktop(&body, 256, WireProtocol::OpenAiChat),
            None
        );
    }

    #[test]
    fn empty_tools_or_null_tools_are_still_treated_as_toolless() {
        for tools_val in [json!([]), json!(null)] {
            let body = json!({
                "model": "claude-sonnet-4-5-providerdock-6",
                "max_tokens": 1,
                "tools": tools_val,
                "messages": [{"role": "user", "content": "quota"}]
            });
            assert_eq!(
                classify_as_claude_desktop(&body, 256, WireProtocol::Anthropic),
                Some(BackgroundProbeKind::ModelAvailabilityCheck)
            );
        }
    }

    #[test]
    fn legacy_functions_field_also_disqualifies_when_non_empty() {
        let body = json!({
            "model": "x",
            "messages": [],
            "functions": [{"name": "f"}]
        });
        assert_eq!(
            classify_as_claude_desktop(&body, 256, WireProtocol::OpenAiChat),
            None
        );
    }

    #[test]
    fn large_body_is_not_probe() {
        let body = json!({"model": "x", "messages": []});
        assert_eq!(
            classify_as_claude_desktop(&body, PROBE_MAX_BODY_BYTES, WireProtocol::Anthropic),
            None
        );
    }

    #[test]
    fn non_object_body_is_not_probe() {
        assert_eq!(
            classify_as_claude_desktop(&json!("array-ish"), 10, WireProtocol::Anthropic),
            None
        );
    }

    #[test]
    fn gateway_health_check_dot_is_classified_as_availability_check() {
        let body = json!({
            "model": "claude-haiku-4-5",
            "max_tokens": 1,
            "messages": [{"role": "user", "content": "."}]
        });
        assert_eq!(
            classify_as_claude_desktop(&body, 128, WireProtocol::Anthropic),
            Some(BackgroundProbeKind::ModelAvailabilityCheck)
        );
    }

    #[test]
    fn claude_code_set_model_probe_shapes_are_availability_checks() {
        let str_probe = json!({
            "model": "claude-sonnet-4-5-providerdock-6",
            "max_tokens": 1,
            "stream": false,
            "system": [{"type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.345"}],
            "messages": [{"role": "user", "content": "quota"}]
        });
        assert_eq!(
            classify_as_claude_desktop(&str_probe, 256, WireProtocol::Anthropic),
            Some(BackgroundProbeKind::ModelAvailabilityCheck)
        );

        let block_probe = json!({
            "model": "claude-sonnet-4-5-providerdock-6",
            "max_tokens": 1.0,
            "stream": false,
            "system": [{"type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.345"}],
            "messages": [{"role": "user", "content": [{"type": "text", "text": "quota"}]}]
        });
        assert_eq!(
            classify_as_claude_desktop(&block_probe, 320, WireProtocol::Anthropic),
            Some(BackgroundProbeKind::ModelAvailabilityCheck)
        );
    }

    #[test]
    fn openai_chat_and_responses_availability_probes_are_detected() {
        let ag = registry().get("antigravity").unwrap();
        let plan = locked_plan("antigravity");
        let chat_probe = json!({
            "model": "glm-5.3",
            "max_completion_tokens": 1,
            "messages": [
                {"role": "system", "content": "check"},
                {"role": "user", "content": "hi"}
            ]
        });
        assert_eq!(
            ag.classify_background_probe(&chat_probe, 256, WireProtocol::OpenAiChat, Some(&plan)),
            Some(BackgroundProbeKind::ModelAvailabilityCheck)
        );

        let resp_str_probe = json!({
            "model": "gpt-5",
            "max_output_tokens": 1,
            "input": "."
        });
        assert_eq!(
            ag.classify_background_probe(&resp_str_probe, 128, WireProtocol::OpenAiResponses, Some(&plan)),
            Some(BackgroundProbeKind::ModelAvailabilityCheck)
        );

        let resp_arr_probe = json!({
            "model": "gpt-5",
            "max_output_tokens": 1,
            "input": [{"role": "user", "content": [{"type": "input_text", "text": "hi"}]}]
        });
        assert_eq!(
            ag.classify_background_probe(&resp_arr_probe, 192, WireProtocol::OpenAiResponses, Some(&plan)),
            Some(BackgroundProbeKind::ModelAvailabilityCheck)
        );
    }

    #[test]
    fn small_budget_2_to_5_short_probe_is_availability_check_even_streaming() {
        for stream in [false, true] {
            let body = json!({
                "model": "claude-sonnet-4-5-providerdock-6",
                "max_tokens": 3,
                "stream": stream,
                "messages": [{"role": "user", "content": "ping"}]
            });
            assert_eq!(
                classify_as_claude_desktop(&body, 192, WireProtocol::Anthropic),
                Some(BackgroundProbeKind::ModelAvailabilityCheck)
            );
        }
    }

    #[test]
    fn dot_message_with_larger_budget_is_still_background_task() {
        let body = json!({
            "model": "x",
            "max_tokens": 64,
            "messages": [{"role": "user", "content": "."}]
        });
        assert_eq!(
            classify_as_claude_desktop(&body, 128, WireProtocol::Anthropic),
            Some(BackgroundProbeKind::BackgroundTask)
        );
    }

    #[test]
    fn image_or_assistant_history_or_large_system_is_not_availability_check() {
        let with_image = json!({
            "model": "glm-5.3",
            "max_tokens": 1,
            "messages": [{
                "role": "user",
                "content": [
                    {"type": "text", "text": "hi"},
                    {"type": "image_url", "image_url": {"url": "https://example.com/a.png"}}
                ]
            }]
        });
        assert_eq!(
            classify_as_claude_desktop(&with_image, 256, WireProtocol::OpenAiChat),
            Some(BackgroundProbeKind::BackgroundTask)
        );

        let with_assistant_turn = json!({
            "model": "glm-5.3",
            "max_tokens": 3,
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "ok"}
            ]
        });
        assert_eq!(
            classify_as_claude_desktop(&with_assistant_turn, 256, WireProtocol::Anthropic),
            Some(BackgroundProbeKind::BackgroundTask)
        );

        let long_sys = "s".repeat(HEALTH_PROBE_MAX_SYSTEM_BYTES + 1);
        let with_long_system = json!({
            "model": "glm-5.3",
            "max_tokens": 5,
            "system": long_sys,
            "messages": [{"role": "user", "content": "ok"}]
        });
        assert_eq!(
            classify_as_claude_desktop(&with_long_system, 1024, WireProtocol::Anthropic),
            Some(BackgroundProbeKind::BackgroundTask)
        );
    }

    #[test]
    fn multi_turn_toolless_small_request_is_not_probe() {
        let body = json!({
            "model": "claude-opus-4-5",
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "hello"},
                {"role": "user", "content": "ok"}
            ]
        });
        assert_eq!(
            classify_as_claude_desktop(&body, 512, WireProtocol::Anthropic),
            None
        );
    }

    #[test]
    fn two_message_single_turn_toolless_request_is_still_background_task() {
        let body = json!({
            "model": "hy4-flash",
            "messages": [
                {"role": "system", "content": "summarize title"},
                {"role": "user", "content": "hi"}
            ]
        });
        assert_eq!(
            classify_as_claude_desktop(&body, 512, WireProtocol::OpenAiChat),
            Some(BackgroundProbeKind::BackgroundTask)
        );
    }

    #[test]
    fn responses_input_with_history_is_not_probe() {
        let body = json!({
            "model": "gpt-5",
            "input": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "hello"},
                {"role": "user", "content": "next"}
            ]
        });
        assert_eq!(
            classify_as_claude_desktop(&body, 512, WireProtocol::OpenAiResponses),
            None
        );
    }

    #[test]
    fn body_at_or_above_4kb_is_not_probe() {
        assert_eq!(PROBE_MAX_BODY_BYTES, 4 * 1024);
        let body = json!({
            "model": "hy4-flash",
            "messages": [{"role": "user", "content": "short"}]
        });
        assert_eq!(
            classify_as_claude_desktop(&body, PROBE_MAX_BODY_BYTES - 1, WireProtocol::Anthropic),
            Some(BackgroundProbeKind::BackgroundTask)
        );
        assert_eq!(
            classify_as_claude_desktop(&body, PROBE_MAX_BODY_BYTES, WireProtocol::Anthropic),
            None
        );
    }
}
