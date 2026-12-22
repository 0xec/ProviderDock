use super::App;
use crate::ops;
use serde_json::Value;

#[tauri::command]
pub(crate) fn get_cloud_sync_state(app: tauri::State<'_, App>) -> Value {
    ops::cloud_sync::get_cloud_sync_state(&app.inner().clone())
}

#[tauri::command]
pub(crate) fn save_cloud_sync_config(
    app: tauri::State<'_, App>,
    input: ops::cloud_sync::CloudSyncConfigInput,
) -> Result<String, String> {
    ops::cloud_sync::save_cloud_sync_config(&app.inner().clone(), input)
}

#[tauri::command]
pub(crate) fn clear_cloud_sync_config(
    app: tauri::State<'_, App>,
    provider: Option<String>,
) -> Result<String, String> {
    ops::cloud_sync::clear_cloud_sync_config(&app.inner().clone(), provider)
}

#[tauri::command]
pub(crate) fn toggle_cloud_sync_provider(
    app: tauri::State<'_, App>,
    provider: String,
    enabled: bool,
) -> Result<String, String> {
    ops::cloud_sync::toggle_cloud_sync_provider(&app.inner().clone(), provider, enabled)
}

#[tauri::command]
pub(crate) async fn test_cloud_sync_connection(
    app: tauri::State<'_, App>,
    input: ops::cloud_sync::CloudSyncConfigInput,
) -> Result<String, String> {
    ops::cloud_sync::test_cloud_sync_connection(&app.inner().clone(), input).await
}

#[tauri::command]
pub(crate) async fn upload_cloud_sync(app: tauri::State<'_, App>) -> Result<String, String> {
    ops::cloud_sync::upload_cloud_sync(&app.inner().clone()).await
}

#[tauri::command]
pub(crate) async fn download_cloud_sync(app: tauri::State<'_, App>) -> Result<String, String> {
    ops::cloud_sync::download_cloud_sync(&app.inner().clone()).await
}

#[tauri::command]
pub(crate) fn open_icloud_sync_dir(app: tauri::State<'_, App>) -> Result<String, String> {
    ops::cloud_sync::open_icloud_sync_dir(&app.inner().clone())
}
