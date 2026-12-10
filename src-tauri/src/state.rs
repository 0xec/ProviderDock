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
    pub fetched_models: Mutex<HashMap<String, Vec<ModelSpec>>>,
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

    pub fn emit_theme_changed(&self) {
        if let Some(handle) = self.app_handle.get() {
            let _ = handle.emit("theme-changed", &json!({}));
        }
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
    if p == "gemini" || p == "genai" {
        return WireProtocol::Gemini.display_label().into();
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
                .map(|b| {
                    // 展示给用户的统一使用显示名称，未设置时回退为模型 ID。
                    s.models
                        .iter()
                        .find(|m| m.id == b.model_id)
                        .map(|m| m.display_name_for_user().to_string())
                        .unwrap_or_else(|| b.model_id.clone())
                })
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
        let installed = agent.is_installed();
        let ag = agent.descriptor();
        let mut bindings = vec![];
        for b in &plan.bindings {
            let sub_name = subs
                .iter()
                .find(|s| s.id == b.sub_id)
                .map(|s| s.name.clone())
                .unwrap_or_else(|| b.sub_id.clone());
            let model_display = subs
                .iter()
                .find(|s| s.id == b.sub_id)
                .and_then(|s| s.models.iter().find(|m| m.id == b.model_id))
                .map(|m| m.display_name_for_user().to_string())
                .unwrap_or_else(|| b.model_id.clone());
            let is_default = plan.default_binding.sub_id == b.sub_id
                && plan.default_binding.model_id == b.model_id;
            bindings.push(json!({
                "subId": b.sub_id,
                "subName": sub_name,
                "modelId": b.model_id,
                "modelDisplayName": model_display,
                "isDefault": is_default,
            }));
        }
        list.push(json!({
            "id": ag.id,
            "name": ag.display_name,
            "glyph": ag.icon_glyph,
            "configPath": agent.display_config_path(),
            "supportsMultiProvider": ag.supports_multi_provider,
            "installed": installed,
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
    let refresh_text = chrono::Local::now().format("%m-%d %H:%M").to_string();

    // Merge ONLY quota fields into the latest in-memory subscription so concurrent
    // user edits are never clobbered and deleted subscriptions are never resurrected.
    let updated = {
        let mut r = app
            .router
            .write()
            .map_err(|_| "内部状态锁异常".to_string())?;
        let Some(s) = r.subs.iter_mut().find(|s| s.id == sub.id) else {
            return Err("订阅已被删除".into());
        };
        let proj = quota::project_snapshot(&snapshot, s.quota_mode);
        s.windows = proj.windows;
        s.balance_text = proj.balance_text;
        s.metrics = proj.status_metrics;
        s.quota_snapshot = Some(snapshot);
        s.last_quota_refresh_text = refresh_text;
        s.clone()
    };

    if let Ok(db) = app.db.lock() {
        if let Err(e) = db.save_subscription(&updated) {
            crate::logger::warn("aisub.db", &format!("保存订阅额度失败: {}", e));
        }
    }
    app.emit_subscriptions_updated();
    Ok(updated)
}

// ---------- remote model list ----------

pub async fn fetch_remote_models(sub: &SubscriptionAccount) -> Result<Vec<ModelSpec>, String> {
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
            if let Some(spec) = parse_remote_model_spec(item) {
                models.push(spec);
            }
        }
    }
    if models.is_empty() {
        return Err("服务端未返回可用模型列表".into());
    }
    Ok(models)
}

fn to_k_limit(raw: i64) -> i32 {
    (if raw >= 1024 { raw / 1000 } else { raw }).max(1) as i32
}

fn first_positive_i64(candidates: &[Option<&Value>]) -> Option<i64> {
    for c in candidates {
        if let Some(v) = c.and_then(|v| v.as_i64()) {
            if v > 0 {
                return Some(v);
            }
        }
    }
    None
}

pub(crate) fn parse_remote_model_spec(item: &Value) -> Option<ModelSpec> {
    let id = item.get("id").and_then(|v| v.as_str())?.trim();
    if id.is_empty() {
        return None;
    }

    let ctx_raw = first_positive_i64(&[
        item.get("context_length"),
        item.get("context_window"),
        item.get("max_context_length"),
        item.get("max_model_len"),
        item.get("input_token_limit"),
        item.get("limits").and_then(|l| l.get("context")),
        item.get("limit").and_then(|l| l.get("context")),
        item.get("meta").and_then(|m| m.get("context_length")),
        item.get("architecture").and_then(|a| a.get("context_length")),
    ]);
    let out_raw = first_positive_i64(&[
        item.get("max_output_tokens"),
        item.get("max_completion_tokens"),
        item.get("output_token_limit"),
        item.get("max_tokens"),
        item.get("top_provider").and_then(|t| t.get("max_completion_tokens")),
        item.get("limits").and_then(|l| l.get("output")),
        item.get("limit").and_then(|l| l.get("output")),
    ]);

    let ctx_k = ctx_raw.map(to_k_limit).unwrap_or(200);
    let out_k = out_raw.map(to_k_limit).unwrap_or(16);

    let mut modalities: Vec<String> = vec![];
    for arr_val in [
        item.get("architecture").and_then(|a| a.get("input_modalities")),
        item.get("modalities").and_then(|m| m.get("input")),
        item.get("input_modalities"),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(arr) = arr_val.as_array() {
            for v in arr {
                if let Some(s) = v.as_str() {
                    if !s.is_empty() && !modalities.iter().any(|x| x == s) {
                        modalities.push(s.to_string());
                    }
                }
            }
        }
    }
    if modalities.is_empty() {
        modalities.push("text".into());
        let has_vision = item
            .get("capabilities")
            .and_then(|c| c.get("vision"))
            .and_then(|v| v.as_bool())
            .or_else(|| item.get("supports_vision").and_then(|v| v.as_bool()))
            .unwrap_or(true);
        if has_vision {
            modalities.push("image".into());
        }
    }

    let mut reasoning_levels: Vec<String> = vec![];
    if let Some(arr) = item
        .get("reasoning_levels")
        .or_else(|| item.get("reasoning_efforts"))
        .and_then(|v| v.as_array())
    {
        for v in arr {
            if let Some(s) = v.as_str() {
                if !s.is_empty() && !reasoning_levels.iter().any(|x| x == s) {
                    reasoning_levels.push(s.to_string());
                }
            }
        }
    }
    if reasoning_levels.is_empty() {
        let has_reasoning = item.get("reasoning").and_then(|v| v.as_bool()).unwrap_or(false)
            || item
                .get("supported_parameters")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter().any(|p| {
                        matches!(p.as_str(), Some("reasoning" | "include_reasoning"))
                    })
                })
                .unwrap_or(false);
        if has_reasoning {
            reasoning_levels = vec!["low".into(), "medium".into(), "high".into()];
        }
    }

    let mod_refs: Vec<&str> = modalities.iter().map(|s| s.as_str()).collect();
    let r_refs: Vec<&str> = reasoning_levels.iter().map(|s| s.as_str()).collect();
    Some(ModelSpec::new(id, ctx_k, out_k, &mod_refs, &r_refs))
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
    let protocol_trimmed = protocol_str.trim();
    let protocol = if protocol_trimmed == "__default__" {
        resolve_protocol_label("", prov.as_deref())
    } else {
        resolve_protocol_label(protocol_trimmed, prov.as_deref())
    };

    let (saved_sub, toast) = {
        let mut r = match app.router.write() {
            Ok(g) => g,
            Err(_) => return (None, "⚠ 内部状态锁异常".into()),
        };
        match r.subs.iter_mut().find(|s| s.id == sub_id) {
            Some(s) => {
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
                if !protocol_trimmed.is_empty() {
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
                if resolved_mode == QuotaMode::None {
                    s.windows.clear();
                    s.balance_text.clear();
                    s.metrics.clear();
                    s.quota_snapshot = None;
                }
                s.refresh_interval_minutes = refresh_minutes.max(1);
                s.show_in_floating = show_in_floating;
                let snap = s.clone();
                let toast = format!("✓ 已更新订阅「{}」", snap.name);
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
                    refresh_interval_minutes: refresh_minutes.max(1),
                    show_in_floating,
                    ..Default::default()
                };
                let toast = format!("✓ 已添加订阅「{}」", acc.name);
                r.subs.push(acc.clone());
                (acc, toast)
            }
        }
    };

    let mut final_toast = toast;
    if let Ok(db) = app.db.lock() {
        if let Err(e) = db.save_subscription(&saved_sub) {
            crate::logger::warn("aisub.db", &format!("保存订阅失败: {}", e));
            final_toast = format!("⚠ 保存订阅到磁盘失败: {}", e);
        }
    }
    let agent_errs = crate::ops::refresh_enabled_agent_configs(app);
    if !agent_errs.is_empty() {
        final_toast = format!(
            "{}（以下 Agent 配置刷新失败: {}）",
            final_toast,
            agent_errs.join("；")
        );
    }
    app.emit_subscriptions_updated();
    (Some(saved_sub.id), final_toast)
}

pub fn toggle_subscription_floating(app: &AppState, sub_id: &str) -> String {
    let updated = {
        let Ok(mut r) = app.router.write() else {
            return String::new();
        };
        let Some(s) = r.subs.iter_mut().find(|s| s.id == sub_id) else {
            return String::new();
        };
        s.show_in_floating = !s.show_in_floating;
        s.clone()
    };
    if let Ok(db) = app.db.lock() {
        if let Err(e) = db.save_subscription(&updated) {
            crate::logger::warn("aisub.db", &format!("保存悬浮窗设置失败: {}", e));
            return format!("⚠ 保存失败: {}", e);
        }
    }
    app.emit_subscriptions_updated();
    if updated.show_in_floating {
        format!("✓ 已将「{}」显示在悬浮窗", updated.name)
    } else {
        format!("✓ 已将「{}」从悬浮窗隐藏", updated.name)
    }
}

pub fn delete_subscription(app: &AppState, sub_id: &str) -> String {
    let (name, changed_plans) = {
        let Ok(mut r) = app.router.write() else {
            return String::new();
        };
        let Some(pos) = r.subs.iter().position(|s| s.id == sub_id) else {
            return String::new();
        };
        let name = r.subs.remove(pos).name;
        let mut changed = vec![];
        for plan in r.plans.iter_mut() {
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
        (name, changed)
    };
    if let Ok(db) = app.db.lock() {
        if let Err(e) = db.delete_subscription(sub_id) {
            crate::logger::warn("aisub.db", &format!("删除订阅失败: {}", e));
        }
        for plan in &changed_plans {
            if let Err(e) = db.save_agent_plan(plan) {
                crate::logger::warn("aisub.db", &format!("保存 Agent 绑定失败: {}", e));
            }
        }
    }
    let agent_errs = crate::ops::refresh_enabled_agent_configs(app);
    app.emit_subscriptions_updated();
    if agent_errs.is_empty() {
        format!("已删除订阅「{}」", name)
    } else {
        format!(
            "已删除订阅「{}」（以下 Agent 配置刷新失败: {}）",
            name,
            agent_errs.join("；")
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_remote_model_spec_uses_provider_limits_when_present() {
        let item = json!({
            "id": "Qwen/Qwen3.8-27B",
            "context_length": 262144,
            "max_output_tokens": 131072,
            "architecture": { "input_modalities": ["text", "image"] },
            "supported_parameters": ["reasoning"]
        });
        let spec = parse_remote_model_spec(&item).unwrap();
        assert_eq!(spec.id, "Qwen/Qwen3.8-27B");
        assert_eq!(spec.context_limit_k, 262);
        assert_eq!(spec.max_output_tokens_k, 131);
        assert_eq!(spec.input_modalities, vec!["text", "image"]);
        assert_eq!(spec.reasoning_levels, vec!["low", "medium", "high"]);

        let plain = json!({ "id": "custom-model" });
        let fallback = parse_remote_model_spec(&plain).unwrap();
        assert_eq!(fallback.context_limit_k, 200);
        assert_eq!(fallback.max_output_tokens_k, 16);
    }
}
