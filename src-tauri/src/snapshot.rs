//! Snapshot view builders for the frontend.
//!
//! Pure projections from resolved domain state (`AppInner` accessors,
//! provider/agent descriptors, quota projections) to the JSON shape the
//! React snapshot expects. No mutation and no persistence lives here.

use crate::model::QuotaMode;
use crate::providers;
use crate::quota;
use crate::state::{AppInner, AppState};
use serde_json::{json, Value};

fn mask_api_key(key: &str) -> String {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "••••••••".to_string();
    }
    let prefix: String = chars.iter().take(4).collect();
    let suffix: String = chars.iter().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
    format!("{prefix}••••{suffix}")
}

/// Minimal subscription + settings view for the floating quota widget (no API keys, MCP/agent secrets, or usage logs).
pub fn floating_widget_snapshot(app: &AppInner) -> Value {
    let subs = app.subs();
    let mut list = Vec::with_capacity(subs.len());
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
                let metric_list = if s.metrics.is_empty() {
                    Vec::new()
                } else {
                    s.metrics.iter().map(|m| m.to_json_value()).collect()
                };
                let card_metrics: Vec<Value> = quota::fallback_legacy_card_metrics(s)
                    .iter()
                    .map(|m| m.to_json_value())
                    .collect();
                (win_list, s.balance_text.clone(), metric_list, card_metrics)
            };
        list.push(json!({
            "id": s.id,
            "providerId": s.provider_id,
            "name": s.name,
            "glyph": prov.as_ref().map(|p| p.descriptor().icon_glyph).unwrap_or_else(|| "◈".into()),
            "isWindowMode": s.quota_mode == QuotaMode::Window,
            "isNoQuota": s.quota_mode == QuotaMode::None,
            "quotaMode": s.quota_mode.label(),
            "refreshIntervalMinutes": s.refresh_interval_minutes,
            "windows": win_list,
            "balanceText": balance_text,
            "statusMetrics": metric_list,
            "cardMetrics": card_metrics,
            "quotaSnapshot": s.quota_snapshot,
            "lastQuotaRefreshText": s.last_quota_refresh_text,
            "showInFloating": s.show_in_floating,
        }));
    }
    json!({
        "subscriptions": list,
    })
}

pub fn subscriptions_model(app: &AppInner) -> Vec<Value> {
    let (subs, plans) = app.routing_snapshot();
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
            "apiKey": "",
            "hasApiKey": !s.api_key.is_empty(),
            "apiKeyMask": mask_api_key(&s.api_key),
            "teamId": s.team_id,
            "projectId": s.project_id,
            "isWindowMode": s.quota_mode == QuotaMode::Window,
            "isNoQuota": s.quota_mode == QuotaMode::None,
            "quotaMode": s.quota_mode.label(),
            "refreshIntervalMinutes": s.refresh_interval_minutes,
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
        // Antigravity CLI 暂时隐藏：共存问题未解决前不对外展示该条目（保留注册与数据）。
        if plan.agent_id == "antigravity-cli" {
            continue;
        }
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
            "configPath": crate::paths::display_path(std::path::Path::new(&agent.display_config_path())),
            "supportsMultiProvider": ag.supports_multi_provider,
            "installed": installed,
            "enabled": plan.enabled,
            "routeMode": plan.route_mode,
            "supportsAuxiliaryModelLock": agent.supports_auxiliary_model_lock(),
            "lockAuxiliaryModel": plan.lock_auxiliary_model,
            "thinkingTiers": agent.thinking_tiers(),
            "thinkingForwardMode": agent.thinking_forward_mode(),
            "thinkingFallbackDirection": plan.thinking_fallback_direction,
            "env": crate::util::mask_secret_map(&json!(plan.env)),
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
