//! Ingress phase: route-prefix parsing, session identity, and route resolution
//! (including session model locking and background-probe redirects).

use crate::agents::Agent;
use crate::gateway::background_probe::{classify_probe, redirect_to_default_binding, ProbeKind};
use crate::gateway::router::{resolve_route, RouteResolution};
use crate::model::{AgentConfigPlan, SubscriptionAccount};
use crate::state::AppState;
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

/// Resolve the route, applying the session model lock and probe redirects.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve(
    app: &AppState,
    agent: &dyn Agent,
    agent_id: &str,
    subs: &[SubscriptionAccount],
    plans: &[AgentConfigPlan],
    agent_plan: Option<&AgentConfigPlan>,
    incoming_model: &str,
    req_json: &Value,
    body_len: usize,
    seed: &str,
) -> RouteResolution {
    // 每 512 次请求顺带过期清理，防止长期运行内存增长。
    static REQ_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let req_no = REQ_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // Mutex 中毒（其他线程 panic）时退回无锁定的原行为，绝不让网关因此拒绝服务。
    // 锁只在同步段内持有，避免 guard 跨 await 导致 future 非 Send。
    let mut route = {
        let mut guard = app.session_lock.lock().ok();
        if let Some(g) = guard.as_deref_mut() {
            if req_no.is_multiple_of(512) {
                g.prune(now_secs);
            }
            let _ = &g;
        }
        resolve_route(
            subs,
            plans,
            agent,
            agent_id,
            incoming_model,
            guard.as_deref_mut(),
            Some(seed),
            now_secs,
        )
    };
    // 客户端后台通道识别（第二道防线，公共逻辑见 background_probe 模块）：
    // 普通后台探针（无工具定义的小 body 请求）改道到该 Agent 的默认绑定；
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
