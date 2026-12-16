//! Ingress phase: route-prefix parsing, session identity, and route resolution
//! (including background-probe redirects for opt-in agents).

use crate::agents::{Agent, BackgroundProbeKind};
use crate::gateway::background_probe::redirect_to_default_binding;
use crate::gateway::router::{resolve_route, RouteResolution};
use crate::model::{AgentConfigPlan, SubscriptionAccount, WireProtocol};
use serde_json::Value;

/// Split `/route/<agent_id>/<upstream_suffix>`; defaults to the `opencode` agent.
pub(super) fn split_route_path(path: &str) -> (String, String) {
    let mut agent_id = "opencode".to_string();
    let mut upstream_suffix = path.to_string();
    if let Some(rest) = path.strip_prefix("/route/") {
        if let Some(slash) = rest.find('/') {
            agent_id = rest[..slash].to_string();
            upstream_suffix = rest[slash..].to_string();
        }
    }
    (agent_id, upstream_suffix)
}

/// Agent-aware session id: harness-specific extraction first, then generic request
/// headers/bodies (session_id, conversation_id, …), and finally a deterministic hash
/// of the body. The result is what usage rows record, so every harness must yield a value.
pub(super) fn session_seed(
    agent: &dyn Agent,
    agent_id: &str,
    headers: &[(String, String)],
    req_json: &Value,
    body: &[u8],
) -> String {
    let explicit = agent
        .extract_session_id(headers, req_json)
        .or_else(|| generic_session_id(headers));
    match explicit.filter(|v| !v.is_empty()) {
        Some(id) => id,
        // Body fallback only when no session header was sent at all, so a
        // harness-owned header id is never masked by a body field.
        None => generic_session_id_from_body(req_json)
            .filter(|v| !v.is_empty() && !header_session_sent(headers))
            .unwrap_or_else(|| body_hash_session_id(agent_id, body)),
    }
}

/// Header names most harnesses echo their conversation id under (already lowercased by
/// the HTTP parser). Checked in priority order; client-supplied ids win over derived ones.
const SESSION_ID_HEADER_CANDIDATES: &[&str] = &[
    "x-claude-code-session-id",
    "x-opencode-session",
    "x-client-session-id",
    "x-session-id",
    "x-conversation-id",
    "x-session-affinity",
];

fn generic_session_id(headers: &[(String, String)]) -> Option<String> {
    SESSION_ID_HEADER_CANDIDATES.iter().find_map(|name| {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.trim().to_string())
            .filter(|v| !v.is_empty())
    })
}

/// Whether the client sent any conventional session header (known or ad-hoc).
fn header_session_sent(headers: &[(String, String)]) -> bool {
    headers
        .iter()
        .any(|(k, _)| k.ends_with("session-id") || k.ends_with("-session"))
}

/// Top-level body fields carrying a client session/conversation id, across the
/// OpenAI, Anthropic and Responses wire formats.
fn generic_session_id_from_body(req_json: &Value) -> Option<String> {
    ["session_id", "sessionId", "conversation_id", "conversationId"]
        .iter()
        .find_map(|key| {
            req_json
                .get(*key)
                .and_then(|v| v.as_str())
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty() && !v.starts_with("ses_"))
        })
}

fn body_hash_session_id(agent_id: &str, body: &[u8]) -> String {
    let seed = derive_session_seed(body);
    format!("ses_{}", &sha_hex(&format!("{}:{}", agent_id, seed))[..20])
}

/// Resolve the route and apply background-probe redirects for opt-in agents.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve(
    agent: &dyn Agent,
    agent_id: &str,
    subs: &[SubscriptionAccount],
    plans: &[AgentConfigPlan],
    agent_plan: Option<&AgentConfigPlan>,
    incoming_model: &str,
    incoming_protocol: WireProtocol,
    req_json: &Value,
    body_len: usize,
) -> RouteResolution {
    let mut route = resolve_route(subs, plans, agent, agent_id, incoming_model);
    // 客户端后台通道识别（公共分类逻辑见 Agent::classify_background_probe）：
    // 后台辅助任务（标题生成、内部评审等）改道到该 Agent 的默认绑定；
    // 模型可用性 / 健康检查探针保留按请求模型解析出的路由，避免误改道至默认绑定。
    if let Some(kind) = agent.classify_background_probe(
        req_json,
        body_len,
        incoming_protocol,
        agent_plan,
    ) {
        match kind {
            BackgroundProbeKind::BackgroundTask => {
                if let Some(plan) = agent_plan {
                    let redirected = redirect_to_default_binding(
                        &mut route,
                        agent_id,
                        incoming_model,
                        subs,
                        &plan.default_binding.sub_id,
                        &plan.default_binding.model_id,
                    );
                    if redirected {
                        crate::logger::info(
                            "providerdock.gateway",
                            &format!(
                                "Probe redirect: model={} -> {} (agent={})",
                                incoming_model, route.model_id, agent_id
                            ),
                        );
                    }
                }
            }
            BackgroundProbeKind::ModelAvailabilityCheck => {
                crate::logger::info(
                    "providerdock.gateway",
                    &format!(
                        "Health probe kept on model={} -> {} (agent={})",
                        incoming_model, route.model_id, agent_id
                    ),
                );
            }
        }
    }
    route
}

fn derive_session_seed(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    if let Ok(obj) = serde_json::from_str::<Value>(&text) {
        if let Some(key) = obj.get("prompt_cache_key").and_then(|v| v.as_str()) {
            if !key.trim().is_empty() {
                return format!("cache_key:{}", key.trim());
            }
        }
        if let Some(messages) = obj.get("messages").and_then(|m| m.as_array()) {
            for m in messages {
                if m.get("role").and_then(|r| r.as_str()) == Some("user") {
                    if let Some(c) = m.get("content") {
                        if let Some(s) = c.as_str() {
                            if !s.is_empty() {
                                return s.to_string();
                            }
                        } else if let Some(arr) = c.as_array() {
                            return serde_json::to_string(arr).unwrap_or_default();
                        }
                    }
                }
            }
        }
        if let Some(input) = obj.get("input") {
            if let Some(s) = input.as_str() {
                if !s.is_empty() {
                    return s.to_string();
                }
            } else if let Some(arr) = input.as_array() {
                for item in arr {
                    if item.get("role").and_then(|r| r.as_str()) == Some("user") {
                        if let Some(s) = item.get("content").and_then(|c| c.as_str()) {
                            if !s.is_empty() {
                                return s.to_string();
                            }
                        }
                    }
                }
            }
        }
    }
    text.to_string()
}

fn sha_hex(input: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(input.as_bytes());
    h.finalize().iter().map(|b| format!("{:02x}", b)).collect()
}

#[cfg(test)]
mod tests {
    use super::session_seed;
    use crate::agents;
    use serde_json::json;

    fn headers(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn agent_specific_header_wins() {
        let oc = agents::registry().get("opencode").unwrap();
        let h = headers(&[
            ("x-session-id", "generic_ses"),
            ("x-opencode-session", "oc_ses_999"),
        ]);
        assert_eq!(
            session_seed(oc.as_ref(), "opencode", &h, &json!({}), b"{}"),
            "oc_ses_999"
        );
    }

    #[test]
    fn claude_code_session_header_is_extracted() {
        let cc = agents::registry().get("claude").unwrap();
        let h = headers(&[("x-claude-code-session-id", "1044fca8-9dfa-4cd6-8c46-a4f88b694dc6")]);
        assert_eq!(
            session_seed(cc.as_ref(), "claude", &h, &json!({}), b"{}"),
            "1044fca8-9dfa-4cd6-8c46-a4f88b694dc6"
        );
    }

    #[test]
    fn generic_session_id_header_fallback() {
        let codex = agents::registry().get("codex").unwrap();
        let h = headers(&[("x-client-session-id", " ses_abc ")]);
        assert_eq!(
            session_seed(codex.as_ref(), "codex", &h, &json!({}), b"{}"),
            "ses_abc"
        );
    }

    #[test]
    fn body_session_id_field_fallback() {
        let agent = agents::registry().get("pi").unwrap();
        let body = json!({"model": "m", "session_id": "body_ses"});
        assert_eq!(
            session_seed(agent.as_ref(), "pi", &headers(&[]), &body, b"{}"),
            "body_ses"
        );
    }

    #[test]
    fn derived_hash_when_nothing_explicit() {
        let pi = agents::registry().get("pi").unwrap();
        let id = session_seed(pi.as_ref(), "pi", &headers(&[]), &json!({}), br#"{"a":1}"#);
        // Derived id stays the synthetic `ses_` form and is stable for the same body.
        assert!(id.starts_with("ses_") && id.len() == 24);
        let again = session_seed(pi.as_ref(), "pi", &headers(&[]), &json!({}), br#"{"a":1}"#);
        assert_eq!(id, again);
    }
}
