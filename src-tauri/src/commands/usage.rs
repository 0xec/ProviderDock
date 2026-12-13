use super::App;
use crate::ops;
use serde_json::Value;

#[tauri::command]
pub(crate) fn compute_analytics(
    app: tauri::State<'_, App>,
    agent_filter: String,
    metric_idx: i32,
    range: Option<String>,
    source_filter: Option<String>,
) -> Value {
    ops::usage::analytics(
        &app.inner().clone(),
        &agent_filter,
        metric_idx,
        range.as_deref().unwrap_or("30"),
        source_filter.as_deref().unwrap_or("all"),
    )
}

#[tauri::command]
pub(crate) fn get_usage_logs_page(
    app: tauri::State<'_, App>,
    agent_filter: String,
    range: String,
    page: i64,
    page_size: i64,
    source_filter: Option<String>,
) -> Value {
    ops::usage::logs_page(
        &app.inner().clone(),
        &agent_filter,
        &range,
        source_filter.as_deref().unwrap_or("all"),
        page,
        page_size,
    )
}

#[tauri::command]
pub(crate) fn clear_usage_logs(app: tauri::State<'_, App>) -> String {
    ops::usage::clear_logs(&app.inner().clone())
}

#[tauri::command]
pub(crate) async fn sync_local_usage(
    app: tauri::State<'_, App>,
    reset_cursors: Option<bool>,
) -> Result<Value, String> {
    let hub = app.inner().clone();
    let reset = reset_cursors.unwrap_or(false);
    tokio::task::spawn_blocking(move || ops::usage::sync_local(&hub, reset))
        .await
        .map_err(|e| format!("同步本地用量失败: {}", e))
}
