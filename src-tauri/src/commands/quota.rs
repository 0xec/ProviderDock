use super::App;
use crate::ops;

#[tauri::command]
pub(crate) async fn refresh_all_quotas(app: tauri::State<'_, App>) -> Result<String, String> {
    Ok(ops::quota::refresh_all(&app.inner().clone()).await)
}

#[tauri::command]
pub(crate) async fn refresh_quota_for_sub(
    app: tauri::State<'_, App>,
    sub_id: String,
) -> Result<serde_json::Value, String> {
    Ok(ops::quota::refresh_for_sub(&app.inner().clone(), &sub_id).await)
}
