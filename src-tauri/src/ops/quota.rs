//! Quota refresh use case: fetch a provider snapshot, merge quota fields into
//! the live subscription, persist, and notify the UI.

use crate::model::{QuotaMode, SubscriptionAccount};
use crate::providers::QuotaFetchCtx;
use crate::quota;
use crate::state::AppState;
use serde_json::{json, Value};

/// Refresh every subscription that has a key and an enabled quota mode.
pub async fn refresh_all(app: &AppState) -> String {
    let mut triggered = 0;
    for sub in app.subs() {
        if sub.api_key.trim().is_empty() || sub.quota_mode == QuotaMode::None {
            continue;
        }
        triggered += 1;
        let _ = fetch_quota_for(app, &sub).await;
    }
    if triggered > 0 {
        format!("⟳ 已刷新 {} 个订阅额度", triggered)
    } else {
        "✓ 本地状态已同步（配置 API Key 后可实时拉取额度）".to_string()
    }
}

/// Refresh one subscription and shape the UI response envelope.
pub async fn refresh_for_sub(app: &AppState, sub_id: &str) -> Value {
    let Some(sub) = app.find_sub(sub_id) else {
        return json!({"ok": false, "toast": "未找到要刷新的订阅"});
    };
    if sub.api_key.trim().is_empty() {
        return json!({"ok": false, "toast": format!("⚠ 「{}」未配置 API Key，无法刷新额度", sub.name)});
    }
    if sub.quota_mode == QuotaMode::None {
        return json!({"ok": false, "toast": format!("「{}」已关闭额度查询", sub.name)});
    }
    match fetch_quota_for(app, &sub).await {
        Ok(_) => json!({"ok": true, "toast": format!("✓ 已刷新「{}」额度", sub.name)}),
        Err(e) => json!({"ok": false, "toast": format!("⚠ {} 额度刷新失败: {}", sub.name, e)}),
    }
}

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
    let updated = app
        .edit_sub(&sub.id, |s| {
            let proj = quota::project_snapshot(&snapshot, s.quota_mode);
            s.windows = proj.windows;
            s.balance_text = proj.balance_text;
            s.metrics = proj.status_metrics;
            s.quota_snapshot = Some(snapshot);
            s.last_quota_refresh_text = refresh_text;
            s.clone()
        })
        .ok_or_else(|| "订阅已被删除".to_string())?;

    if let Ok(db) = app.db.lock() {
        if let Err(e) = db.save_subscription(&updated) {
            crate::logger::warn("providerdock.db", &format!("保存订阅额度失败: {}", e));
        }
    }
    app.emit_subscriptions_updated();
    Ok(updated)
}
