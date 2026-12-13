use super::App;
use crate::ops;

#[tauri::command]
pub(crate) fn save_mcp_server(
    app: tauri::State<'_, App>,
    mcp_id: String,
    name: String,
    transport: String,
    desc: String,
    headers: Option<std::collections::HashMap<String, String>>,
    env: Option<std::collections::HashMap<String, String>>,
) -> String {
    ops::mcp::save_mcp_server(
        &app.inner().clone(),
        &mcp_id,
        &name,
        &transport,
        &desc,
        headers.as_ref(),
        env.as_ref(),
    )
}

#[tauri::command]
pub(crate) fn delete_mcp_server(app: tauri::State<'_, App>, mcp_id: String) -> String {
    ops::mcp::delete_mcp_server(&app.inner().clone(), &mcp_id)
}

#[tauri::command]
pub(crate) fn toggle_mcp_target(app: tauri::State<'_, App>, mcp_id: String, agent_id: String) -> String {
    ops::mcp::toggle_mcp_target(&app.inner().clone(), &mcp_id, &agent_id)
}

#[tauri::command]
pub(crate) fn scan_agent_mcp_servers(app: tauri::State<'_, App>) -> String {
    ops::mcp::scan_mcp(&app.inner().clone())
}

#[tauri::command]
pub(crate) fn sync_all_mcp_servers(app: tauri::State<'_, App>) -> String {
    ops::mcp::sync_all_mcp(&app.inner().clone())
}

#[tauri::command]
pub(crate) async fn test_mcp_server(
    app: tauri::State<'_, App>,
    mcp_id: String,
) -> Result<ops::mcp_probe::McpTestResult, String> {
    Ok(ops::mcp::test_mcp_server(&app.inner().clone(), &mcp_id).await)
}
