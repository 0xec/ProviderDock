//! Quota refresh use case: fetch a provider snapshot, merge quota fields into
//! the live subscription, persist, and notify the UI.

use crate::model::{QuotaMode, SubscriptionAccount};
use crate::providers::QuotaFetchCtx;
use crate::quota;
use crate::state::AppState;
use futures_util::stream::{self, StreamExt};
use serde_json::{json, Value};

/// Refresh every subscription that has a key and an enabled quota mode (bounded concurrency).
pub async fn refresh_all(app: &AppState) -> String {
    let targets: Vec<SubscriptionAccount> = app
        .subs()
        .into_iter()
        .filter(|sub| !sub.api_key.trim().is_empty() && sub.quota_mode != QuotaMode::None)
        .collect();
    let triggered = targets.len();
    if triggered > 0 {
        stream::iter(targets)
            .for_each_concurrent(4, |sub| async move {
                let _ = fetch_quota_for(app, &sub).await;
            })
            .await;
        crate::i18n::app_tf(
            app,
            "quota.refreshedAll",
            &[("count", &triggered.to_string())],
        )
    } else {
        crate::i18n::app_t(app, "quota.localSynced")
    }
}

/// Refresh one subscription and shape the UI response envelope.
pub async fn refresh_for_sub(app: &AppState, sub_id: &str) -> Value {
    let Some(sub) = app.find_sub(sub_id) else {
        return json!({"ok": false, "toast": crate::i18n::app_t(app, "quota.subNotFound")});
    };
    if sub.api_key.trim().is_empty() {
        return json!({"ok": false, "toast": crate::i18n::app_tf(app, "quota.noApiKey", &[("name", &sub.name)])});
    }
    if sub.quota_mode == QuotaMode::None {
        return json!({"ok": false, "toast": crate::i18n::app_tf(app, "quota.modeNone", &[("name", &sub.name)])});
    }
    match fetch_quota_for(app, &sub).await {
        Ok(_) => {
            json!({"ok": true, "toast": crate::i18n::app_tf(app, "quota.refreshedOne", &[("name", &sub.name)])})
        }
        Err(e) => {
            json!({"ok": false, "toast": crate::i18n::app_tf(app, "quota.refreshFailedOne", &[("name", &sub.name), ("error", &e)])})
        }
    }
}

pub async fn fetch_quota_for(
    app: &AppState,
    sub: &SubscriptionAccount,
) -> Result<SubscriptionAccount, String> {
    let provider = app
        .provider_for(&sub.provider_id)
        .ok_or_else(|| crate::i18n::app_tf(app, "quota.unknownProvider", &[("id", &sub.provider_id)]))?;

    let ctx = QuotaFetchCtx {
        sub,
        client: &app.gateway.http_client,
    };
    let snapshot = provider.fetch_quota(&ctx).await?;
    let refresh_text = chrono::Local::now().format("%m-%d %H:%M").to_string();

    // Serialize DB persistence and in-memory update under consistent `db -> router` lock order.
    let updated = super::common::edit_and_save_sub(app, &sub.id, false, |s| {
        let proj = quota::project_snapshot(&snapshot, s.quota_mode);
        s.windows = proj.windows;
        s.balance_text = proj.balance_text;
        s.metrics = proj.status_metrics;
        s.quota_snapshot = Some(snapshot);
        s.last_quota_refresh_text = refresh_text;
        s.clone()
    })
    .map_err(|e| crate::i18n::app_tf(app, "quota.saveSnapshotFailed", &[("error", &e)]))?
    .ok_or_else(|| crate::i18n::app_t(app, "quota.subDeleted"))?;
    app.emit_subscriptions_updated();
    Ok(updated)
}
