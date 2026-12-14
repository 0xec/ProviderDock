//! Ingress phase: route-prefix parsing, session identity, and route resolution
//! (including background-probe redirects for opt-in agents).

use crate::agents::Agent;
use crate::gateway::background_probe::{classify_probe, redirect_to_default_binding, ProbeKind};
use crate::gateway::router::{resolve_route, RouteResolution};
use crate::model::{AgentConfigPlan, SubscriptionAccount};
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

/// Agent-aware session id, falling back to a deterministic hash of the body.
pub(super) fn session_seed(
    agent: &dyn Agent,
    agent_id: &str,
    headers: &[(String, String)],
    req_json: &Value,
    body: &[u8],
) -> String {
    agent
        .extract_session_id(headers, req_json)
        .unwrap_or_else(|| {
            let seed = derive_session_seed(body);
            format!("ses_{}", &sha_hex(&format!("{}:{}", agent_id, seed))[..20])
        })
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
    req_json: &Value,
    body_len: usize,
) -> RouteResolution {
    let mut route = resolve_route(subs, plans, agent, agent_id, incoming_model);
    if !agent.intercept_background_probes() {
        return route;
    }
    // 客户端后台通道识别（公共逻辑见 background_probe 模块）：
    // 普通后台探针（无工具定义的单轮小 body 请求）改道到该 Agent 的默认绑定；
    // 网关健康检查保留按请求模型解析出的路由，避免默认绑定上游拒绝探针。
    if let Some(kind) = classify_probe(req_json, body_len) {
        match kind {
            ProbeKind::ToollessSmallRequest => {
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
            ProbeKind::GatewayHealthCheck => {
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
