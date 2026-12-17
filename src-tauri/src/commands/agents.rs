use super::App;

#[tauri::command]
pub(crate) fn toggle_agent_enabled(app: tauri::State<'_, App>, agent_id: String) -> String {
    crate::ops::agents_ops::toggle_agent_enabled(&app.inner().clone(), &agent_id).unwrap_or_default()
}

#[tauri::command]
pub(crate) fn set_lock_auxiliary_model(
    app: tauri::State<'_, App>,
    agent_id: String,
    enabled: bool,
) -> Result<String, String> {
    crate::ops::agents_ops::set_lock_auxiliary_model(&app.inner().clone(), &agent_id, enabled)
}

#[tauri::command]
pub(crate) fn set_thinking_level_mappings(
    app: tauri::State<'_, App>,
    agent_id: String,
    mappings: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
) -> Result<String, String> {
    crate::ops::agents_ops::set_thinking_level_mappings(&app.inner().clone(), &agent_id, mappings)
}

#[tauri::command]
pub(crate) fn set_agent_route_mode(app: tauri::State<'_, App>, agent_id: String, mode: String) -> String {
    crate::ops::agents_ops::set_agent_route_mode(&app.inner().clone(), &agent_id, &mode).unwrap_or_default()
}

#[tauri::command]
pub(crate) fn toggle_model_binding(
    app: tauri::State<'_, App>,
    agent_id: String,
    sub_id: String,
    model_id: String,
) -> String {
    crate::ops::agents_ops::toggle_model_binding(&app.inner().clone(), &agent_id, &sub_id, &model_id)
        .unwrap_or_default()
}

#[tauri::command]
pub(crate) fn toggle_all_models_for_sub(
    app: tauri::State<'_, App>,
    agent_id: String,
    sub_id: String,
) -> String {
    crate::ops::agents_ops::toggle_all_models_for_sub(&app.inner().clone(), &agent_id, &sub_id)
        .unwrap_or_default()
}

#[tauri::command]
pub(crate) fn move_model_binding(
    app: tauri::State<'_, App>,
    agent_id: String,
    from_index: usize,
    to_index: usize,
) -> String {
    crate::ops::agents_ops::move_model_binding(&app.inner().clone(), &agent_id, from_index, to_index)
        .unwrap_or_default()
}

#[tauri::command]
pub(crate) fn set_default_model(
    app: tauri::State<'_, App>,
    agent_id: String,
    sub_id: String,
    model_id: String,
) -> String {
    crate::ops::agents_ops::set_default_model(&app.inner().clone(), &agent_id, &sub_id, &model_id)
        .unwrap_or_default()
}

#[tauri::command]
pub(crate) fn preview_agent_config(app: tauri::State<'_, App>, agent_id: String) -> String {
    crate::ops::agents_ops::preview_agent_config(&app.inner().clone(), &agent_id)
}

#[tauri::command]
pub(crate) fn sync_agent_config(app: tauri::State<'_, App>, agent_id: String) -> String {
    crate::ops::agents_ops::sync_agent_config(&app.inner().clone(), &agent_id).unwrap_or_default()
}

#[tauri::command]
pub(crate) fn read_agent_config_file(agent_id: String) -> Result<crate::agents::CurrentConfigView, String> {
    crate::ops::agents_ops::read_agent_config_file(&agent_id)
}

#[tauri::command]
pub(crate) fn reset_agent_to_default(app: tauri::State<'_, App>, agent_id: String) -> Result<String, String> {
    crate::ops::agents_ops::reset_agent_to_default(&app.inner().clone(), &agent_id)
}

#[tauri::command]
pub(crate) fn save_agent_env(
    app: tauri::State<'_, App>,
    agent_id: String,
    env: std::collections::BTreeMap<String, String>,
) -> Result<String, String> {
    crate::ops::agents_ops::save_agent_env(&app.inner().clone(), &agent_id, env)
}
