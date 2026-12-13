use super::App;
use crate::{model, ops, state};
use serde_json::{json, Value};

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn save_subscription_account(
    app: tauri::State<'_, App>,
    sub_id: String,
    provider_id: String,
    name: String,
    endpoint: String,
    quota_endpoint: String,
    api_key: String,
    team_id: String,
    project_id: String,
    refresh_minutes: i32,
    quota_mode: String,
    protocol: String,
    show_in_floating: Option<bool>,
) -> Result<Value, String> {
    let hub = app.inner().clone();
    let (id, toast) = ops::subscriptions::save_subscription(
        &hub,
        &sub_id,
        &provider_id,
        &name,
        &endpoint,
        &quota_endpoint,
        &api_key,
        &team_id,
        &project_id,
        refresh_minutes,
        &quota_mode,
        &protocol,
        show_in_floating.unwrap_or(true),
    );
    // Save & Query: an account with a key queries its quota immediately.
    if let Some(new_id) = id.as_ref() {
        if let Some(sub) = hub.find_sub(new_id) {
            if !sub.api_key.trim().is_empty() && sub.quota_mode != model::QuotaMode::None {
                let _ = state::fetch_quota_for(&hub, &sub).await;
            }
        }
    }
    Ok(json!({"id": id, "toast": toast}))
}

#[tauri::command]
pub(crate) fn move_subscription(
    app: tauri::State<'_, App>,
    from_index: usize,
    to_index: usize,
) -> Result<String, String> {
    ops::subscriptions::move_subscription(&app.inner().clone(), from_index, to_index)
}

#[tauri::command]
pub(crate) fn delete_subscription_account(app: tauri::State<'_, App>, sub_id: String) -> String {
    ops::subscriptions::delete_subscription(&app.inner().clone(), &sub_id)
}

#[tauri::command]
pub(crate) fn toggle_subscription_floating(app: tauri::State<'_, App>, sub_id: String) -> String {
    ops::subscriptions::toggle_subscription_floating(&app.inner().clone(), &sub_id)
}

#[tauri::command]
pub(crate) fn update_model_limits(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_id: String,
    ctx_k: i32,
    out_k: i32,
) -> String {
    ops::subscriptions::update_model_limits(&app.inner().clone(), &sub_id, &model_id, ctx_k, out_k)
}

#[tauri::command]
pub(crate) fn update_model_display_name(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_id: String,
    display_name: String,
) -> String {
    ops::subscriptions::update_model_display_name(&app.inner().clone(), &sub_id, &model_id, &display_name)
}

#[tauri::command]
pub(crate) fn toggle_model_modality(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_id: String,
    modality: String,
) -> String {
    ops::subscriptions::toggle_model_modality(&app.inner().clone(), &sub_id, &model_id, &modality)
}

#[tauri::command]
pub(crate) fn toggle_model_reasoning(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_id: String,
    level: String,
) -> String {
    ops::subscriptions::toggle_model_reasoning(&app.inner().clone(), &sub_id, &model_id, &level)
}

#[tauri::command]
pub(crate) fn remote_catalog_for_sub(app: tauri::State<'_, App>, sub_id: String) -> Vec<String> {
    ops::subscriptions::remote_catalog_for_sub(&app.inner().clone(), &sub_id)
}

#[tauri::command]
pub(crate) fn add_models_to_sub(app: tauri::State<'_, App>, sub_id: String, model_ids: Vec<String>) -> String {
    ops::subscriptions::add_models_to_sub(&app.inner().clone(), &sub_id, &model_ids)
}

#[tauri::command]
pub(crate) fn remove_models_from_sub(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_ids: Vec<String>,
) -> String {
    ops::subscriptions::remove_models_from_sub(&app.inner().clone(), &sub_id, &model_ids)
}

#[tauri::command]
pub(crate) async fn fetch_remote_models_for_sub(
    app: tauri::State<'_, App>,
    sub_id: String,
) -> Result<Value, String> {
    match ops::subscriptions::fetch_remote_models(&app.inner().clone(), &sub_id).await {
        Ok(toast) => Ok(json!({"ok": true, "toast": toast})),
        Err(e) => Ok(
            json!({"ok": false, "toast": format!("⚠ 拉取 /models 失败: {}", e), "error": e}),
        ),
    }
}

#[tauri::command]
pub(crate) async fn enrich_model_from_models_dev(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_id: String,
) -> Result<String, String> {
    Ok(
        ops::subscriptions::enrich_model_from_models_dev(&app.inner().clone(), &sub_id, &model_id)
            .await,
    )
}

#[tauri::command]
pub(crate) async fn refresh_models_dev_catalog(app: tauri::State<'_, App>) -> Result<String, String> {
    let hub = app.inner().clone();
    Ok(match hub.models_dev.refresh_from_remote().await {
        Ok(count) => format!("✓ 已从 models.dev 同步 {} 个模型参数", count),
        Err(e) => format!("models.dev 同步失败: {}", e),
    })
}
