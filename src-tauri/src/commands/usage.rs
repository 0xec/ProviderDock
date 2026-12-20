use super::App;
use crate::ops;
use serde_json::Value;

#[tauri::command]
pub(crate) fn compute_analytics(
    app: tauri::State<'_, App>,
    agent_filter: String,
    metric_idx: i32,
    range: Option<String>,
) -> Value {
    ops::usage::analytics(
        &app.inner().clone(),
        &agent_filter,
        metric_idx,
        range.as_deref().unwrap_or("30"),
    )
}

#[tauri::command]
pub(crate) fn get_usage_logs_page(
    app: tauri::State<'_, App>,
    agent_filter: String,
    range: String,
    page: i64,
    page_size: i64,
) -> Value {
    ops::usage::logs_page(
        &app.inner().clone(),
        &agent_filter,
        &range,
        page,
        page_size,
    )
}

#[tauri::command]
pub(crate) fn get_usage_log_detail(
    app: tauri::State<'_, App>,
    id: i64,
) -> Result<Value, String> {
    ops::usage::log_detail(&app.inner().clone(), id)
}

#[tauri::command]
pub(crate) fn clear_usage_logs(app: tauri::State<'_, App>) -> String {
    ops::usage::clear_logs(&app.inner().clone())
}
