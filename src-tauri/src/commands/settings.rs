use super::App;
use crate::ops;
use serde_json::Value;

#[tauri::command]
pub(crate) fn icon_data_uri(app: tauri::State<'_, App>, name: String, color_hex: String) -> String {
    ops::settings::icon_data_uri(&app.inner().clone(), &name, &color_hex)
}

#[tauri::command]
pub(crate) fn get_settings(app: tauri::State<'_, App>) -> Value {
    ops::settings::get_settings(&app.inner().clone())
}

#[tauri::command]
pub(crate) fn set_setting(app: tauri::State<'_, App>, key: String, value: String) -> String {
    ops::settings::set_setting_value(&app.inner().clone(), &key, &value)
}

#[tauri::command]
pub(crate) fn set_runtime_locale(app: tauri::State<'_, App>, locale: String) {
    ops::settings::set_runtime_locale(&app.inner().clone(), &locale);
}

#[tauri::command]
pub(crate) fn set_gateway_port(app: tauri::State<'_, App>, port: u16) -> String {
    ops::settings::set_gateway_port(&app.inner().clone(), port)
}

#[tauri::command]
pub(crate) fn set_gateway_api_key(app: tauri::State<'_, App>, api_key: String) -> String {
    ops::settings::set_gateway_api_key(&app.inner().clone(), &api_key)
}

#[tauri::command]
pub(crate) fn gateway_toggle(app: tauri::State<'_, App>) -> String {
    ops::settings::gateway_toggle(&app.inner().clone())
}

#[tauri::command]
pub(crate) fn gateway_start(app: tauri::State<'_, App>) -> String {
    ops::settings::gateway_start(&app.inner().clone())
}

#[tauri::command]
pub(crate) fn gateway_stop(app: tauri::State<'_, App>) -> String {
    ops::settings::gateway_stop(&app.inner().clone())
}
