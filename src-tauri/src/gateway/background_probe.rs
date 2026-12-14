use crate::gateway::router::RouteResolution;
use crate::model::{ModelSpec, SubscriptionAccount};
use serde_json::Value;

/// 探针请求的 body 大小上限（字节）。
///
/// 后台探针（标题生成、内部评审等）通常为独立单轮、极小体积的请求；
/// 将上限收紧至 4KB 并配合单轮约束，在拦截轻量后台探针的同时避免误伤
/// 普通纯聊天短对话与多轮续聊。仅对开启 `intercept_background_probes()` 的 Agent 生效。
pub const PROBE_MAX_BODY_BYTES: usize = 4 * 1024;

/// 后台探针请求的分类结果。
///
/// 用枚举而非布尔：未来出现新的判别特征（不同 harness 的后台通道结构差异）
/// 时在此扩展变体，调用方无需改动。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeKind {
    /// 无 `tools`/`functions` 字段、单轮（`messages.len() <= 2` 且 `input.len() <= 2`）
    /// 且原始请求体小于 [`PROBE_MAX_BODY_BYTES`]（4KB）的轻量请求，
    /// 由启用了探针拦截的 Agent 判定为客户端后台功能发起的请求（标题生成、内部评审等）。
    ToollessSmallRequest,
    /// Claude Desktop 网关健康检查：`max_tokens: 1` + 单条 `.` 用户消息。
    /// 它验证的是自己声明的模型，不能改道到默认绑定——默认绑定的上游可能
    /// 拒绝这个很小的输出预算（如 Command Code 的 gpt-6-luna 要求至少 3）。
    GatewayHealthCheck,
}

/// 识别 Claude Desktop 的网关健康检查请求。
///
/// Desktop 会优先挑名字含 `haiku` 的模型发一条 `max_tokens: 1`、内容为 `.`
/// 的消息；它与标题生成等后台通道形状相同，但语义上是模型连通性检查。
fn is_gateway_health_check(req_json: &Value) -> bool {
    if req_json.get("max_tokens").and_then(|v| v.as_i64()) != Some(1) {
        return false;
    }
    let Some(messages) = req_json.get("messages").and_then(|v| v.as_array()) else {
        return false;
    };
    messages.len() == 1
        && messages[0].get("role").and_then(|v| v.as_str()) == Some("user")
        && messages[0].get("content").and_then(|v| v.as_str()) == Some(".")
}

/// 判定一个请求是否为客户端后台探针（供声明启用探针拦截的 Agent 调用）。
///
/// 规则（模型无关，对任何用户的任何模型列表都成立）：
/// - body 是 JSON 对象；
/// - 不带 `tools` 也不带 `functions` 字段；
/// - 原始请求体长度小于 [`PROBE_MAX_BODY_BYTES`]（4KB）；
/// - 属于单轮请求：`messages` 数组长度不超过 2（兼容 OpenAI `[system, user]`）
///   且 `input` 数组长度不超过 2（多轮对话直接放行）。
///
/// 返回 `Some(kind)` 表示判定为后台探针，调用方按 kind 决定改道或保留原路由；
/// 返回 `None` 表示按正常用户请求处理。
pub fn classify_probe(req_json: &Value, body_len: usize) -> Option<ProbeKind> {
    if !req_json.is_object() {
        return None;
    }
    if req_json.get("tools").is_some() || req_json.get("functions").is_some() {
        return None;
    }
    if body_len >= PROBE_MAX_BODY_BYTES {
        return None;
    }
    if req_json
        .get("messages")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| arr.len() > 2)
    {
        return None;
    }
    if req_json
        .get("input")
        .and_then(|v| v.as_array())
        .is_some_and(|arr| arr.len() > 2)
    {
        return None;
    }
    if is_gateway_health_check(req_json) {
        return Some(ProbeKind::GatewayHealthCheck);
    }
    Some(ProbeKind::ToollessSmallRequest)
}

/// 把路由改道到指定 Agent 方案的默认绑定（公共逻辑）。
///
/// 默认绑定缺失、订阅不存在时不做任何改动并返回 `false`，调用方保持原路由。
/// 成功改道时填充 [`RouteResolution::probe_redirected`] /
/// [`RouteResolution::original_model`] 供日志与用量审计。
pub fn redirect_to_default_binding(
    route: &mut RouteResolution,
    agent_id: &str,
    incoming_model: &str,
    subs: &[SubscriptionAccount],
    default_sub_id: &str,
    default_model_id: &str,
) -> bool {
    if route.probe_redirected || default_sub_id.is_empty() || default_model_id.is_empty() {
        return false;
    }
    let sub = match subs.iter().find(|s| s.id == default_sub_id) {
        Some(s) => s,
        None => return false,
    };
    let spec = sub
        .models
        .iter()
        .find(|m| m.id == default_model_id)
        .cloned()
        .unwrap_or_else(|| ModelSpec::new(default_model_id, 200, 16, &["text"], &[]));
    let provider = crate::providers::registry().get(&sub.provider_id);
    *route = RouteResolution {
        found: true,
        agent_id: agent_id.to_string(),
        sub: Some(sub.clone()),
        model_id: default_model_id.to_string(),
        model_spec: spec,
        provider,
        probe_redirected: true,
        original_model: incoming_model.to_string(),
    };
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn toolless_small_request_is_probe() {
        let body = json!({
            "model": "hy4-flash",
            "messages": [{"role": "user", "content": "generate a title"}],
            "stream": true
        });
        assert_eq!(
            classify_probe(&body, 256),
            Some(ProbeKind::ToollessSmallRequest)
        );
    }

    #[test]
    fn request_with_tools_is_not_probe() {
        let body = json!({
            "model": "qwen-next",
            "messages": [{"role": "user", "content": "hi"}],
            "tools": [{"type": "function"}],
            "stream": true
        });
        assert_eq!(classify_probe(&body, 256), None);
    }

    #[test]
    fn legacy_functions_field_also_disqualifies() {
        let body = json!({
            "model": "x",
            "messages": [],
            "functions": [{"name": "f"}]
        });
        assert_eq!(classify_probe(&body, 256), None);
    }

    #[test]
    fn large_body_is_not_probe() {
        let body = json!({"model": "x", "messages": []});
        assert_eq!(classify_probe(&body, PROBE_MAX_BODY_BYTES), None);
    }

    #[test]
    fn non_object_body_is_not_probe() {
        assert_eq!(classify_probe(&json!("array-ish"), 10), None);
    }

    #[test]
    fn gateway_health_check_is_classified_separately() {
        let body = json!({
            "model": "claude-haiku-4-5",
            "max_tokens": 1,
            "messages": [{"role": "user", "content": "."}]
        });
        assert_eq!(
            classify_probe(&body, 128),
            Some(ProbeKind::GatewayHealthCheck)
        );
    }

    #[test]
    fn dot_message_with_larger_budget_is_still_background_probe() {
        let body = json!({
            "model": "x",
            "max_tokens": 64,
            "messages": [{"role": "user", "content": "."}]
        });
        assert_eq!(
            classify_probe(&body, 128),
            Some(ProbeKind::ToollessSmallRequest)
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
        assert_eq!(classify_probe(&body, 512), None);
    }

    #[test]
    fn two_message_single_turn_toolless_request_is_still_probe() {
        let body = json!({
            "model": "hy4-flash",
            "messages": [
                {"role": "system", "content": "summarize title"},
                {"role": "user", "content": "hi"}
            ]
        });
        assert_eq!(
            classify_probe(&body, 512),
            Some(ProbeKind::ToollessSmallRequest)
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
        assert_eq!(classify_probe(&body, 512), None);
    }

    #[test]
    fn body_at_or_above_4kb_is_not_probe() {
        assert_eq!(PROBE_MAX_BODY_BYTES, 4 * 1024);
        let body = json!({
            "model": "hy4-flash",
            "messages": [{"role": "user", "content": "short"}]
        });
        assert_eq!(
            classify_probe(&body, PROBE_MAX_BODY_BYTES - 1),
            Some(ProbeKind::ToollessSmallRequest)
        );
        assert_eq!(classify_probe(&body, PROBE_MAX_BODY_BYTES), None);
    }
}
