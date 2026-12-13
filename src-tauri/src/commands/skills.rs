use super::App;
use crate::ops;
use serde_json::{json, Value};

#[tauri::command]
pub(crate) fn scan_agent_skills(app: tauri::State<'_, App>) -> String {
    ops::skills_ops::scan_skills(&app.inner().clone())
}

#[tauri::command]
pub(crate) fn toggle_skill_target(app: tauri::State<'_, App>, skill_id: String, agent_id: String) -> String {
    ops::skills_ops::toggle_skill_target(&app.inner().clone(), &skill_id, &agent_id)
}

#[tauri::command]
pub(crate) fn delete_skill(app: tauri::State<'_, App>, skill_id: String) -> String {
    ops::skills_ops::delete_skill(&app.inner().clone(), &skill_id)
}

#[tauri::command]
pub(crate) async fn search_skills_sh(query: String) -> Result<Value, String> {
    Ok(match ops::skills_ops::search_skills(&query).await {
        Ok(results) => json!({"ok": true, "results": results}),
        Err(e) => json!({"ok": false, "error": e, "results": []}),
    })
}

#[tauri::command]
pub(crate) async fn install_skills_from_sh(
    app: tauri::State<'_, App>,
    items: Vec<Value>,
) -> Result<String, String> {
    let hub = app.inner().clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || ops::skills_ops::install_skills(&hub, &items))
            .await
            .unwrap_or_default(),
    )
}

#[tauri::command]
pub(crate) async fn check_skill_updates(app: tauri::State<'_, App>) -> Result<String, String> {
    let hub = app.inner().clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || ops::skills_ops::check_skill_updates(&hub))
            .await
            .unwrap_or_default(),
    )
}

#[tauri::command]
pub(crate) async fn update_skill(app: tauri::State<'_, App>, skill_id: String) -> Result<String, String> {
    let hub = app.inner().clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || ops::skills_ops::update_skills(&hub, &[skill_id]))
            .await
            .unwrap_or_default(),
    )
}

#[tauri::command]
pub(crate) async fn update_all_skills(app: tauri::State<'_, App>) -> Result<String, String> {
    let hub = app.inner().clone();
    Ok(tauri::async_runtime::spawn_blocking(move || {
        let list = ops::skills_ops::skills_model(&hub);
        let ids: Vec<String> = list
            .iter()
            .filter(|m| {
                m.get("updateAvailable")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            })
            .filter_map(|m| m.get("id").and_then(|v| v.as_str()).map(String::from))
            .collect();
        ops::skills_ops::update_skills(&hub, &ids)
    })
    .await
    .unwrap_or_default())
}
