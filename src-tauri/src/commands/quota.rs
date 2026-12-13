use super::App;
use crate::{model, state};
use serde_json::json;

#[tauri::command]
pub(crate) async fn refresh_all_quotas(app: tauri::State<'_, App>) -> Result<String, String> {
    let hub = app.inner().clone();
    let subs = hub.subs();
    let mut triggered = 0;
    for sub in subs {
        if sub.api_key.trim().is_empty() || sub.quota_mode == model::QuotaMode::None {
            continue;
        }
        triggered += 1;
        let _ = state::fetch_quota_for(&hub, &sub).await;
    }
    Ok(if triggered > 0 {
        format!("⟳ 已刷新 {} 个订阅额度", triggered)
    } else {
        "✓ 本地状态已同步（配置 API Key 后可实时拉取额度）".to_string()
    })
}

#[tauri::command]
pub(crate) async fn refresh_quota_for_sub(
    app: tauri::State<'_, App>,
    sub_id: String,
) -> Result<serde_json::Value, String> {
    let hub = app.inner().clone();
    let sub = match hub.find_sub(&sub_id) {
        Some(s) => s,
        None => return Ok(json!({"ok": false, "toast": "未找到要刷新的订阅"})),
    };
    if sub.api_key.trim().is_empty() {
        return Ok(json!({"ok": false, "toast": format!("⚠ 「{}」未配置 API Key，无法刷新额度", sub.name)}));
    }
    if sub.quota_mode == model::QuotaMode::None {
        return Ok(json!({"ok": false, "toast": format!("「{}」已关闭额度查询", sub.name)}));
    }
    Ok(match state::fetch_quota_for(&hub, &sub).await {
        Ok(_) => json!({"ok": true, "toast": format!("✓ 已刷新「{}」额度", sub.name)}),
        Err(e) => {
            json!({"ok": false, "toast": format!("⚠ {} 额度刷新失败: {}", sub.name, e)})
        }
    })
}
