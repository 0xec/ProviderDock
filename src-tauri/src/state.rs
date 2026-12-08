use crate::crypto;
use crate::gateway::Gateway;
use crate::model::*;
use crate::modelsdev::ModelsDev;
use crate::paths::expand_home;
use crate::providers::{builtin_providers, Provider};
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
    pub busy: Mutex<HashMap<String, bool>>,
    pub app_handle: OnceLock<tauri::AppHandle>,
}

pub type AppState = Arc<AppInner>;

impl AppInner {
    pub fn new() -> AppState {
        let db = Db::open().expect("failed to open database");
        let subs = db.load_subscriptions().unwrap_or_default();
        let mut plans = db.load_agent_plans().unwrap_or_default();
        if plans.is_empty() {
            for ag in crate::agents::builtin_agents() {
                let plan = AgentConfigPlan {
                    agent_id: ag.id,
                    enabled: false,
                    route_mode: "proxy".into(),
                    gateway_port: 18080,
                    bindings: vec![],
                    default_binding: AgentBinding::default(),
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
            busy: Mutex::new(HashMap::new()),
            app_handle: OnceLock::new(),
        })
    }

    pub fn set_app_handle(&self, handle: tauri::AppHandle) {
        let _ = self.app_handle.set(handle);
    }

    pub fn subs(&self) -> Vec<SubscriptionAccount> {
        self.router.read().map(|r| r.subs.clone()).unwrap_or_default()
    }
    pub fn plans(&self) -> Vec<AgentConfigPlan> {
        self.router.read().map(|r| r.plans.clone()).unwrap_or_default()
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

    pub fn sync_gateway(&self) {
        // gateway reads router directly; nothing else to push.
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

    pub fn provider_for(&self, provider_id: &str) -> Option<Provider> {
        crate::providers::all_providers().into_iter().find(|p| p.desc.id == provider_id)
    }

    pub fn icon_svg(&self, name: &str) -> Option<String> {
        // Look up bundled icon by provider or agent id.
        let file = match name {
            "opencode" => "opencode.svg",
            "deepseek" => "deepseek-color.svg",
            "glm" => "zhipu-color.svg",
            "grok" => "grok.svg",
            "minimax" => "minimax-color.svg",
            "mimo" => "mimo.svg",
            "stepfun" => "stepfun-color.svg",
            "command" => "openai.svg",
            "custom" => "custom.svg",
            "claude" | "claude-desktop" => "claude-color.svg",
            "codex" => "openai.svg",
            "omp" => "omp.svg",
            "antigravity" => "antigravity.svg",
            _ => return None,
        };
        crate::icons::load_icon(file)
    }
}

// ---------- subscription model/capability helpers ----------

pub fn resolve_protocol_label(p: &str, prov: Option<&Provider>) -> String {
    let p = p.trim();
    if p == "openai-completions" {
        return "OpenAI Chat".into();
    }
    if p == "openai-responses" {
        return "OpenAI Responses".into();
    }
    if p == "anthropic-messages" {
        return "Anthropic".into();
    }
    if !p.is_empty() {
        return p.to_string();
    }
    match prov {
        Some(prov) => prov.desc.supported_protocols.join(" / "),
        None => "OpenAI Chat".into(),
    }
}

pub fn subscriptions_model(app: &AppInner) -> Vec<Value> {
    let subs = app.subs();
    let plans = app.plans();
    let mut list = vec![];
    for s in &subs {
        let prov = app.provider_for(&s.provider_id);
        let win_list: Vec<Value> = s.windows.iter().map(|w| w.to_json_value()).collect();
        let mut metric_list = vec![];
        if s.metrics.is_empty() {
            if s.quota_mode == QuotaMode::Window && !s.windows.is_empty() {
                let w = &s.windows[0];
                metric_list.push(json!({"label": w.label, "value": format!("{}%", w.remaining_percent), "kind": "percent", "remainingPercent": w.remaining_percent}));
            } else if !s.balance_text.is_empty() {
                metric_list.push(json!({"label": "余额", "value": s.balance_text, "kind": "text", "remainingPercent": -1}));
            }
        } else {
            metric_list = s.metrics.iter().map(|m| m.to_json_value()).collect();
        }
        let mut card_metrics = vec![];
        if let Some(prov) = &prov {
            card_metrics = prov.card_metrics(s).iter().map(|m| m.to_json_value()).collect();
        } else if s.quota_mode != QuotaMode::None {
            if !s.windows.is_empty() {
                let w = &s.windows[0];
                card_metrics.push(json!({"label": w.label, "value": format!("{}%", w.remaining_percent), "kind": "percent", "remainingPercent": w.remaining_percent}));
            } else if !s.balance_text.is_empty() {
                card_metrics.push(json!({"label": "可用余额", "value": s.balance_text, "kind": "text", "remainingPercent": -1}));
            }
        }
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
            "glyph": prov.as_ref().map(|p| p.desc.icon_glyph.clone()).unwrap_or_else(|| "◈".into()),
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
            "balanceText": s.balance_text,
            "statusMetrics": metric_list,
            "cardMetrics": card_metrics,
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
        let ag = match crate::agents::agent_by_id(&plan.agent_id) {
            Some(a) => a,
            None => continue,
        };
        let mut bindings = vec![];
        for b in &plan.bindings {
            let mut sub_name = b.sub_id.clone();
            for s in &subs {
                if s.id == b.sub_id {
                    sub_name = s.name.clone();
                    break;
                }
            }
            let is_default = plan.default_binding.sub_id == b.sub_id
                && plan.default_binding.model_id == b.model_id;
            bindings.push(json!({
                "subId": b.sub_id,
                "subName": sub_name,
                "modelId": b.model_id,
                "isDefault": is_default,
            }));
        }
        let config_path = if plan.agent_id == "claude-desktop" {
            crate::agents::claude_desktop_primary_path_display()
        } else {
            ag.primary_config_path.clone()
        };
        list.push(json!({
            "id": ag.id,
            "name": ag.display_name,
            "glyph": ag.icon_glyph,
            "configPath": config_path,
            "supportsMultiProvider": ag.supports_multi_provider,
            "enabled": plan.enabled,
            "routeMode": plan.route_mode,
            "bindings": bindings,
            "bindingCount": plan.bindings.len(),
        }));
    }
    list
}

pub fn provider_catalog_model() -> Vec<Value> {
    crate::providers::all_providers()
        .iter()
        .map(|p| {
            json!({
                "id": p.desc.id,
                "name": p.desc.display_name,
                "endpoint": p.desc.default_endpoint,
                "protocols": p.desc.supported_protocols.join(" / "),
                "isWindowMode": p.desc.quota_mode == "window",
                "defaultQuotaMode": p.desc.quota_mode,
            })
        })
        .collect()
}

// ---------- quota refresh ----------

pub async fn fetch_quota_for(app: &AppState, sub: &SubscriptionAccount) -> Result<SubscriptionAccount, String> {
    let provider = app
        .provider_for(&sub.provider_id)
        .ok_or_else(|| format!("未知 Provider: {}", sub.provider_id))?;
    if sub.api_key.trim().is_empty() {
        return Err("未配置 API Key".into());
    }
    let req = provider.quota_request(sub);
    if req.url.trim().is_empty() {
        return Err("该 Provider 未配置额度查询接口".into());
    }
    let client = reqwest::Client::new();
    let mut builder = if req.post {
        client.post(&req.url).body(req.body.clone().unwrap_or_default())
    } else {
        client.get(&req.url)
    };
    builder = builder.timeout(std::time::Duration::from_secs(15));
    for (k, v) in &req.headers {
        builder = builder.header(k, v);
    }
    crate::logger::info(
        "aisub.quota",
        &format!(
            "Quota request: sub={} ({}) provider={} method={} url={}",
            sub.name,
            sub.id,
            sub.provider_id,
            if req.post { "POST" } else { "GET" },
            req.url
        ),
    );
    let resp = builder.send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    crate::logger::info(
        "aisub.quota",
        &format!(
            "Quota response: sub={} httpStatus={} body={}",
            sub.name,
            status.as_u16(),
            &body.chars().take(2048).collect::<String>()
        ),
    );
    if !status.is_success() {
        let snippet: String = body.chars().take(160).collect();
        return Err(format!("HTTP {}: {}", status.as_u16(), snippet));
    }
    let mut parsed = provider.parse_quota(&body);
    if !parsed.ok && parsed.error == "未识别的额度响应结构" {
        parsed.error = format!("未识别的额度响应: {}", body.chars().take(120).collect::<String>());
    }
    if !parsed.ok {
        return Err(parsed.error);
    }
    let mut updated = sub.clone();
    updated.windows = parsed.windows;
    updated.balance_text = parsed.balance_text;
    updated.metrics = parsed.metrics;
    updated.last_quota_refresh_text = chrono::Local::now().format("%m-%d %H:%M").to_string();
    if let Ok(db) = app.db.lock() {
        let _ = db.save_subscription(&updated);
    }
    // Reflect in router state.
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
    if sub.endpoint.trim().is_empty() || sub.api_key.trim().is_empty() {
        return Err("请先配置 Endpoint 与 API Key".into());
    }
    let mut url = sub.endpoint.trim_end_matches('/').to_string();
    if url.ends_with("/v1") {
        url = format!("{}/models", url);
    } else {
        url = format!("{}/models", url);
    }
    let client = reqwest::Client::new();
    let resp = client
        .get(&url)
        .header("Accept", "application/json")
        .header(
            "Authorization",
            format!("Bearer {}", crate::providers::strip_bearer(&sub.api_key)),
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
    let resolved_mode = QuotaMode::from_str(quota_mode_str);
    let resolved_mode = if quota_mode_str == "window"
        || quota_mode_str == "balance"
        || quota_mode_str == "none"
    {
        resolved_mode
    } else {
        prov.as_ref()
            .map(|p| QuotaMode::from_str(&p.desc.quota_mode))
            .unwrap_or(QuotaMode::Balance)
    };
    let protocol = resolve_protocol_label(protocol_str, prov.as_ref());

    let mut subs = app.subs();
    let existing_idx = subs.iter().position(|s| s.id == sub_id);
    let (saved_id, toast) = match existing_idx {
        Some(idx) => {
            let s = &mut subs[idx];
            s.provider_id = provider_id.to_string();
            s.name = if name.trim().is_empty() {
                prov.as_ref().map(|p| p.desc.display_name.clone()).unwrap_or_else(|| provider_id.into())
            } else {
                name.trim().to_string()
            };
            if !protocol_str.trim().is_empty() {
                s.protocol = protocol.clone();
            }
            s.endpoint = endpoint.trim().to_string();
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
            let mut acc = SubscriptionAccount::default();
            acc.id = id.clone();
            acc.provider_id = provider_id.to_string();
            acc.name = if name.trim().is_empty() {
                prov.as_ref().map(|p| p.desc.display_name.clone()).unwrap_or_else(|| provider_id.into())
            } else {
                name.trim().to_string()
            };
            acc.protocol = protocol;
            acc.endpoint = if endpoint.trim().is_empty() {
                prov.as_ref().map(|p| p.desc.default_endpoint.clone()).unwrap_or_default()
            } else {
                endpoint.trim().to_string()
            };
            acc.quota_endpoint = quota_endpoint.trim().to_string();
            acc.api_key = api_key.trim().to_string();
            acc.team_id = team_id.trim().to_string();
            acc.project_id = project_id.trim().to_string();
            acc.quota_mode = resolved_mode;
            acc.refresh_interval_minutes = refresh_minutes.max(1);
            acc.show_in_floating = show_in_floating;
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

pub fn new_api_key_masked(key: &str) -> String {
    crypto::mask_secret(key)
}

#[allow(dead_code)]
pub fn _unused(_: &str) -> String {
    expand_home("~/").display().to_string()
}
