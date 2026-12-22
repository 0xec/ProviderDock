use super::App;
use crate::ops;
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
    Ok(ops::subscriptions::save_subscription_account(
        &app.inner().clone(),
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
    )
    .await)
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
pub(crate) fn get_subscription_api_key(
    app: tauri::State<'_, App>,
    sub_id: String,
) -> Result<String, String> {
    Ok(app
        .inner()
        .find_sub(&sub_id)
        .map(|s| s.api_key)
        .unwrap_or_default())
}

#[tauri::command]
pub(crate) async fn probe_subscription_signals(
    app: tauri::State<'_, App>,
) -> Result<Vec<ops::subscriptions::SubscriptionSignal>, String> {
    Ok(ops::subscriptions::probe_subscription_signals(&app.inner().clone()).await)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub(crate) async fn test_subscription_connection(
    app: tauri::State<'_, App>,
    sub_id: String,
    provider_id: String,
    endpoint: String,
    api_key: String,
    quota_mode: String,
    protocol: String,
) -> Result<ops::remote_models::ConnectionTestResult, String> {
    Ok(ops::subscriptions::test_subscription_connection(
        &app.inner().clone(),
        &sub_id,
        &provider_id,
        &endpoint,
        &api_key,
        &quota_mode,
        &protocol,
    )
    .await)
}

#[tauri::command]
pub(crate) async fn search_models_dev_candidates(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_id: String,
) -> Result<Vec<crate::modelsdev::ModelsDevCandidate>, String> {
    ops::subscriptions::search_models_dev_candidates(&app.inner().clone(), &sub_id, &model_id).await
}

#[tauri::command]
pub(crate) async fn apply_models_dev_candidate(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_id: String,
    matched_provider: String,
    matched_model_id: String,
) -> Result<String, String> {
    Ok(ops::subscriptions::apply_models_dev_candidate(
        &app.inner().clone(),
        &sub_id,
        &model_id,
        &matched_provider,
        &matched_model_id,
    )
    .await)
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
