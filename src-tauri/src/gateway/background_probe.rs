use crate::gateway::router::RouteResolution;
use crate::model::{ModelSpec, SubscriptionAccount};

/// 把路由改道到指定 Agent 方案的默认绑定（公共逻辑）。
///
/// 默认绑定缺失、订阅不存在，或当前路由已成功指向默认绑定时不做任何改动并返回 `false`；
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
    if route.probe_redirected
        || default_sub_id.is_empty()
        || default_model_id.is_empty()
        || (route.found
            && route.model_id == default_model_id
            && route.sub.as_ref().is_some_and(|s| s.id == default_sub_id))
    {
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
        thinking_fallback_direction: route.thinking_fallback_direction,
    };
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_sub(id: &str, model_id: &str) -> SubscriptionAccount {
        SubscriptionAccount {
            id: id.into(),
            provider_id: "custom".into(),
            name: id.into(),
            endpoint: "http://127.0.0.1:9999/v1".into(),
            models: vec![ModelSpec::new(model_id, 200, 16, &["text"], &[])],
            ..Default::default()
        }
    }

    #[test]
    fn redirect_skips_when_already_on_default_binding() {
        let def_sub = make_sub("sub_def", "glm-5.4");
        let mut route = RouteResolution {
            found: true,
            agent_id: "claude-desktop".into(),
            sub: Some(def_sub.clone()),
            model_id: "glm-5.4".into(),
            model_spec: ModelSpec::new("glm-5.4", 200, 16, &["text"], &[]),
            provider: None,
            probe_redirected: false,
            original_model: String::new(),
            thinking_fallback_direction: crate::model::ThinkingFallbackDirection::Up,
        };
        assert!(!redirect_to_default_binding(
            &mut route,
            "claude-desktop",
            "claude-sonnet-4-5",
            &[def_sub],
            "sub_def",
            "glm-5.4",
        ));
        assert!(!route.probe_redirected);
        assert!(route.original_model.is_empty());
    }

    #[test]
    fn redirect_applies_when_route_not_found_or_different_model() {
        let def_sub = make_sub("sub_def", "glm-5.4");
        let other_sub = make_sub("sub_other", "glm-5.3");
        let subs = vec![def_sub.clone(), other_sub.clone()];

        let mut not_found_route = RouteResolution {
            found: false,
            agent_id: "claude-desktop".into(),
            sub: None,
            model_id: "glm-5.4".into(),
            model_spec: ModelSpec::new("", 200, 16, &["text"], &[]),
            provider: None,
            probe_redirected: false,
            original_model: String::new(),
            thinking_fallback_direction: crate::model::ThinkingFallbackDirection::Up,
        };
        assert!(redirect_to_default_binding(
            &mut not_found_route,
            "claude-desktop",
            "unknown-model",
            &subs,
            "sub_def",
            "glm-5.4",
        ));
        assert!(not_found_route.found);
        assert!(not_found_route.probe_redirected);
        assert_eq!(not_found_route.original_model, "unknown-model");

        let mut other_route = RouteResolution {
            found: true,
            agent_id: "claude-desktop".into(),
            sub: Some(other_sub),
            model_id: "glm-5.3".into(),
            model_spec: ModelSpec::new("glm-5.3", 200, 16, &["text"], &[]),
            provider: None,
            probe_redirected: false,
            original_model: String::new(),
            thinking_fallback_direction: crate::model::ThinkingFallbackDirection::Up,
        };
        assert!(redirect_to_default_binding(
            &mut other_route,
            "claude-desktop",
            "claude-sonnet-4-5-providerdock-6",
            &subs,
            "sub_def",
            "glm-5.4",
        ));
        assert!(other_route.probe_redirected);
        assert_eq!(other_route.model_id, "glm-5.4");
        assert_eq!(
            other_route.original_model,
            "claude-sonnet-4-5-providerdock-6"
        );
    }
}
