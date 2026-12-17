use crate::agents::{build_exposed_model_map, Agent};
use crate::model::{
    ordered_bindings_default_first, AgentConfigPlan, ModelSpec, SubscriptionAccount,
};
use crate::providers::Provider;
use std::collections::BTreeMap;
use std::sync::Arc;

pub struct RouteResolution {
    pub found: bool,
    pub agent_id: String,
    pub sub: Option<SubscriptionAccount>,
    pub model_id: String,
    pub model_spec: ModelSpec,
    pub provider: Option<Arc<dyn Provider>>,
    /// 本请求被后台探针防线改道至默认绑定。
    pub probe_redirected: bool,
    /// 改道前的原始模型名（`probe_redirected` 为 true 时有值）。
    pub original_model: String,
    /// 本 Agent 的思考档位映射；`None` 表示该 Agent 不支持或未配置映射。
    /// 保存为 clone 以避免把 `plans` 的生命周期绑到返回值上。
    pub thinking_mappings: Option<BTreeMap<String, BTreeMap<String, String>>>,
}

/// Resolve the target subscription, provider, and real upstream model id for an incoming request.
pub fn resolve_route(
    subs: &[SubscriptionAccount],
    plans: &[AgentConfigPlan],
    agent: &dyn Agent,
    agent_id: &str,
    incoming_model: &str,
) -> RouteResolution {
    let mut target_sub_id = String::new();
    let mut resolved_model = incoming_model.to_string();
    let normalized = agent.normalize_incoming_model(incoming_model);
    let mut thinking_mappings = None;

    for p in plans {
        if p.agent_id != agent_id {
            continue;
        }
        if !p.thinking_level_mappings.is_empty() {
            thinking_mappings = Some(p.thinking_level_mappings.clone());
        }
        let ordered = ordered_bindings_default_first(p);
        // 先精确匹配原始 model ID，避免把合法自定义 ID 的 -high 等后缀误当档位。
        for b in &ordered {
            if b.model_id == incoming_model {
                target_sub_id = b.sub_id.clone();
                resolved_model = b.model_id.clone();
                break;
            }
        }
        if !target_sub_id.is_empty() {
            break;
        }
        let exposed_map = build_exposed_model_map(p, subs);
        for (i, b) in ordered.iter().enumerate() {
            let public_id = agent.public_model_id(i, &b.model_id);
            let alias = if p.route_mode == "proxy" && public_id == b.model_id {
                exposed_map
                    .get(&(b.sub_id.clone(), b.model_id.clone()))
                    .map(|v| v.exposed_id.clone())
                    .unwrap_or(public_id)
            } else {
                public_id
            };
            if alias.eq_ignore_ascii_case(&normalized) || b.model_id == normalized {
                target_sub_id = b.sub_id.clone();
                resolved_model = b.model_id.clone();
                break;
            }
        }
        if target_sub_id.is_empty() {
            for b in &p.bindings {
                if b.model_id == normalized {
                    target_sub_id = b.sub_id.clone();
                    resolved_model = b.model_id.clone();
                    break;
                }
            }
        }
        if target_sub_id.is_empty() {
            target_sub_id = p.default_binding.sub_id.clone();
            if !p.default_binding.model_id.is_empty() {
                resolved_model = p.default_binding.model_id.clone();
            }
        }
        break;
    }

    for s in subs {
        if s.id == target_sub_id || (target_sub_id.is_empty() && !s.endpoint.is_empty()) {
            let model_spec = s
                .models
                .iter()
                .find(|m| m.id == resolved_model)
                .cloned()
                .unwrap_or_else(|| ModelSpec::new(&resolved_model, 200, 16, &["text"], &[]));
            let provider = crate::providers::registry().get(&s.provider_id);
            return RouteResolution {
                found: true,
                agent_id: agent_id.to_string(),
                sub: Some(s.clone()),
                model_id: resolved_model,
                model_spec,
                provider,
                probe_redirected: false,
                original_model: String::new(),
                thinking_mappings,
            };
        }
    }

    RouteResolution {
        found: false,
        agent_id: agent_id.to_string(),
        sub: None,
        model_id: resolved_model,
        model_spec: ModelSpec::new("", 200, 16, &["text"], &[]),
        provider: None,
        probe_redirected: false,
        original_model: String::new(),
        thinking_mappings,
    }
}
