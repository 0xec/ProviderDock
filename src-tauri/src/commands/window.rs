use super::App;
use crate::window;

#[tauri::command]
pub(crate) async fn toggle_floating_widget(
    app: tauri::AppHandle,
    state: tauri::State<'_, App>,
) -> Result<bool, String> {
    window::toggle_floating_widget(&app, &state.inner().clone())
}

#[tauri::command]
pub(crate) fn set_floating_always_on_top(
    app: tauri::AppHandle,
    state: tauri::State<'_, App>,
    always_on_top: bool,
) -> Result<bool, String> {
    window::set_floating_always_on_top(&app, &state.inner().clone(), always_on_top)
}

#[tauri::command]
pub(crate) fn set_floating_opacity(
    app: tauri::AppHandle,
    state: tauri::State<'_, App>,
    opacity: f64,
) -> Result<f64, String> {
    window::set_floating_opacity(&app, &state.inner().clone(), opacity)
}

#[tauri::command]
pub(crate) fn open_log_directory() -> String {
    window::open_log_directory()
}

#[tauri::command]
pub(crate) fn open_backup_directory() -> String {
    window::open_backup_directory()
}

#[tauri::command]
pub(crate) fn open_skills_directory() -> String {
    window::open_skills_directory()
}
