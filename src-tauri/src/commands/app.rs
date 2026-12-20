use super::App;
use crate::{ops, paths, snapshot, updater};
use serde_json::{json, Value};

#[tauri::command]
pub(crate) fn get_snapshot(app: tauri::State<'_, App>) -> Value {
    let hub = app.inner().clone();
    json!({
        "agents": snapshot::agents_model(&hub),
        "subscriptions": snapshot::subscriptions_model(&hub),
        "providers": snapshot::provider_catalog_model(),
        "mcpServers": ops::mcp::mcp_servers(&hub),
        "skills": ops::skills_ops::skills_model(&hub),
        "skillAgents": ops::skills_ops::skill_agents_model(),
        "usageLogs": ops::usage::logs(&hub, 1000),
        "settings": ops::settings::get_settings(&hub),
        "centralSkillsDir": paths::central_skills_dir().to_string_lossy().to_string(),
    })
}

#[tauri::command]
pub(crate) fn get_floating_widget_snapshot(app: tauri::State<'_, App>) -> Value {
    let hub = app.inner().clone();
    let mut base = snapshot::floating_widget_snapshot(&hub);
    base["settings"] = ops::settings::get_settings(&hub);
    base
}

#[tauri::command]
pub(crate) fn get_available_update(app: tauri::State<'_, App>) -> Option<updater::UpdateInfo> {
    app.available_update()
}

#[tauri::command]
pub(crate) fn gateway_running(app: tauri::State<'_, App>) -> bool {
    app.gateway.is_running()
}

#[tauri::command]
pub(crate) async fn check_for_updates() -> Result<updater::UpdateInfo, String> {
    let current = env!("CARGO_PKG_VERSION");
    updater::check_latest_version(current)
        .await
        .ok_or_else(|| "无法检查更新".to_string())
}
