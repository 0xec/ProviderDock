use crate::gateway::Gateway;
use crate::model::*;
use crate::modelsdev::ModelsDev;
use crate::providers::{self, Provider, QuotaFetchCtx};
use crate::quota;
use crate::storage::Db;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use tauri::Emitter;

pub struct RouterState {
    pub subs: Vec<SubscriptionAccount>,
    pub plans: Vec<AgentConfigPlan>,
}

pub struct AppInner {
    pub db: Mutex<Db>,
    pub gateway: Arc<Gateway>,
    pub models_dev: Arc<ModelsDev>,
    pub router: RwLock<RouterState>,
    pub fetched_models: Mutex<HashMap<String, Vec<String>>>,
    pub app_handle: OnceLock<tauri::AppHandle>,
}

pub type AppState = Arc<AppInner>;

impl AppInner {
    pub fn new() -> AppState {
        let db = Db::open().expect("failed to open database");
        let subs = db.load_subscriptions().unwrap_or_default();
        let mut plans = db.load_agent_plans().unwrap_or_default();

        // Ensure every registered Agent has a plan row (even when upgrading an existing DB).
        for ag in crate::agents::registry().all() {
            let ag_id = ag.id();
            if !plans.iter().any(|p| p.agent_id == ag_id) {
                let plan = AgentConfigPlan {
                    agent_id: ag_id.to_string(),
                    enabled: false,
                    route_mode: "proxy".into(),
                    gateway_port: 18080,
                    bindings: vec![],
                    default_binding: AgentBinding::default(),
                    env: Default::default(),
                };
                let _ = db.save_agent_plan(&plan);
                plans.push(plan);
            }
        }

        let db = Mutex::new(db);
        let models_dev = Arc::new(ModelsDev::new());
        let gateway = Gateway::new();
        Arc::new(Self {
            db,
            gateway,
            models_dev,
            router: RwLock::new(RouterState { subs, plans }),
            fetched_models: Mutex::new(HashMap::new()),
            app_handle: OnceLock::new(),
        })
    }

    #[cfg(test)]
    pub fn new_in_memory(subs: Vec<SubscriptionAccount>, plans: Vec<AgentConfigPlan>) -> AppState {
        let db = Mutex::new(Db::open_in_memory().expect("in-memory db"));
        let models_dev = Arc::new(ModelsDev::new());
        let gateway = Gateway::new();
        Arc::new(Self {
            db,
            gateway,
            models_dev,
            router: RwLock::new(RouterState { subs, plans }),
            fetched_models: Mutex::new(HashMap::new()),
            app_handle: OnceLock::new(),
        })
    }

    pub fn set_app_handle(&self, handle: tauri::AppHandle) {
        let _ = self.app_handle.set(handle);
    }

    pub fn subs(&self) -> Vec<SubscriptionAccount> {
        self.router
            .read()
            .map(|r| r.subs.clone())
            .unwrap_or_default()
    }

    pub fn plans(&self) -> Vec<AgentConfigPlan> {
        self.router
            .read()
            .map(|r| r.plans.clone())
            .unwrap_or_default()
    }

    pub fn find_sub(&self, id: &str) -> Option<SubscriptionAccount> {
        self.router
            .read()
            .ok()
            .and_then(|r| r.subs.iter().find(|s| s.id == id).cloned())
    }

    pub fn find_plan(&self, agent_id: &str) -> Option<AgentConfigPlan> {
        self.router
            .read()
            .ok()
            .and_then(|r| r.plans.iter().find(|p| p.agent_id == agent_id).cloned())
    }

    pub fn replace_plan(&self, plan: AgentConfigPlan) {
        if let Ok(mut r) = self.router.write() {
            if let Some(existing) = r.plans.iter_mut().find(|p| p.agent_id == plan.agent_id) {
                *existing = plan;
            } else {
                r.plans.push(plan);
            }
        }
    }

    pub fn set_subs(&self, subs: Vec<SubscriptionAccount>) {
        if let Ok(mut r) = self.router.write() {
            r.subs = subs;
        }
    }

    pub fn emit_usage_updated(&self, payload: Value) {
        if let Some(handle) = self.app_handle.get() {
            let _ = handle.emit("usage-updated", &payload);
        }
    }

    pub fn emit_subscriptions_updated(&self) {
        if let Some(handle) = self.app_handle.get() {
            let _ = handle.emit("subscriptions-updated", &json!({}));
        }
        crate::widget_sync::sync_widget_state(self);
    }

    pub fn record_usage(&self, mut entry: Value) {
        let inserted_id = if let Ok(db) = self.db.lock() {
            db.insert_usage_log(&entry).ok()
        } else {
            None
        };
        if let Some(id) = inserted_id {
            if let Some(obj) = entry.as_object_mut() {
                obj.insert("id".to_string(), json!(id));
            }
        }
        self.emit_usage_updated(entry);
    }

    pub fn provider_for(&self, provider_id: &str) -> Option<Arc<dyn Provider>> {
        providers::registry().get(provider_id)
    }

    pub fn icon_svg(&self, name: &str) -> Option<String> {
        let file = providers::registry()
            .icon_file_for(name)
            .or_else(|| crate::agents::registry().icon_file_for(name))?;
        crate::icons::load_icon(file)
    }
}

// ---------- subscription model/capability helpers ----------

pub fn resolve_protocol_label(p: &str, prov: Option<&dyn Provider>) -> String {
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

pub fn subscriptions_model(app: &AppInner) -> Vec<Value> {
    let subs = app.subs();
    let plans = app.plans();
    let mut list = vec![];
    for s in &subs {
        let prov = app.provider_for(&s.provider_id);
        let (win_list, balance_text, metric_list, card_metrics) =
            if let Some(ref snap) = s.quota_snapshot {
                let proj = quota::project_snapshot(snap, s.quota_mode);
                (
                    proj.windows.iter().map(|w| w.to_json_value()).collect(),
                    proj.balance_text,
                    proj.status_metrics
                        .iter()
                        .map(|m| m.to_json_value())
                        .collect(),
                    proj.card_metrics
                        .iter()
                        .map(|m| m.to_json_value())
                        .collect(),
                )
            } else {
                let win_list: Vec<Value> = s.windows.iter().map(|w| w.to_json_value()).collect();
                let mut metric_list = vec![];
                if s.metrics.is_empty() {
                    if s.quota_mode == QuotaMode::Window && !s.windows.is_empty() {
                        let w = &s.windows[0];
                        metric_list.push(json!({
                            "label": w.label,
                            "value": format!("{}%", w.remaining_percent),
                            "kind": "percent",
                            "remainingPercent": w.remaining_percent
                        }));
                    } else if !s.balance_text.is_empty() {
                        metric_list.push(json!({
                            "label": "余额",
                            "value": s.balance_text,
                            "kind": "text",
                            "remainingPercent": -1
                        }));
                    }
                } else {
                    metric_list = s.metrics.iter().map(|m| m.to_json_value()).collect();
                }
                let card_metrics: Vec<Value> = quota::fallback_legacy_card_metrics(s)
                    .iter()
                    .map(|m| m.to_json_value())
                    .collect();
                (win_list, s.balance_text.clone(), metric_list, card_metrics)
            };

        let model_list: Vec<Value> = s.models.iter().map(|m| m.to_json_value()).collect();
        let mut used_by = vec![];
        for plan in &plans {
            if !plan.enabled {
                continue;
            }
            let models: Vec<String> = plan
                .bindings
                .iter()
                .filter(|b| b.sub_id == s.id)
                .map(|b| b.model_id.clone())
                .collect();
            if !models.is_empty() {
                let agent_name = crate::agents::agent_by_id(&plan.agent_id)
                    .map(|a| a.display_name)
                    .unwrap_or_else(|| plan.agent_id.clone());
                used_by.push(json!({"agentName": agent_name, "models": models.join(", ")}));
            }
        }
        list.push(json!({
            "id": s.id,
            "providerId": s.provider_id,
            "name": s.name,
            "glyph": prov.as_ref().map(|p| p.descriptor().icon_glyph).unwrap_or_else(|| "◈".into()),
            "protocol": s.protocol,
            "endpoint": s.endpoint,
            "quotaEndpoint": s.quota_endpoint,
            "apiKey": s.api_key,
            "teamId": s.team_id,
            "projectId": s.project_id,
            "isWindowMode": s.quota_mode == QuotaMode::Window,
            "isNoQuota": s.quota_mode == QuotaMode::None,
            "quotaMode": s.quota_mode.label(),
            "windows": win_list,
            "balanceText": balance_text,
            "statusMetrics": metric_list,
            "cardMetrics": card_metrics,
            "quotaSnapshot": s.quota_snapshot,
            "lastQuotaRefreshText": s.last_quota_refresh_text,
            "refreshIntervalMinutes": s.refresh_interval_minutes,
            "refreshMinutes": s.refresh_interval_minutes,
            "refreshText": format!("每 {} 分钟", s.refresh_interval_minutes),
            "showInFloating": s.show_in_floating,
            "models": model_list,
            "usedByAgents": used_by,
        }));
    }
    list
}

pub fn agents_model(app: &AppState) -> Vec<Value> {
    let subs = app.subs();
    let mut list = vec![];
    for plan in app.plans() {
        let Some(agent) = crate::agents::registry().get(&plan.agent_id) else {
            continue;
        };
        if !agent.is_installed() {
            continue;
        }
        let ag = agent.descriptor();
        let mut bindings = vec![];
        for b in &plan.bindings {
            let sub_name = subs
                .iter()
                .find(|s| s.id == b.sub_id)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| b.sub_id.clone());
            let is_default = plan.default_binding.sub_id == b.sub_id
                && plan.default_binding.model_id == b.model_id;
            bindings.push(json!({
                "subId": b.sub_id,
                "subName": sub_name,
                "modelId": b.model_id,
                "isDefault": is_default,
            }));
        }
        list.push(json!({
            "id": ag.id,
            "name": ag.display_name,
            "glyph": ag.icon_glyph,
            "configPath": agent.display_config_path(),
            "supportsMultiProvider": ag.supports_multi_provider,
            "enabled": plan.enabled,
            "routeMode": plan.route_mode,
            "env": plan.env,
            "bindings": bindings,
            "bindingCount": plan.bindings.len(),
        }));
    }
    list
}

pub fn provider_catalog_model() -> Vec<Value> {
    providers::registry()
        .all()
        .iter()
        .map(|p| {
            let desc = p.descriptor();
            json!({
                "id": desc.id,
                "name": desc.display_name,
                "endpoint": desc.default_endpoint,
                "endpointsByMode": {
                    "window": p.default_endpoint_for_mode(QuotaMode::Window),
                    "balance": p.default_endpoint_for_mode(QuotaMode::Balance),
                    "none": p.default_endpoint_for_mode(QuotaMode::None),
                },
                "protocols": desc.supported_protocols.join(" / "),
                "isWindowMode": desc.quota_mode == "window",
                "defaultQuotaMode": desc.quota_mode,
            })
        })
        .collect()
}

// ---------- quota refresh ----------

pub async fn fetch_quota_for(
    app: &AppState,
    sub: &SubscriptionAccount,
) -> Result<SubscriptionAccount, String> {
    let provider = app
        .provider_for(&sub.provider_id)
        .ok_or_else(|| format!("未知 Provider: {}", sub.provider_id))?;

    let ctx = QuotaFetchCtx {
        sub,
        client: &app.gateway.http_client,
    };
    let snapshot = provider.fetch_quota(&ctx).await?;
    let proj = quota::project_snapshot(&snapshot, sub.quota_mode);

    let mut updated = sub.clone();
    updated.windows = proj.windows;
    updated.balance_text = proj.balance_text;
    updated.metrics = proj.status_metrics;
    updated.quota_snapshot = Some(snapshot);
    updated.last_quota_refresh_text = chrono::Local::now().format("%m-%d %H:%M").to_string();

    if let Ok(db) = app.db.lock() {
        let _ = db.save_subscription(&updated);
    }
    if let Ok(mut r) = app.router.write() {
        if let Some(s) = r.subs.iter_mut().find(|s| s.id == updated.id) {
            *s = updated.clone();
        }
    }
    crate::widget_sync::sync_widget_state(app);
    Ok(updated)
}

// ---------- remote model list ----------

pub async fn fetch_remote_models(sub: &SubscriptionAccount) -> Result<Vec<String>, String> {
    let base = providers::registry()
        .get(&sub.provider_id)
        .map(|p| p.resolve_endpoint(sub, WireProtocol::OpenAiChat))
        .unwrap_or_else(|| sub.endpoint.trim().trim_end_matches('/').to_string());
    if base.is_empty() || sub.api_key.trim().is_empty() {
        return Err("请先配置 Endpoint 与 API Key".into());
    }
    let url = format!("{}/models", base.trim_end_matches('/'));
    let client = reqwest::Client::new();
    let resp = client
        .get(&url)
        .header("Accept", "application/json")
        .header(
            "Authorization",
            format!("Bearer {}", providers::strip_bearer(&sub.api_key)),
        )
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        let snippet: String = body.chars().take(160).collect();
        return Err(format!("HTTP {}: {}", status.as_u16(), snippet));
    }
    let root: Value = serde_json::from_str(&body).map_err(|_| "返回不是有效 JSON".to_string())?;
    let mut models = vec![];
    if let Some(arr) = root.get("data").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                if !id.is_empty() {
                    models.push(id.to_string());
                }
            }
        }
    }
    if models.is_empty() {
        return Err("服务端未返回可用模型列表".into());
    }
    Ok(models)
}

// ---------- subscription save/delete ----------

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
    let prov_desc = prov.as_ref().map(|p| p.descriptor());
    let resolved_mode = QuotaMode::from_str(quota_mode_str);
    let resolved_mode =
        if quota_mode_str == "window" || quota_mode_str == "balance" || quota_mode_str == "none" {
            resolved_mode
        } else {
            prov_desc
                .as_ref()
                .map(|d| QuotaMode::from_str(&d.quota_mode))
                .unwrap_or(QuotaMode::Balance)
        };
    let protocol = resolve_protocol_label(protocol_str, prov.as_deref());

    let mut subs = app.subs();
    let existing_idx = subs.iter().position(|s| s.id == sub_id);
    let (saved_id, toast) = match existing_idx {
        Some(idx) => {
            let s = &mut subs[idx];
            let prev_mode = s.quota_mode;
            s.provider_id = provider_id.to_string();
            s.name = if name.trim().is_empty() {
                prov_desc
                    .as_ref()
                    .map(|d| d.display_name.clone())
                    .unwrap_or_else(|| provider_id.into())
            } else {
                name.trim().to_string()
            };
            if !protocol_str.trim().is_empty() {
                s.protocol = protocol.clone();
            }
            let trimmed_ep = endpoint.trim().to_string();
            s.endpoint = if let Some(p) = prov.as_ref() {
                let old_default = p.default_endpoint_for_mode(prev_mode);
                let new_default = p.default_endpoint_for_mode(resolved_mode);
                if trimmed_ep.is_empty()
                    || (prev_mode != resolved_mode
                        && trimmed_ep == old_default
                        && !new_default.is_empty())
                {
                    new_default
                } else {
                    trimmed_ep
                }
            } else {
                trimmed_ep
            };
            s.quota_endpoint = quota_endpoint.trim().to_string();
            s.api_key = api_key.trim().to_string();
            s.team_id = team_id.trim().to_string();
            s.project_id = project_id.trim().to_string();
            s.quota_mode = resolved_mode;
            s.refresh_interval_minutes = refresh_minutes.max(1);
            s.show_in_floating = show_in_floating;
            let id = s.id.clone();
            let name = s.name.clone();
            if let Ok(db) = app.db.lock() {
                let _ = db.save_subscription(s);
            }
            (id, format!("✓ 已更新订阅「{}」", name))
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
                refresh_interval_minutes: refresh_minutes.max(1),
                show_in_floating,
                ..Default::default()
            };
            let name = acc.name.clone();
            if let Ok(db) = app.db.lock() {
                let _ = db.save_subscription(&acc);
            }
            subs.push(acc);
            (id, format!("✓ 已添加订阅「{}」", name))
        }
    };
    app.set_subs(subs);
    app.emit_subscriptions_updated();
    (Some(saved_id), toast)
}

pub fn toggle_subscription_floating(app: &AppState, sub_id: &str) -> String {
    let mut subs = app.subs();
    let Some(s) = subs.iter_mut().find(|s| s.id == sub_id) else {
        return String::new();
    };
    s.show_in_floating = !s.show_in_floating;
    let show = s.show_in_floating;
    let name = s.name.clone();
    if let Ok(db) = app.db.lock() {
        let _ = db.save_subscription(s);
    }
    app.set_subs(subs);
    app.emit_subscriptions_updated();
    if show {
        format!("✓ 已将「{}」显示在悬浮窗", name)
    } else {
        format!("✓ 已将「{}」从悬浮窗隐藏", name)
    }
}

pub fn delete_subscription(app: &AppState, sub_id: &str) -> String {
    let mut subs = app.subs();
    let removed = subs.iter().position(|s| s.id == sub_id);
    let name = match removed {
        Some(i) => subs.remove(i).name,
        None => return String::new(),
    };
    if let Ok(db) = app.db.lock() {
        let _ = db.delete_subscription(sub_id);
    }
    app.set_subs(subs);
    app.emit_subscriptions_updated();
    let mut plans = app.plans();
    for plan in plans.iter_mut() {
        let mut changed = false;
        plan.bindings.retain(|b| {
            if b.sub_id == sub_id {
                changed = true;
                false
            } else {
                true
            }
        });
        if plan.default_binding.sub_id == sub_id {
            plan.default_binding = plan.bindings.first().cloned().unwrap_or_default();
            changed = true;
        }
        if changed {
            if let Ok(db) = app.db.lock() {
                let _ = db.save_agent_plan(plan);
            }
        }
    }
    if let Ok(mut r) = app.router.write() {
        r.plans = plans;
    }
    format!("已删除订阅「{}」", name)
}
