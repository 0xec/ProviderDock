//! Helpers shared across the ops submodules: state persistence primitives and
//! the agent-config regeneration hook.

use crate::agents::{self, PlanCtx};
use crate::settings;
use crate::state::AppState;

/// The gateway routing port in effect: the persisted setting when valid,
/// else the default. `set_gateway_port` keeps the persisted value and the
/// runtime atomic in sync, so the setting is the single source of truth.
pub fn gateway_port(app: &AppState) -> u16 {
    settings::get_setting(app, "gatewayPort")
        .and_then(|v| v.parse::<u16>().ok())
        .filter(|p| *p >= 1024)
        .unwrap_or(18080)
}

/// Persist an agent plan to disk and refresh the in-memory router state without notifying cloud sync.
/// Used for device-local enable/disable switches that are excluded from cloud sync.
pub fn save_plan_local(
    app: &AppState,
    plan: &crate::model::AgentConfigPlan,
) -> Result<(), String> {
    let persisted = match app.db.lock() {
        Ok(db) => db
            .save_agent_plan(plan)
            .map_err(|e| format!("保存 Agent 方案 {} 失败: {}", plan.agent_id, e)),
        Err(_) => Err(format!("保存 Agent 方案 {} 失败: 数据库锁异常", plan.agent_id)),
    };
    if let Err(msg) = persisted {
        crate::logger::warn("providerdock.storage", &msg);
        return Err(msg);
    }
    app.replace_plan(plan.clone());
    Ok(())
}

/// Persist an agent plan to disk and refresh the in-memory router state.
pub fn save_plan(app: &AppState, plan: &crate::model::AgentConfigPlan) -> Result<(), String> {
    save_plan_local(app, plan)?;
    app.notify_sync_dirty();
    Ok(())
}

/// Persist a subscription to disk and refresh the in-memory router state
/// with consistent `db -> router` lock ordering so concurrent writers never commit out of order.
#[allow(dead_code)]
pub fn update_sub(app: &AppState, sub: &crate::model::SubscriptionAccount) {
    match app.db.lock() {
        Ok(db) => {
            if let Err(e) = db.save_subscription(sub) {
                crate::logger::warn(
                    "providerdock.storage",
                    &format!("保存订阅 {} 失败: {}", sub.id, e),
                );
            }
            let _ = app.with_routing_mut(|subs, _| {
                if let Some(s) = subs.iter_mut().find(|s| s.id == sub.id) {
                    *s = sub.clone();
                }
            });
        }
        Err(_) => {
            crate::logger::warn(
                "providerdock.storage",
                &format!("保存订阅 {} 失败: 数据库锁异常", sub.id),
            );
        }
    }
    app.notify_sync_dirty();
}

/// Atomically mutate a subscription in-memory and persist the updated row under
/// `db.lock()` -> `router.write()`, eliminating lost-update races and DB/memory divergence.
pub fn edit_and_save_sub<R>(
    app: &AppState,
    sub_id: &str,
    notify_sync: bool,
    f: impl FnOnce(&mut crate::model::SubscriptionAccount) -> R,
) -> Result<Option<R>, String> {
    let db = match app.db.lock() {
        Ok(g) => g,
        Err(_) => {
            let msg = format!("更新订阅 {} 失败: 数据库锁异常", sub_id);
            crate::logger::warn("providerdock.storage", &msg);
            return Err(msg);
        }
    };
    let Some(previous) = app.find_sub(sub_id) else {
        return Ok(None);
    };
    let Some((saved, result)) = app.edit_sub(sub_id, |s| {
        let out = f(s);
        (s.clone(), out)
    }) else {
        return Ok(None);
    };
    if let Err(e) = db.save_subscription(&saved) {
        // Roll back the in-memory mutation so UI state never diverges from disk.
        let _ = app.with_routing_mut(|subs, _| {
            if let Some(slot) = subs.iter_mut().find(|s| s.id == sub_id) {
                *slot = previous;
            }
        });
        let msg = format!("保存订阅 {} 失败: {}", sub_id, e);
        crate::logger::warn("providerdock.storage", &msg);
        return Err(msg);
    }
    drop(db);
    if notify_sync {
        app.notify_sync_dirty();
    }
    Ok(Some(result))
}

/// Build a [`PlanCtx`] for an agent config write with the live plan and
/// subscriptions. The `app` parameter is unused but kept for call-site symmetry.
pub fn plan_ctx<'a>(
    _app: &'a AppState,
    plan: &'a crate::model::AgentConfigPlan,
    subs: &'a [crate::model::SubscriptionAccount],
) -> PlanCtx<'a> {
    PlanCtx {
        plan,
        subscriptions: subs,
    }
}

/// Write an agent's config with a clone of `plan` carrying the live gateway
/// port. Returns the agent's confirmation message.
pub fn setup_copy(
    app: &AppState,
    agent_id: &str,
    plan: &crate::model::AgentConfigPlan,
) -> Result<String, String> {
    let mut copy = plan.clone();
    copy.gateway_port = gateway_port(app);
    let subs = app.subs();
    let ctx = plan_ctx(app, &copy, &subs);
    agents::setup(agent_id, &ctx)
}

/// Rewrite every enabled agent's config after persisted state changed, so
/// generated files carry the new limits/modalities/reasoning levels
/// immediately. Returns per-agent failures; empty means all configs are up to
/// date. Called by `state` after subscription save/delete — kept one-way
/// (`state -> ops -> agents`) by living below `state` in the dependency order.
pub fn refresh_enabled_agent_configs(app: &AppState) -> Vec<String> {
    let mut errors = Vec::new();
    for plan in app.plans().iter().filter(|p| p.enabled) {
        if let Err(e) = setup_copy(app, &plan.agent_id, plan) {
            errors.push(format!("{}: {}", plan.agent_id, e));
        }
    }
    errors
}

/// Suffix helper: append "（以下 Agent 配置刷新失败: …）" when regenerating
/// enabled agent configs failed.
pub fn with_refreshed_agents(app: &AppState, msg: String) -> String {
    let errors = refresh_enabled_agent_configs(app);
    if errors.is_empty() {
        msg
    } else {
        format!("{}（以下 Agent 配置刷新失败: {}）", msg, errors.join("；"))
    }
}