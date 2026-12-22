//! Helpers shared across the ops submodules: state persistence primitives and
//! the agent-config regeneration hook.

use crate::agents::{self, PlanCtx};
use crate::settings;
use crate::state::AppState;

/// The gateway routing port in effect: the persisted setting when valid,
/// else the default. `set_gateway_port` keeps the persisted value and the
/// runtime atomic in sync, so the setting is the single source of truth.
pub fn gateway_port(app: &AppState) -> u16 {
    settings::gateway_port(app)
}

/// Atomically mutate one agent plan and persist it under `db.lock()` ->
/// `router.write()`, mirroring [`edit_and_save_sub`]: the mutation runs against
/// the live in-memory plan (never a stale clone), so concurrent writers such as
/// the cloud-sync apply loop can never be silently reverted by a lost update.
///
/// The closure receives the live subscription list and the plan slot while both
/// locks are held: it must only read `subs` and mutate the passed plan, never
/// call back into `AppState` (that would re-enter the locks and deadlock).
/// Return values:
/// - `Ok(Some(out))` — plan mutated; it is persisted and the seam returns the
///   saved plan together with `out`.
/// - `Ok(None)` — no change; nothing is written and the seam returns `None`.
/// - `Err(msg)` — the in-memory plan is restored untouched and `msg` is
///   returned.
///
/// File side effects (config regeneration, `agents::restore`, ...) must run
/// after the seam returns, using the returned saved plan; on failure the caller
/// is responsible for rolling its own field back through a second seam call.
pub fn edit_and_save_plan<R>(
    app: &AppState,
    agent_id: &str,
    notify_sync: bool,
    f: impl FnOnce(
        &[crate::model::SubscriptionAccount],
        &mut crate::model::AgentConfigPlan,
    ) -> Result<Option<R>, String>,
) -> Result<Option<(crate::model::AgentConfigPlan, R)>, String> {
    let locale = crate::i18n::resolve_locale(app);
    let db = match app.db.lock() {
        Ok(g) => g,
        Err(_) => {
            let msg = format!(
                "更新 Agent 方案 {} 失败: {}",
                agent_id,
                crate::i18n::t(locale, "common.dbLockError")
            );
            crate::logger::warn("providerdock.storage", &msg);
            return Err(msg);
        }
    };
    let outcome = app.with_routing_mut(|subs, plans| {
        let Some(slot) = plans.iter_mut().find(|p| p.agent_id == agent_id) else {
            return Some(Err(crate::i18n::t(locale, "common.unknownAgent")));
        };
        let previous = slot.clone();
        match f(subs, slot) {
            Err(msg) => {
                *slot = previous;
                Some(Err(msg))
            }
            Ok(None) => {
                *slot = previous;
                Some(Ok(None))
            }
            Ok(Some(out)) => {
                let saved = slot.clone();
                match db.save_agent_plan(&saved) {
                    Err(e) => {
                        *slot = previous;
                        let msg = format!("保存 Agent 方案 {} 失败: {}", agent_id, e);
                        crate::logger::warn("providerdock.storage", &msg);
                        Some(Err(msg))
                    }
                    Ok(()) => Some(Ok(Some((saved, out)))),
                }
            }
        }
    });
    match outcome {
        // Outer `None`: the router lock was poisoned.
        None => {
            let msg = format!("更新 Agent 方案 {} 失败: 路由状态锁异常", agent_id);
            crate::logger::warn("providerdock.storage", &msg);
            Err(msg)
        }
        // Inner `None`: the agent has no plan row.
        Some(None) => Err(crate::i18n::app_t(app, "common.unknownAgent")),
        Some(Some(Err(msg))) => Err(msg),
        Some(Some(Ok(None))) => Ok(None),
        Some(Some(Ok(Some((saved, out))))) => {
            drop(db);
            if notify_sync {
                app.notify_sync_dirty();
            }
            Ok(Some((saved, out)))
        }
    }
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
        let joined = errors.join("；");
        crate::i18n::app_tf(
            app,
            "common.refreshAgentsSuffix",
            &[("msg", &msg), ("errors", &joined)],
        )
    }
}