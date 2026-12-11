use crate::agents::Agent;
use crate::gateway::session_lock::SessionModelLock;
use crate::model::{
    ordered_bindings_default_first, AgentConfigPlan, ModelSpec, SubscriptionAccount,
};
use crate::providers::Provider;
use std::sync::Arc;

pub struct RouteResolution {
    pub found: bool,
    pub agent_id: String,
    pub sub: Option<SubscriptionAccount>,
    pub model_id: String,
    pub model_spec: ModelSpec,
    pub provider: Option<Arc<dyn Provider>>,
    /// 本请求被会话级锁定改道（客户端后台征用，已改道到锁定模型对应的绑定）。
    pub session_redirected: bool,
    /// 改道前的原始模型名（`session_redirected` 为 true 时有值）。
    pub original_model: String,
}

/// Resolve the target subscription, provider, and real upstream model id for an incoming request.
///
/// `session_lock` / `session_seed` 非空时启用会话级模型锁定：会话首条请求的模型即该
/// 会话锁定的模型；同会话后续请求若模型不符（典型场景：客户端后台通道——标题生成/
/// 摘要压缩——征用列表内其他模型），则改道到锁定模型对应的绑定；仅当锁定模型的绑定
/// 已不存在时保持原行为（未知模型照发，由上游报错兜底）。
#[allow(clippy::too_many_arguments)]
pub fn resolve_route(
    subs: &[SubscriptionAccount],
    plans: &[AgentConfigPlan],
    agent: &dyn Agent,
    agent_id: &str,
    incoming_model: &str,
    session_lock: Option<&mut SessionModelLock>,
    session_seed: Option<&str>,
    now_secs: i64,
) -> RouteResolution {
    let mut target_sub_id = String::new();
    let mut resolved_model = incoming_model.to_string();
    let normalized = agent.normalize_incoming_model(incoming_model);
    let mut session_redirected = false;

    // 会话级模型锁定：首见即锁定；同会话后续请求模型不符 → 改道到锁定模型对应的绑定。
    let mut locked_model: Option<String> = None;
    if let (Some(lock), Some(seed)) = (session_lock, session_seed) {
        if lock.locked_model(seed, now_secs).is_none() {
            let _ = lock.touch_or_lock(seed, &normalized, now_secs);
        } else if let Some(locked) = lock.locked_model(seed, now_secs) {
            locked_model = Some(locked.to_string());
        }
    }
    if let Some(locked) = locked_model {
        if !locked.eq_ignore_ascii_case(&normalized) {
            // 找到锁定模型对应的绑定（匹配逻辑与下方正常解析一致）。
            'outer: for p in plans {
                if p.agent_id != agent_id {
                    continue;
                }
                let ordered = ordered_bindings_default_first(p);
                for (i, b) in ordered.iter().enumerate() {
                    let alias = agent.public_model_id(i, &b.model_id);
                    if alias.eq_ignore_ascii_case(&locked) || b.model_id == locked {
                        target_sub_id = b.sub_id.clone();
                        resolved_model = b.model_id.clone();
                        session_redirected = true;
                        break 'outer;
                    }
                }
                if let Some(b) = p.bindings.iter().find(|b| b.model_id == locked) {
                    target_sub_id = b.sub_id.clone();
                    resolved_model = b.model_id.clone();
                    session_redirected = true;
                    break 'outer;
                }
                break;
            }
        }
    }

    for p in plans {
        if p.agent_id != agent_id {
            continue;
        }
        // 已被会话锁定改道时，跳过常规绑定匹配（锁定绑定的 sub/model 即为最终目标）。
        if !session_redirected {
            let ordered = ordered_bindings_default_first(p);
            for (i, b) in ordered.iter().enumerate() {
                let alias = agent.public_model_id(i, &b.model_id);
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
        }
        if target_sub_id.is_empty() && !session_redirected {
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
                session_redirected,
                original_model: if session_redirected {
                    incoming_model.to_string()
                } else {
                    String::new()
                },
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
        session_redirected,
        original_model: if session_redirected {
            incoming_model.to_string()
        } else {
            String::new()
        },
    }
}
