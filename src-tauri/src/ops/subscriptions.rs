//! Subscription account operations: CRUD and per-model capability editing.
//! All routing-state mutation goes through `AppState::with_routing_mut` /
//! `edit_sub`; snapshot shaping lives in `crate::snapshot` and quota fetching
//! in `ops::quota`.

use super::common::{edit_and_save_sub, refresh_enabled_agent_configs};
use crate::model::{QuotaMode, SubscriptionAccount, WireProtocol};
use crate::net_guard::validate_http_endpoint_url;
use crate::providers::Provider;
use crate::state::AppState;

fn validate_http_endpoint(raw: &str, label: &str) -> Result<(), String> {
    validate_http_endpoint_url(raw, label)
}

#[allow(clippy::too_many_arguments)]
pub fn save_subscription(
    app: &AppState,
    sub_id: &str,
    provider_id: &str,
    name: &str,
    endpoint: &str,
    quota_endpoint: &str,
    api_key: &str,
    team_id: &str,
    project_id: &str,
    refresh_minutes: i32,
    quota_mode_str: &str,
    protocol_str: &str,
    show_in_floating: bool,
) -> (Option<String>, String) {
    let prov = app.provider_for(provider_id);
    if prov.is_none() && provider_id != "custom" {
        return (
            None,
            crate::i18n::app_tf(app, "subs.unknownProvider", &[("id", provider_id)]),
        );
    }
    if let Err(e) = validate_http_endpoint(endpoint, "Endpoint") {
        return (None, format!("⚠ {}", e));
    }
    if let Err(e) = validate_http_endpoint(quota_endpoint, "额度接口") {
        return (None, format!("⚠ {}", e));
    }
    let refresh_clamped = refresh_minutes.clamp(1, 10_080);
    let prov_desc = prov.as_ref().map(|p| p.descriptor());
    let mut resolved_mode = QuotaMode::from_str(quota_mode_str);
    if quota_mode_str != "window" && quota_mode_str != "balance" && quota_mode_str != "none" {
        resolved_mode = prov_desc
            .as_ref()
            .map(|d| QuotaMode::from_str(&d.quota_mode))
            .unwrap_or(QuotaMode::Balance);
    }
    let protocol_trimmed = protocol_str.trim();
    let protocol = if protocol_trimmed == "__default__" {
        resolve_protocol_label("", prov.as_deref())
    } else {
        resolve_protocol_label(protocol_trimmed, prov.as_deref())
    };

    let locale = crate::i18n::resolve_locale(app);
    let db_guard = match app.db.lock() {
        Ok(g) => g,
        Err(_) => {
            return (
                None,
                format!("⚠ {}", crate::i18n::t(locale, "common.dbLockError")),
            )
        }
    };
    let Some((saved_sub, toast)) =
        app.with_routing_mut(|subs, _| match subs.iter_mut().find(|s| s.id == sub_id) {
            Some(s) => {
                let prev_mode = s.quota_mode;
                let provider_changed = s.provider_id != provider_id;
                let prev_endpoint = s.endpoint.clone();
                let prev_quota_endpoint = s.quota_endpoint.clone();
                s.provider_id = provider_id.to_string();
                s.name = if name.trim().is_empty() {
                    prov_desc
                        .as_ref()
                        .map(|d| d.display_name.clone())
                        .unwrap_or_else(|| provider_id.into())
                } else {
                    name.trim().to_string()
                };
                if !protocol_trimmed.is_empty() || provider_changed {
                    s.protocol = protocol.clone();
                }
                let trimmed_ep = endpoint.trim();
                // When the provider changes, an endpoint carried over unchanged from
                // the previous provider (or left blank) must fall back to the new
                // provider's default rather than keep routing to the old host.
                s.endpoint = if let Some(p) = prov.as_ref() {
                    let new_default = p.default_endpoint_for_mode(resolved_mode);
                    let mode_changed_default = !provider_changed
                        && prev_mode != resolved_mode
                        && trimmed_ep == p.default_endpoint_for_mode(prev_mode)
                        && !new_default.is_empty();
                    let use_new_default = trimmed_ep.is_empty()
                        || (provider_changed && trimmed_ep == prev_endpoint)
                        || mode_changed_default;
                    if use_new_default {
                        new_default
                    } else {
                        trimmed_ep.to_string()
                    }
                } else {
                    trimmed_ep.to_string()
                };
                let trimmed_quota_ep = quota_endpoint.trim();
                // Quota endpoints are provider-specific; clear a stale custom one on switch.
                s.quota_endpoint =
                    if provider_changed && trimmed_quota_ep == prev_quota_endpoint {
                        String::new()
                    } else {
                        trimmed_quota_ep.to_string()
                    };
                // Switching providers must never carry the old vendor's API key over.
                if provider_changed {
                    s.api_key = api_key.trim().to_string();
                    if !s.api_key.is_empty() {
                        s.key_unavailable = false;
                    }
                } else if !api_key.trim().is_empty() {
                    // Empty API key on edit preserves the existing stored secret (matches redacted snapshot).
                    s.api_key = api_key.trim().to_string();
                    s.key_unavailable = false;
                }
                s.team_id = team_id.trim().to_string();
                s.project_id = project_id.trim().to_string();
                s.quota_mode = resolved_mode;
                if resolved_mode == QuotaMode::None {
                    s.windows.clear();
                    s.balance_text.clear();
                    s.metrics.clear();
                    s.quota_snapshot = None;
                } else if provider_changed {
                    // Quota data belongs to the previous provider; force a fresh fetch.
                    s.windows.clear();
                    s.balance_text.clear();
                    s.metrics.clear();
                    s.quota_snapshot = None;
                    s.last_quota_refresh_text.clear();
                }
                s.refresh_interval_minutes = refresh_clamped;
                s.show_in_floating = show_in_floating;
                let snap = s.clone();
                let toast = crate::i18n::tf(locale, "subs.updatedOk", &[("name", &snap.name)]);
                (snap, toast)
            }
            None => {
                let id = format!(
                    "{}_{}",
                    provider_id,
                    &uuid::Uuid::new_v4().simple().to_string()[..6]
                );
                let acc = SubscriptionAccount {
                    id: id.clone(),
                    provider_id: provider_id.to_string(),
                    name: if name.trim().is_empty() {
                        prov_desc
                            .as_ref()
                            .map(|d| d.display_name.clone())
                            .unwrap_or_else(|| provider_id.into())
                    } else {
                        name.trim().to_string()
                    },
                    protocol,
                    endpoint: if endpoint.trim().is_empty() {
                        prov.as_ref()
                            .map(|p| p.default_endpoint_for_mode(resolved_mode))
                            .unwrap_or_default()
                    } else {
                        endpoint.trim().to_string()
                    },
                    quota_endpoint: quota_endpoint.trim().to_string(),
                    api_key: api_key.trim().to_string(),
                    team_id: team_id.trim().to_string(),
                    project_id: project_id.trim().to_string(),
                    quota_mode: resolved_mode,
                    refresh_interval_minutes: refresh_clamped,
                    show_in_floating,
                    ..Default::default()
                };
                let toast = crate::i18n::tf(locale, "subs.addedOk", &[("name", &acc.name)]);
                subs.push(acc.clone());
                (acc, toast)
            }
        })
    else {
        return (
            None,
            format!("⚠ {}", crate::i18n::t(locale, "common.stateLockError")),
        );
    };

    if let Err(e) = db_guard.save_subscription(&saved_sub) {
        crate::logger::warn("providerdock.db", &format!("保存订阅失败: {}", e));
        // Persist failed: reload router state from disk so UI never shows unsaved edits.
        drop(db_guard);
        app.reload_from_db();
        app.emit_subscriptions_updated();
        return (
            None,
            crate::i18n::tf(locale, "subs.saveDiskFailed", &[("error", &e.to_string())]),
        );
    }
    drop(db_guard);
    let mut final_toast = toast;
    let agent_errs = refresh_enabled_agent_configs(app);
    if !agent_errs.is_empty() {
        let joined = agent_errs.join("；");
        final_toast = crate::i18n::app_tf(
            app,
            "common.refreshAgentsSuffix",
            &[("msg", &final_toast), ("errors", &joined)],
        );
    }
    app.emit_subscriptions_updated();
    app.notify_sync_dirty();
    (Some(saved_sub.id), final_toast)
}

/// Save an account, then query its quota immediately when it has a usable key.
/// Returns the UI envelope (`id` plus toast text).
#[allow(clippy::too_many_arguments)]
pub async fn save_subscription_account(
    app: &AppState,
    sub_id: &str,
    provider_id: &str,
    name: &str,
    endpoint: &str,
    quota_endpoint: &str,
    api_key: &str,
    team_id: &str,
    project_id: &str,
    refresh_minutes: i32,
    quota_mode: &str,
    protocol: &str,
    show_in_floating: bool,
) -> serde_json::Value {
    let (id, toast) = save_subscription(
        app,
        sub_id,
        provider_id,
        name,
        endpoint,
        quota_endpoint,
        api_key,
        team_id,
        project_id,
        refresh_minutes,
        quota_mode,
        protocol,
        show_in_floating,
    );
    if let Some(new_id) = id.as_ref() {
        if let Some(sub) = app.find_sub(new_id) {
            if !sub.api_key.trim().is_empty() && sub.quota_mode != QuotaMode::None {
                let _ = crate::ops::quota::fetch_quota_for(app, &sub).await;
            }
        }
    }
    serde_json::json!({"id": id, "toast": toast})
}

pub fn move_subscription(app: &AppState, from: usize, to: usize) -> Result<String, String> {
    let locale = crate::i18n::resolve_locale(app);
    let db = app.db.lock().map_err(|_| {
        crate::i18n::tf(
            locale,
            "subs.saveOrderFailed",
            &[("error", &crate::i18n::t(locale, "common.dbLockError"))],
        )
    })?;
    let Some((name, ordered_ids, previous)) = app
        .with_routing_mut(|subs, _| {
            if from >= subs.len() || to >= subs.len() || from == to {
                return None;
            }
            let previous = subs.clone();
            let moved = subs.remove(from);
            let name = moved.name.clone();
            subs.insert(to, moved);
            let ids: Vec<String> = subs.iter().map(|s| s.id.clone()).collect();
            Some((name, ids, previous))
        })
        .flatten()
    else {
        return Ok(String::new());
    };
    if let Err(e) = db.save_subscription_order(&ordered_ids) {
        crate::logger::warn("providerdock.db", &format!("保存订阅排序失败: {}", e));
        let _ = app.with_routing_mut(|subs, _| *subs = previous);
        return Err(crate::i18n::app_tf(
            app,
            "subs.saveOrderFailed",
            &[("error", &e.to_string())],
        ));
    }
    drop(db);
    app.emit_subscriptions_updated();
    app.notify_sync_dirty();
    Ok(crate::i18n::app_tf(
        app,
        "subs.reorderedOk",
        &[("name", &name)],
    ))
}

pub fn toggle_subscription_floating(app: &AppState, sub_id: &str) -> String {
    let Some(previous) = app.find_sub(sub_id) else {
        return String::new();
    };
    let Some(updated) = app.edit_sub(sub_id, |s| {
        s.show_in_floating = !s.show_in_floating;
        s.clone()
    }) else {
        return String::new();
    };
    let restore = |app: &AppState| {
        let _ = app.with_routing_mut(|subs, _| {
            if let Some(slot) = subs.iter_mut().find(|s| s.id == sub_id) {
                *slot = previous.clone();
            }
        });
    };
    let locale = crate::i18n::resolve_locale(app);
    let db = match app.db.lock() {
        Ok(g) => g,
        Err(_) => {
            restore(app);
            return crate::i18n::tf(
                locale,
                "subs.saveFailed",
                &[("error", &crate::i18n::t(locale, "common.dbLockError"))],
            );
        }
    };
    if let Err(e) = db.save_subscription(&updated) {
        crate::logger::warn("providerdock.db", &format!("保存悬浮窗设置失败: {}", e));
        restore(app);
        drop(db);
        return crate::i18n::tf(locale, "subs.saveFailed", &[("error", &e.to_string())]);
    }
    drop(db);
    app.emit_subscriptions_updated();
    app.notify_sync_dirty();
    if updated.show_in_floating {
        crate::i18n::app_tf(app, "subs.floatShown", &[("name", &updated.name)])
    } else {
        crate::i18n::app_tf(app, "subs.floatHidden", &[("name", &updated.name)])
    }
}

pub fn delete_subscription(app: &AppState, sub_id: &str) -> String {
    let locale = crate::i18n::resolve_locale(app);
    let db = match app.db.lock() {
        Ok(g) => g,
        Err(_) => {
            return crate::i18n::tf(
                locale,
                "subs.deleteFailed",
                &[("error", &crate::i18n::t(locale, "common.dbLockError"))],
            )
        }
    };
    let Some((name, changed_plans)) = app
        .with_routing_mut(|subs, plans| {
            let pos = subs.iter().position(|s| s.id == sub_id)?;
            let name = subs.remove(pos).name;
            let mut changed = vec![];
            for plan in plans.iter_mut() {
                let before = plan.bindings.len();
                plan.bindings.retain(|b| b.sub_id != sub_id);
                let mut dirty = plan.bindings.len() != before;
                if plan.default_binding.sub_id == sub_id {
                    plan.default_binding = plan.bindings.first().cloned().unwrap_or_default();
                    dirty = true;
                }
                if dirty {
                    changed.push(plan.clone());
                }
            }
            Some((name, changed))
        })
        .flatten()
    else {
        return String::new();
    };
    let mut persist_err: Option<String> = None;
    if let Err(e) = db.delete_subscription(sub_id) {
        crate::logger::warn("providerdock.db", &format!("删除订阅失败: {}", e));
        persist_err = Some(format!("删除订阅失败: {}", e));
    } else {
        for plan in &changed_plans {
            if let Err(e) = db.save_agent_plan(plan) {
                crate::logger::warn("providerdock.db", &format!("保存 Agent 绑定失败: {}", e));
                persist_err = Some(format!("保存 Agent 绑定失败: {}", e));
                break;
            }
        }
    }
    drop(db);
    if let Some(err) = persist_err {
        // Reload from disk so in-memory state matches whatever actually persisted.
        app.reload_from_db();
        app.emit_subscriptions_updated();
        return crate::i18n::app_tf(
            app,
            "subs.deletedPartial",
            &[("name", &name), ("error", &err)],
        );
    }
    let agent_errs = refresh_enabled_agent_configs(app);
    app.emit_subscriptions_updated();
    app.notify_sync_dirty();
    let msg = crate::i18n::app_tf(app, "subs.deletedOk", &[("name", &name)]);
    if agent_errs.is_empty() {
        msg
    } else {
        let joined = agent_errs.join("；");
        crate::i18n::app_tf(
            app,
            "common.refreshAgentsSuffix",
            &[("msg", &msg), ("errors", &joined)],
        )
    }
}

/// Fetch the subscription's remote `/models` list and cache it for UI use.
pub async fn fetch_remote_models(app: &AppState, sub_id: &str) -> Result<String, String> {
    let sub = app
        .find_sub(sub_id)
        .ok_or_else(|| crate::i18n::app_t(app, "common.unknownSub"))?;
    let models = super::remote_models::fetch_remote_models(&sub).await?;
    let count = models.len();
    if let Ok(mut cache) = app.fetched_models.lock() {
        cache.insert(sub_id.to_string(), models);
    }
    Ok(crate::i18n::app_tf(
        app,
        "subs.fetchedModelsOk",
        &[("count", &count.to_string())],
    ))
}

/// 订阅池信号图标使用的单条探测结果。
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionSignal {
    pub sub_id: String,
    pub ok: bool,
    pub message: String,
    pub latency_ms: u64,
    pub http_status: Option<u16>,
}

/// 探测全部已保存订阅的服务器响应状态，供订阅池信号图标展示。
pub async fn probe_subscription_signals(app: &AppState) -> Vec<SubscriptionSignal> {
    use futures_util::stream::{self, StreamExt};

    let subs = app.subs();
    stream::iter(subs)
        .map(|sub| async move {
            let result = super::remote_models::probe_remote_status(&sub).await;
            SubscriptionSignal {
                sub_id: sub.id,
                ok: result.ok,
                message: result.message,
                latency_ms: result.latency_ms,
                http_status: result.http_status,
            }
        })
        .buffer_unordered(4)
        .collect()
        .await
}

/// 用对话框里尚未保存的填写内容探测上游连通性。
/// 编辑已有订阅且 Token 留空时，沿用已保存的密钥（切换平台后必须重新填写）。
#[allow(clippy::too_many_arguments)]
pub async fn test_subscription_connection(
    app: &AppState,
    sub_id: &str,
    provider_id: &str,
    endpoint: &str,
    api_key: &str,
    quota_mode_str: &str,
    protocol_str: &str,
) -> super::remote_models::ConnectionTestResult {
    match draft_subscription_for_probe(
        app,
        sub_id,
        provider_id,
        endpoint,
        api_key,
        quota_mode_str,
        protocol_str,
    ) {
        Ok(sub) => super::remote_models::probe_remote_connection(&sub).await,
        Err(message) => super::remote_models::ConnectionTestResult {
            ok: false,
            message,
            latency_ms: 0,
            http_status: None,
        },
    }
}

fn draft_subscription_for_probe(
    app: &AppState,
    sub_id: &str,
    provider_id: &str,
    endpoint: &str,
    api_key: &str,
    quota_mode_str: &str,
    protocol_str: &str,
) -> Result<SubscriptionAccount, String> {
    let prov = app.provider_for(provider_id);
    if prov.is_none() && provider_id != "custom" {
        return Err(format!("未知的 Provider: {}", provider_id));
    }
    validate_http_endpoint(endpoint, "Endpoint")?;
    let prov_desc = prov.as_ref().map(|p| p.descriptor());
    let mut resolved_mode = QuotaMode::from_str(quota_mode_str);
    if quota_mode_str != "window" && quota_mode_str != "balance" && quota_mode_str != "none" {
        resolved_mode = prov_desc
            .as_ref()
            .map(|d| QuotaMode::from_str(&d.quota_mode))
            .unwrap_or(QuotaMode::Balance);
    }
    let protocol_trimmed = protocol_str.trim();
    let protocol = if protocol_trimmed == "__default__" {
        resolve_protocol_label("", prov.as_deref())
    } else {
        resolve_protocol_label(protocol_trimmed, prov.as_deref())
    };

    let existing = if sub_id.trim().is_empty() {
        None
    } else {
        app.find_sub(sub_id)
    };
    let provider_changed = existing
        .as_ref()
        .is_some_and(|s| s.provider_id != provider_id);
    let resolved_key = if !api_key.trim().is_empty() {
        api_key.trim().to_string()
    } else if let Some(saved) = existing.as_ref() {
        if provider_changed {
            String::new()
        } else {
            saved.api_key.clone()
        }
    } else {
        String::new()
    };

    let trimmed_ep = endpoint.trim();
    let resolved_endpoint = if let Some(p) = prov.as_ref() {
        if trimmed_ep.is_empty() {
            p.default_endpoint_for_mode(resolved_mode)
        } else {
            trimmed_ep.to_string()
        }
    } else {
        trimmed_ep.to_string()
    };

    Ok(SubscriptionAccount {
        id: sub_id.to_string(),
        provider_id: provider_id.to_string(),
        protocol,
        endpoint: resolved_endpoint,
        api_key: resolved_key,
        quota_mode: resolved_mode,
        ..Default::default()
    })
}

pub async fn search_models_dev_candidates(
    app: &AppState,
    sub_id: &str,
    model_id: &str,
) -> Result<Vec<crate::modelsdev::ModelsDevCandidate>, String> {
    if let Err(err) = app.models_dev.ensure_fresh().await {
        if app.models_dev.cached_count() == 0 {
            return Err(crate::i18n::app_tf(
                app,
                "subs.modelsDevFetchFailed",
                &[("error", &err)],
            ));
        }
    }
    let provider_id = app
        .find_sub(sub_id)
        .map(|s| s.provider_id)
        .unwrap_or_default();
    Ok(app.models_dev.search_candidates(&provider_id, model_id, 30))
}

pub async fn apply_models_dev_candidate(
    app: &AppState,
    sub_id: &str,
    model_id: &str,
    matched_provider: &str,
    matched_model_id: &str,
) -> String {
    let Some(found) = app
        .models_dev
        .lookup_exact(matched_provider, matched_model_id)
    else {
        let label = format!("{} / {}", matched_provider, matched_model_id);
        return crate::i18n::app_tf(app, "subs.modelsDevNotFound", &[("label", &label)]);
    };
    let res = edit_and_save_sub(app, sub_id, true, |sub| {
        let m = sub.models.iter_mut().find(|m| m.id == model_id)?;
        let mut next = found.clone();
        next.id = std::mem::take(&mut m.id);
        next.display_name = std::mem::take(&mut m.display_name);
        *m = next;
        Some(())
    });
    match res {
        Err(e) => format!("⚠ {}", e),
        Ok(Some(Some(()))) => {
            let matched_label = if matched_provider.is_empty() {
                matched_model_id.to_string()
            } else {
                format!("{} / {}", matched_provider, matched_model_id)
            };
            super::common::with_refreshed_agents(
                app,
                crate::i18n::app_tf(
                    app,
                    "subs.modelsDevSynced",
                    &[("model", model_id), ("matched", &matched_label)],
                ),
            )
        }
        Ok(Some(None)) | Ok(None) => String::new(),
    }
}

pub async fn enrich_model_from_models_dev(app: &AppState, sub_id: &str, model_id: &str) -> String {
    if let Err(err) = app.models_dev.ensure_fresh().await {
        if app.models_dev.cached_count() == 0 {
            return crate::i18n::app_tf(app, "subs.modelsDevFetchFailed", &[("error", &err)]);
        }
    }
    let res = edit_and_save_sub(app, sub_id, true, |sub| {
        let m = sub.models.iter_mut().find(|m| m.id == model_id)?;
        Some(app.models_dev.enrich_for_provider(&sub.provider_id, m))
    });
    match res {
        Err(e) => format!("⚠ {}", e),
        Ok(Some(Some(Some((matched_prov, matched_id))))) => {
            let matched_label = if matched_prov.is_empty() {
                matched_id
            } else {
                format!("{} / {}", matched_prov, matched_id)
            };
            super::common::with_refreshed_agents(
                app,
                crate::i18n::app_tf(
                    app,
                    "subs.modelsDevSynced",
                    &[("model", model_id), ("matched", &matched_label)],
                ),
            )
        }
        Ok(Some(Some(None))) => {
            crate::i18n::app_tf(app, "subs.modelsDevNotFound", &[("label", model_id)])
        }
        Ok(Some(None)) | Ok(None) => String::new(),
    }
}

pub fn update_model_limits(
    app: &AppState,
    sub_id: &str,
    model_id: &str,
    ctx_k: i32,
    out_k: i32,
) -> String {
    let ctx_clamped = ctx_k.clamp(1, 100_000);
    let out_clamped = out_k.clamp(1, 100_000);
    let hit = match edit_and_save_sub(app, sub_id, true, |sub| {
        if let Some(m) = sub.models.iter_mut().find(|m| m.id == model_id) {
            m.context_limit_k = ctx_clamped;
            m.max_output_tokens_k = out_clamped;
            true
        } else {
            false
        }
    }) {
        Ok(Some(hit)) => hit,
        Ok(None) => false,
        Err(e) => return format!("⚠ {}", e),
    };
    if hit {
        super::common::with_refreshed_agents(
            app,
            crate::i18n::app_tf(app, "subs.modelLimitsUpdated", &[("model", model_id)]),
        )
    } else {
        String::new()
    }
}

/// 更新模型的显示名称（空字符串表示恢复为默认，即回退展示模型 ID）。
pub fn update_model_display_name(
    app: &AppState,
    sub_id: &str,
    model_id: &str,
    display_name: &str,
) -> String {
    let shown = match edit_and_save_sub(app, sub_id, true, |sub| {
        let m = sub.models.iter_mut().find(|m| m.id == model_id)?;
        m.display_name = display_name.trim().to_string();
        Some(if m.display_name.is_empty() {
            model_id.to_string()
        } else {
            m.display_name.clone()
        })
    }) {
        Ok(Some(shown)) => shown,
        Ok(None) => None,
        Err(e) => return format!("⚠ {}", e),
    };
    match shown {
        Some(name) => super::common::with_refreshed_agents(
            app,
            crate::i18n::app_tf(app, "subs.modelDisplayNameUpdated", &[("name", &name)]),
        ),
        None => String::new(),
    }
}

pub fn toggle_model_modality(
    app: &AppState,
    sub_id: &str,
    model_id: &str,
    modality: &str,
) -> String {
    let hit = match edit_and_save_sub(app, sub_id, true, |sub| {
        if let Some(m) = sub.models.iter_mut().find(|m| m.id == model_id) {
            if let Some(pos) = m.input_modalities.iter().position(|x| x == modality) {
                if m.input_modalities.len() > 1 {
                    m.input_modalities.remove(pos);
                }
            } else {
                m.input_modalities.push(modality.to_string());
            }
            m.input_modalities =
                crate::agents::config_io::normalize_input_modalities(&m.input_modalities);
            true
        } else {
            false
        }
    }) {
        Ok(Some(hit)) => hit,
        Ok(None) => false,
        Err(e) => return format!("⚠ {}", e),
    };
    if hit {
        super::common::with_refreshed_agents(
            app,
            crate::i18n::app_tf(app, "subs.modelModalityUpdated", &[("model", model_id)]),
        )
    } else {
        String::new()
    }
}

pub fn toggle_model_reasoning(app: &AppState, sub_id: &str, model_id: &str, level: &str) -> String {
    let hit = match edit_and_save_sub(app, sub_id, true, |sub| {
        if let Some(m) = sub.models.iter_mut().find(|m| m.id == model_id) {
            if let Some(pos) = m.reasoning_levels.iter().position(|x| x == level) {
                m.reasoning_levels.remove(pos);
            } else {
                m.reasoning_levels.push(level.to_string());
            }
            m.reasoning_levels =
                crate::agents::config_io::normalize_reasoning_levels(&m.reasoning_levels);
            true
        } else {
            false
        }
    }) {
        Ok(Some(hit)) => hit,
        Ok(None) => false,
        Err(e) => return format!("⚠ {}", e),
    };
    if hit {
        super::common::with_refreshed_agents(
            app,
            crate::i18n::app_tf(app, "subs.modelReasoningUpdated", &[("model", model_id)]),
        )
    } else {
        String::new()
    }
}

/// Add/remove model bindings for a subscription across all agents.
pub fn add_models_to_sub(app: &AppState, sub_id: &str, model_ids: &[String]) -> String {
    let cached_specs: Vec<crate::model::ModelSpec> = app
        .fetched_models
        .lock()
        .ok()
        .and_then(|cache| cache.get(sub_id).cloned())
        .unwrap_or_default();
    let res = edit_and_save_sub(app, sub_id, true, |sub| {
        let mut added = 0;
        for mid in model_ids {
            if sub.models.iter().any(|m| m.id == *mid) {
                continue;
            }
            let spec = cached_specs
                .iter()
                .find(|m| m.id == *mid)
                .cloned()
                .or_else(|| {
                    app.models_dev
                        .lookup_for_provider(&sub.provider_id, mid)
                        .map(|(_, mut sp)| {
                            sp.id = mid.clone();
                            sp
                        })
                })
                .unwrap_or_else(|| crate::model::ModelSpec::new(mid, 200, 16, &["text"], &[]));
            sub.models.push(spec);
            added += 1;
        }
        (sub.name.clone(), added)
    });
    match res {
        Ok(Some((sub_name, added))) if added > 0 => crate::i18n::app_tf(
            app,
            "subs.modelsAdded",
            &[("name", &sub_name), ("count", &added.to_string())],
        ),
        Ok(_) => String::new(),
        Err(e) => format!("⚠ {}", e),
    }
}

pub fn remove_models_from_sub(app: &AppState, sub_id: &str, model_ids: &[String]) -> String {
    if model_ids.is_empty() {
        return String::new();
    }
    let res = edit_and_save_sub(app, sub_id, true, |sub| {
        let before = sub.models.len();
        let mut last_removed = String::new();
        sub.models.retain(|m| {
            if model_ids.contains(&m.id) {
                last_removed = m.id.clone();
                false
            } else {
                true
            }
        });
        let removed = before - sub.models.len();
        (sub.name.clone(), removed, last_removed)
    });
    let (sub_name, removed, last_removed) = match res {
        Ok(Some(v)) => v,
        Ok(None) => return String::new(),
        Err(e) => return format!("⚠ {}", e),
    };
    if removed == 0 {
        return String::new();
    }
    let mut persist_errs: Vec<String> = Vec::new();
    let db_guard = match app.db.lock() {
        Ok(g) => Some(g),
        Err(_) => {
            persist_errs.push("数据库锁异常".to_string());
            None
        }
    };
    let changed_plans = app
        .with_routing_mut(|_, plans| {
            let mut changed_out = vec![];
            for plan in plans.iter_mut() {
                let mut changed = false;
                plan.bindings.retain(|b| {
                    let hit = b.sub_id == sub_id && model_ids.contains(&b.model_id);
                    if hit {
                        changed = true;
                    }
                    !hit
                });
                if plan.default_binding.sub_id == sub_id
                    && model_ids.contains(&plan.default_binding.model_id)
                {
                    plan.default_binding = plan.bindings.first().cloned().unwrap_or_default();
                    changed = true;
                }
                if changed {
                    changed_out.push(plan.clone());
                }
            }
            changed_out
        })
        .unwrap_or_default();
    if let Some(db) = db_guard {
        for plan in &changed_plans {
            if let Err(e) = db.save_agent_plan(plan) {
                let msg = format!("保存 Agent 绑定失败: {}", e);
                crate::logger::warn("providerdock.db", &msg);
                persist_errs.push(msg);
            }
        }
    }
    let msg = if removed == 1 {
        crate::i18n::app_tf(
            app,
            "subs.modelRemovedOne",
            &[("name", &sub_name), ("model", &last_removed)],
        )
    } else {
        crate::i18n::app_tf(
            app,
            "subs.modelsRemovedMany",
            &[("name", &sub_name), ("count", &removed.to_string())],
        )
    };
    let msg = super::common::with_refreshed_agents(app, msg);
    if persist_errs.is_empty() {
        msg
    } else {
        format!("⚠ {}（{}）", msg, persist_errs.join("；"))
    }
}

pub fn remote_catalog_for_sub(app: &AppState, sub_id: &str) -> Vec<String> {
    app.fetched_models
        .lock()
        .ok()
        .and_then(|cache| {
            cache
                .get(sub_id)
                .map(|list| list.iter().map(|m| m.id.clone()).collect())
        })
        .unwrap_or_default()
}

// ---------- subscription model/capability helpers ----------

fn resolve_protocol_label(p: &str, prov: Option<&dyn Provider>) -> String {
    let p = p.trim();
    if p == "openai-completions" {
        return WireProtocol::OpenAiChat.display_label().into();
    }
    if p == "openai-responses" {
        return WireProtocol::OpenAiResponses.display_label().into();
    }
    if p == "anthropic-messages" {
        return WireProtocol::Anthropic.display_label().into();
    }
    if !p.is_empty() {
        return p.to_string();
    }
    match prov {
        Some(prov) => prov.descriptor().supported_protocols.join(" / "),
        None => WireProtocol::OpenAiChat.display_label().into(),
    }
}
