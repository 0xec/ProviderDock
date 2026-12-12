use crate::gateway::router::RouteResolution;
use crate::model::{ModelSpec, SubscriptionAccount};
use serde_json::Value;

/// 探针请求的 body 大小上限（字节）。
///
/// 实测客户端后台探针（标题生成/内部评审等）body 在 1KB 以内，而携带真实
/// 用户消息的主链路请求即使内容很短也 typically 远超此值（含系统提示与
/// 会话上下文的序列化结果最小也在数 KB 到数十 KB）。32KB 上限在"拦住全部
/// 已观测探针"与"绝不误伤真实短消息"之间留足分离带。
pub const PROBE_MAX_BODY_BYTES: usize = 32 * 1024;

/// 后台探针请求的分类结果。
///
/// 用枚举而非布尔：未来出现新的判别特征（不同 harness 的后台通道结构差异）
/// 时在此扩展变体，调用方无需改动。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeKind {
    /// OpenAI 形态：无 `tools`/`functions` 字段且 body 小于
    /// [`PROBE_MAX_BODY_BYTES`]。任何 Agent 链路的主对话请求都必带工具定义，
    /// 因此"无工具定义 + 小 body"可安全判定为客户端后台功能发起的请求
    /// （标题生成、摘要压缩、内部评审等）。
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

/// 判定一个请求是否为客户端后台探针（公共逻辑，所有 harness 共享）。
///
/// 规则（模型无关，对任何用户的任何模型列表都成立）：
/// - body 是 JSON 对象；
/// - 不带 `tools` 也不带 `functions` 字段（主对话链路必带其一）；
/// - body 总长度小于 [`PROBE_MAX_BODY_BYTES`]。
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
    if is_gateway_health_check(req_json) {
        return Some(ProbeKind::GatewayHealthCheck);
    }
    Some(ProbeKind::ToollessSmallRequest)
}

/// 把路由改道到指定 Agent 方案的默认绑定（公共逻辑）。
///
/// 默认绑定缺失、订阅不存在时不做任何改动并返回 `false`，调用方保持原路由。
/// 成功改道时填充 [`RouteResolution::session_redirected`] /
/// [`RouteResolution::original_model`] 供日志与用量审计。
pub fn redirect_to_default_binding(
    route: &mut RouteResolution,
    agent_id: &str,
    incoming_model: &str,
    subs: &[SubscriptionAccount],
    default_sub_id: &str,
    default_model_id: &str,
) -> bool {
    if route.session_redirected || default_sub_id.is_empty() || default_model_id.is_empty() {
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
        session_redirected: true,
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
}
