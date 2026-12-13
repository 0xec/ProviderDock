//! Tauri command surface and application bootstrap.
//!
//! Commands are thin adapters: argument marshalling plus one call into the
//! service/domain layers (`ops::*`, `state::*`, `window::*`). All business
//! logic lives behind those seams; window lifecycle and tray live in `window`.

mod agents;
mod analytics;
mod autostart;
mod cloud_sync;
mod crypto;
mod gateway;
mod icons;
mod logger;
mod model;
mod modelsdev;
mod ops;
mod paths;
mod protocol;
mod providers;
mod quota;
mod skills;
mod state;
mod storage;
#[cfg(test)]
mod tests;
mod updater;
mod usage_import;
mod util;
mod widget_sync;
mod window;

use serde_json::Value;
use std::sync::atomic::Ordering;
use tauri::Manager;

type App = state::AppState;

// ---------- Snapshot & agent plan commands ----------

#[tauri::command]
fn get_snapshot(app: tauri::State<'_, App>) -> Value {
    let hub = app.inner().clone();
    serde_json::json!({
        "agents": state::agents_model(&hub),
        "subscriptions": state::subscriptions_model(&hub),
        "providers": state::provider_catalog_model(),
        "mcpServers": ops::mcp::mcp_servers(&hub),
        "skills": ops::skills_ops::skills_model(&hub),
        "skillAgents": ops::skills_ops::skill_agents_model(),
        "usageLogs": ops::usage::logs(&hub, 1000),
        "settings": ops::settings::get_settings(&hub),
        "centralSkillsDir": paths::central_skills_dir().to_string_lossy().to_string(),
    })
}

#[tauri::command]
fn toggle_agent_enabled(app: tauri::State<'_, App>, agent_id: String) -> String {
    ops::agents_ops::toggle_agent_enabled(&app.inner().clone(), &agent_id).unwrap_or_default()
}

#[tauri::command]
fn set_agent_route_mode(app: tauri::State<'_, App>, agent_id: String, mode: String) -> String {
    ops::agents_ops::set_agent_route_mode(&app.inner().clone(), &agent_id, &mode).unwrap_or_default()
}

#[tauri::command]
fn toggle_model_binding(
    app: tauri::State<'_, App>,
    agent_id: String,
    sub_id: String,
    model_id: String,
) -> String {
    ops::agents_ops::toggle_model_binding(&app.inner().clone(), &agent_id, &sub_id, &model_id)
        .unwrap_or_default()
}

#[tauri::command]
fn toggle_all_models_for_sub(
    app: tauri::State<'_, App>,
    agent_id: String,
    sub_id: String,
) -> String {
    ops::agents_ops::toggle_all_models_for_sub(&app.inner().clone(), &agent_id, &sub_id)
        .unwrap_or_default()
}

#[tauri::command]
fn move_model_binding(
    app: tauri::State<'_, App>,
    agent_id: String,
    from_index: usize,
    to_index: usize,
) -> String {
    ops::agents_ops::move_model_binding(&app.inner().clone(), &agent_id, from_index, to_index)
        .unwrap_or_default()
}

#[tauri::command]
fn set_default_model(
    app: tauri::State<'_, App>,
    agent_id: String,
    sub_id: String,
    model_id: String,
) -> String {
    ops::agents_ops::set_default_model(&app.inner().clone(), &agent_id, &sub_id, &model_id)
        .unwrap_or_default()
}

#[tauri::command]
fn preview_agent_config(app: tauri::State<'_, App>, agent_id: String) -> String {
    ops::agents_ops::preview_agent_config(&app.inner().clone(), &agent_id)
}

#[tauri::command]
fn sync_agent_config(app: tauri::State<'_, App>, agent_id: String) -> String {
    ops::agents_ops::sync_agent_config(&app.inner().clone(), &agent_id).unwrap_or_default()
}

#[tauri::command]
fn read_agent_config_file(agent_id: String) -> Result<agents::CurrentConfigView, String> {
    ops::agents_ops::read_agent_config_file(&agent_id)
}

#[tauri::command]
fn reset_agent_to_default(app: tauri::State<'_, App>, agent_id: String) -> Result<String, String> {
    ops::agents_ops::reset_agent_to_default(&app.inner().clone(), &agent_id)
}

#[tauri::command]
fn save_agent_env(
    app: tauri::State<'_, App>,
    agent_id: String,
    env: std::collections::BTreeMap<String, String>,
) -> Result<String, String> {
    ops::agents_ops::save_agent_env(&app.inner().clone(), &agent_id, env)
}

// ---------- Subscription commands ----------

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn save_subscription_account(
    app: tauri::State<'_, App>,
    sub_id: String,
    provider_id: String,
    name: String,
    endpoint: String,
    quota_endpoint: String,
    api_key: String,
    team_id: String,
    project_id: String,
    refresh_minutes: i32,
    quota_mode: String,
    protocol: String,
    show_in_floating: Option<bool>,
) -> Result<Value, String> {
    let hub = app.inner().clone();
    let (id, toast) = ops::subscriptions::save_subscription(
        &hub,
        &sub_id,
        &provider_id,
        &name,
        &endpoint,
        &quota_endpoint,
        &api_key,
        &team_id,
        &project_id,
        refresh_minutes,
        &quota_mode,
        &protocol,
        show_in_floating.unwrap_or(true),
    );
    // Save & Query: an account with a key queries its quota immediately.
    if let Some(new_id) = id.as_ref() {
        if let Some(sub) = hub.find_sub(new_id) {
            if !sub.api_key.trim().is_empty() && sub.quota_mode != model::QuotaMode::None {
                let _ = state::fetch_quota_for(&hub, &sub).await;
            }
        }
    }
    Ok(serde_json::json!({"id": id, "toast": toast}))
}

#[tauri::command]
fn move_subscription(
    app: tauri::State<'_, App>,
    from_index: usize,
    to_index: usize,
) -> Result<String, String> {
    ops::subscriptions::move_subscription(&app.inner().clone(), from_index, to_index)
}

#[tauri::command]
fn delete_subscription_account(app: tauri::State<'_, App>, sub_id: String) -> String {
    ops::subscriptions::delete_subscription(&app.inner().clone(), &sub_id)
}

#[tauri::command]
fn toggle_subscription_floating(app: tauri::State<'_, App>, sub_id: String) -> String {
    ops::subscriptions::toggle_subscription_floating(&app.inner().clone(), &sub_id)
}

#[tauri::command]
fn update_model_limits(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_id: String,
    ctx_k: i32,
    out_k: i32,
) -> String {
    ops::subscriptions::update_model_limits(&app.inner().clone(), &sub_id, &model_id, ctx_k, out_k)
}

#[tauri::command]
fn update_model_display_name(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_id: String,
    display_name: String,
) -> String {
    ops::subscriptions::update_model_display_name(&app.inner().clone(), &sub_id, &model_id, &display_name)
}

#[tauri::command]
fn toggle_model_modality(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_id: String,
    modality: String,
) -> String {
    ops::subscriptions::toggle_model_modality(&app.inner().clone(), &sub_id, &model_id, &modality)
}

#[tauri::command]
fn toggle_model_reasoning(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_id: String,
    level: String,
) -> String {
    ops::subscriptions::toggle_model_reasoning(&app.inner().clone(), &sub_id, &model_id, &level)
}

#[tauri::command]
fn remote_catalog_for_sub(app: tauri::State<'_, App>, sub_id: String) -> Vec<String> {
    ops::subscriptions::remote_catalog_for_sub(&app.inner().clone(), &sub_id)
}

#[tauri::command]
fn add_models_to_sub(app: tauri::State<'_, App>, sub_id: String, model_ids: Vec<String>) -> String {
    ops::subscriptions::add_models_to_sub(&app.inner().clone(), &sub_id, &model_ids)
}

#[tauri::command]
fn remove_models_from_sub(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_ids: Vec<String>,
) -> String {
    ops::subscriptions::remove_models_from_sub(&app.inner().clone(), &sub_id, &model_ids)
}

#[tauri::command]
async fn fetch_remote_models_for_sub(
    app: tauri::State<'_, App>,
    sub_id: String,
) -> Result<Value, String> {
    match ops::subscriptions::fetch_remote_models(&app.inner().clone(), &sub_id).await {
        Ok(toast) => Ok(serde_json::json!({"ok": true, "toast": toast})),
        Err(e) => Ok(
            serde_json::json!({"ok": false, "toast": format!("⚠ 拉取 /models 失败: {}", e), "error": e}),
        ),
    }
}

#[tauri::command]
async fn enrich_model_from_models_dev(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_id: String,
) -> Result<String, String> {
    Ok(
        ops::subscriptions::enrich_model_from_models_dev(&app.inner().clone(), &sub_id, &model_id)
            .await,
    )
}

#[tauri::command]
async fn refresh_models_dev_catalog(app: tauri::State<'_, App>) -> Result<String, String> {
    let hub = app.inner().clone();
    Ok(match hub.models_dev.refresh_from_remote().await {
        Ok(count) => format!("✓ 已从 models.dev 同步 {} 个模型参数", count),
        Err(e) => format!("models.dev 同步失败: {}", e),
    })
}

// ---------- MCP commands ----------

#[tauri::command]
fn save_mcp_server(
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
fn delete_mcp_server(app: tauri::State<'_, App>, mcp_id: String) -> String {
    ops::mcp::delete_mcp_server(&app.inner().clone(), &mcp_id)
}

#[tauri::command]
fn toggle_mcp_target(app: tauri::State<'_, App>, mcp_id: String, agent_id: String) -> String {
    ops::mcp::toggle_mcp_target(&app.inner().clone(), &mcp_id, &agent_id)
}

#[tauri::command]
fn scan_agent_mcp_servers(app: tauri::State<'_, App>) -> String {
    ops::mcp::scan_mcp(&app.inner().clone())
}

#[tauri::command]
fn sync_all_mcp_servers(app: tauri::State<'_, App>) -> String {
    ops::mcp::sync_all_mcp(&app.inner().clone())
}

#[tauri::command]
async fn test_mcp_server(
    app: tauri::State<'_, App>,
    mcp_id: String,
) -> Result<ops::mcp_probe::McpTestResult, String> {
    Ok(ops::mcp::test_mcp_server(&app.inner().clone(), &mcp_id).await)
}

// ---------- Skills commands ----------

#[tauri::command]
fn scan_agent_skills(app: tauri::State<'_, App>) -> String {
    ops::skills_ops::scan_skills(&app.inner().clone())
}

#[tauri::command]
fn toggle_skill_target(app: tauri::State<'_, App>, skill_id: String, agent_id: String) -> String {
    ops::skills_ops::toggle_skill_target(&app.inner().clone(), &skill_id, &agent_id)
}

#[tauri::command]
fn delete_skill(app: tauri::State<'_, App>, skill_id: String) -> String {
    ops::skills_ops::delete_skill(&app.inner().clone(), &skill_id)
}

#[tauri::command]
async fn search_skills_sh(query: String) -> Result<Value, String> {
    Ok(match ops::skills_ops::search_skills(&query).await {
        Ok(results) => serde_json::json!({"ok": true, "results": results}),
        Err(e) => serde_json::json!({"ok": false, "error": e, "results": []}),
    })
}

#[tauri::command]
async fn install_skills_from_sh(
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
async fn check_skill_updates(app: tauri::State<'_, App>) -> Result<String, String> {
    let hub = app.inner().clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || ops::skills_ops::check_skill_updates(&hub))
            .await
            .unwrap_or_default(),
    )
}

#[tauri::command]
async fn update_skill(app: tauri::State<'_, App>, skill_id: String) -> Result<String, String> {
    let hub = app.inner().clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || ops::skills_ops::update_skills(&hub, &[skill_id]))
            .await
            .unwrap_or_default(),
    )
}

#[tauri::command]
async fn update_all_skills(app: tauri::State<'_, App>) -> Result<String, String> {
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

// ---------- Analytics commands ----------

#[tauri::command]
fn compute_analytics(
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
fn get_usage_logs_page(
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
fn clear_usage_logs(app: tauri::State<'_, App>) -> String {
    ops::usage::clear_logs(&app.inner().clone())
}

#[tauri::command]
async fn sync_local_usage(
    app: tauri::State<'_, App>,
    reset_cursors: Option<bool>,
) -> Result<Value, String> {
    let hub = app.inner().clone();
    let reset = reset_cursors.unwrap_or(false);
    tokio::task::spawn_blocking(move || ops::usage::sync_local(&hub, reset))
        .await
        .map_err(|e| format!("同步本地用量失败: {}", e))
}

// ---------- Quota refresh commands ----------

#[tauri::command]
async fn refresh_all_quotas(app: tauri::State<'_, App>) -> Result<String, String> {
    let hub = app.inner().clone();
    let subs = hub.subs();
    let mut triggered = 0;
    for sub in subs {
        if sub.api_key.trim().is_empty() || sub.quota_mode == model::QuotaMode::None {
            continue;
        }
        triggered += 1;
        let _ = state::fetch_quota_for(&hub, &sub).await;
    }
    Ok(if triggered > 0 {
        format!("⟳ 已刷新 {} 个订阅额度", triggered)
    } else {
        "✓ 本地状态已同步（配置 API Key 后可实时拉取额度）".to_string()
    })
}

#[tauri::command]
async fn refresh_quota_for_sub(
    app: tauri::State<'_, App>,
    sub_id: String,
) -> Result<Value, String> {
    let hub = app.inner().clone();
    let sub = match hub.find_sub(&sub_id) {
        Some(s) => s,
        None => return Ok(serde_json::json!({"ok": false, "toast": "未找到要刷新的订阅"})),
    };
    if sub.api_key.trim().is_empty() {
        return Ok(serde_json::json!({"ok": false, "toast": format!("⚠ 「{}」未配置 API Key，无法刷新额度", sub.name)}));
    }
    if sub.quota_mode == model::QuotaMode::None {
        return Ok(serde_json::json!({"ok": false, "toast": format!("「{}」已关闭额度查询", sub.name)}));
    }
    Ok(match state::fetch_quota_for(&hub, &sub).await {
        Ok(_) => serde_json::json!({"ok": true, "toast": format!("✓ 已刷新「{}」额度", sub.name)}),
        Err(e) => {
            serde_json::json!({"ok": false, "toast": format!("⚠ {} 额度刷新失败: {}", sub.name, e)})
        }
    })
}

// ---------- Settings, icons & gateway commands ----------

#[tauri::command]
fn icon_data_uri(app: tauri::State<'_, App>, name: String, color_hex: String) -> String {
    ops::settings::icon_data_uri(&app.inner().clone(), &name, &color_hex)
}

#[tauri::command]
fn get_settings(app: tauri::State<'_, App>) -> Value {
    ops::settings::get_settings(&app.inner().clone())
}

#[tauri::command]
fn set_setting(app: tauri::State<'_, App>, key: String, value: String) -> String {
    ops::settings::set_setting_value(&app.inner().clone(), &key, &value)
}

#[tauri::command]
fn set_gateway_port(app: tauri::State<'_, App>, port: u16) -> String {
    ops::settings::set_gateway_port(&app.inner().clone(), port)
}

#[tauri::command]
fn gateway_toggle(app: tauri::State<'_, App>) -> String {
    ops::settings::gateway_toggle(&app.inner().clone())
}

#[tauri::command]
fn gateway_start(app: tauri::State<'_, App>) -> String {
    ops::settings::gateway_start(&app.inner().clone())
}

#[tauri::command]
fn gateway_stop(app: tauri::State<'_, App>) -> String {
    ops::settings::gateway_stop(&app.inner().clone())
}

#[tauri::command]
fn open_log_directory() -> String {
    window::open_log_directory()
}

#[tauri::command]
fn open_backup_directory() -> String {
    window::open_backup_directory()
}

#[tauri::command]
fn get_cloud_sync_state(app: tauri::State<'_, App>) -> Value {
    ops::cloud_sync::get_cloud_sync_state(&app.inner().clone())
}

#[tauri::command]
fn save_cloud_sync_config(
    app: tauri::State<'_, App>,
    input: ops::cloud_sync::CloudSyncConfigInput,
) -> Result<String, String> {
    ops::cloud_sync::save_cloud_sync_config(&app.inner().clone(), input)
}

#[tauri::command]
fn clear_cloud_sync_config(app: tauri::State<'_, App>) -> Result<String, String> {
    ops::cloud_sync::clear_cloud_sync_config(&app.inner().clone())
}

#[tauri::command]
async fn test_cloud_sync_connection(
    app: tauri::State<'_, App>,
    input: ops::cloud_sync::CloudSyncConfigInput,
) -> Result<String, String> {
    ops::cloud_sync::test_cloud_sync_connection(&app.inner().clone(), input).await
}

#[tauri::command]
async fn upload_cloud_sync(app: tauri::State<'_, App>) -> Result<String, String> {
    ops::cloud_sync::upload_cloud_sync(&app.inner().clone()).await
}

#[tauri::command]
async fn download_cloud_sync(app: tauri::State<'_, App>) -> Result<String, String> {
    ops::cloud_sync::download_cloud_sync(&app.inner().clone()).await
}

#[tauri::command]
fn open_icloud_sync_dir(app: tauri::State<'_, App>) -> Result<String, String> {
    ops::cloud_sync::open_icloud_sync_dir(&app.inner().clone())
}

#[tauri::command]
fn gateway_running(app: tauri::State<'_, App>) -> bool {
    app.gateway.is_running()
}

// ---------- Float widget commands ----------

#[tauri::command]
async fn toggle_floating_widget(
    app: tauri::AppHandle,
    state: tauri::State<'_, App>,
) -> Result<bool, String> {
    window::toggle_floating_widget(&app, &state.inner().clone())
}

#[tauri::command]
fn set_floating_always_on_top(
    app: tauri::AppHandle,
    state: tauri::State<'_, App>,
    always_on_top: bool,
) -> Result<bool, String> {
    window::set_floating_always_on_top(&app, &state.inner().clone(), always_on_top)
}

#[tauri::command]
fn set_floating_opacity(
    app: tauri::AppHandle,
    state: tauri::State<'_, App>,
    opacity: f64,
) -> Result<f64, String> {
    window::set_floating_opacity(&app, &state.inner().clone(), opacity)
}

#[tauri::command]
async fn check_for_updates() -> Result<updater::UpdateInfo, String> {
    let current = env!("CARGO_PKG_VERSION");
    updater::check_latest_version(current)
        .await
        .ok_or_else(|| "无法检查更新".to_string())
}

/// Persisted background quota refresh: fires shortly after startup, then at
/// each subscription's configured interval.
fn spawn_quota_refresh_loop(state: App) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        let mut last_refreshed: std::collections::HashMap<String, std::time::Instant> =
            std::collections::HashMap::new();
        loop {
            let now = std::time::Instant::now();
            let subs = state.subs();
            let active_ids: std::collections::HashSet<String> =
                subs.iter().map(|s| s.id.clone()).collect();
            last_refreshed.retain(|id, _| active_ids.contains(id));

            for sub in subs {
                if sub.api_key.trim().is_empty() || sub.quota_mode == model::QuotaMode::None {
                    continue;
                }
                let interval = std::time::Duration::from_secs(
                    (sub.refresh_interval_minutes.max(1) as u64) * 60,
                );
                let due = last_refreshed
                    .get(&sub.id)
                    .map(|prev| now.duration_since(*prev) >= interval)
                    .unwrap_or(true);
                if !due {
                    continue;
                }
                last_refreshed.insert(sub.id.clone(), std::time::Instant::now());
                let _ = state::fetch_quota_for(&state, &sub).await;
            }
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        }
    });
}

/// 后台定时扫描各 Agent 本地用量日志：启动后延迟 5 秒首次执行，之后每 60 秒扫描一次。
fn spawn_local_usage_import_loop(state: App) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;
        loop {
            let hub = state.clone();
            let _ = tokio::task::spawn_blocking(move || {
                usage_import::run_all(&hub, false);
            })
            .await;
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    paths::migrate_legacy_app_dir();
    logger::info("providerdock.app", "Application starting");

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .on_window_event(|window, event| {
            // Closing the main window only hides it; the gateway and tray keep running.
            // On macOS the Dock icon is hidden too (Accessory policy) so the app only
            // lives in the menu bar until the window is reopened from the tray.
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    window::save_main_position(window);
                    let _ = window.hide();
                    #[cfg(target_os = "macos")]
                    window::set_dock_icon_visible(window.app_handle(), false);
                }
                if let tauri::WindowEvent::Focused(false) = event {
                    window::save_main_position(window);
                }
            }
            if window.label() == "float" {
                // Save after dragging settles instead of waiting for focus loss
                // or shutdown, both of which can be missed by force-quit.
                if let tauri::WindowEvent::Moved(position) = event {
                    window::save_float_position_after_move(window, *position);
                }
                // Keep these as immediate checkpoints for close, focus changes
                // and quit paths.
                if let tauri::WindowEvent::CloseRequested { .. } = event {
                    window::save_float_position(window);
                }
                if let tauri::WindowEvent::Focused(false) = event {
                    window::save_float_position(window);
                }
            }
        })
        .setup(|app| {
            // Register managed state *before* any window is created: window
            // event handlers (CloseRequested/Focused) save geometry via
            // win.state::<AppInner>(), which panics if manage() hasn't run yet.
            let state = state::AppInner::new();
            app.manage(state.clone());

            window::setup_tray(app.handle())?;
            state.set_app_handle(app.handle().clone());
            widget_sync::init_widget_refresh_listener(&state);
            widget_sync::sync_widget_state(&state);

            // Seed gateway port from settings.
            if let Ok(db) = state.db.lock() {
                let raw_port = db
                    .get_setting("gatewayPort", "18080")
                    .parse::<u16>()
                    .unwrap_or(18080);
                let port = if raw_port < 1024 { 18080 } else { raw_port };
                state.gateway.port.store(port, Ordering::SeqCst);
                let auto_start = db.get_setting("gatewayAutoStart", "false") == "true";
                drop(db);
                if auto_start {
                    state
                        .gateway
                        .start(port, state.clone(), state.models_dev.clone());
                }
            }

            // Restore the main window position saved at the last close/quit.
            window::restore_main_position(app.handle());

            // Silent start: keep the app in the menu bar only, no main window.
            window::apply_silent_start(app.handle(), &state);

            // Float widget visibility follows the user's setting (desktop companion page).
            window::create_startup_float(app.handle(), &state);

            // Background quota refresh loop.
            spawn_quota_refresh_loop(state.clone());

            // Background local usage import loop.
            spawn_local_usage_import_loop(state.clone());

            // Background cloud sync periodic pull & debounced auto upload loops.
            cloud_sync::spawn_background_loops(state.clone());

            // Background update check from GitHub releases.
            updater::spawn_check(app.handle().clone());

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_snapshot,
            toggle_agent_enabled,
            set_agent_route_mode,
            toggle_model_binding,
            toggle_all_models_for_sub,
            move_model_binding,
            set_default_model,
            preview_agent_config,
            sync_agent_config,
            read_agent_config_file,
            reset_agent_to_default,
            save_agent_env,
            save_subscription_account,
            move_subscription,
            delete_subscription_account,
            toggle_subscription_floating,
            update_model_limits,
            update_model_display_name,
            toggle_model_modality,
            toggle_model_reasoning,
            remote_catalog_for_sub,
            add_models_to_sub,
            remove_models_from_sub,
            fetch_remote_models_for_sub,
            enrich_model_from_models_dev,
            refresh_models_dev_catalog,
            save_mcp_server,
            delete_mcp_server,
            toggle_mcp_target,
            scan_agent_mcp_servers,
            sync_all_mcp_servers,
            test_mcp_server,
            scan_agent_skills,
            toggle_skill_target,
            delete_skill,
            search_skills_sh,
            install_skills_from_sh,
            check_skill_updates,
            update_skill,
            update_all_skills,
            compute_analytics,
            get_usage_logs_page,
            clear_usage_logs,
            sync_local_usage,
            refresh_all_quotas,
            refresh_quota_for_sub,
            icon_data_uri,
            get_settings,
            set_setting,
            set_gateway_port,
            gateway_toggle,
            gateway_start,
            gateway_stop,
            open_log_directory,
            open_backup_directory,
            get_cloud_sync_state,
            save_cloud_sync_config,
            clear_cloud_sync_config,
            test_cloud_sync_connection,
            upload_cloud_sync,
            download_cloud_sync,
            open_icloud_sync_dir,
            gateway_running,
            toggle_floating_widget,
            set_floating_always_on_top,
            set_floating_opacity,
            check_for_updates,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                window::show_main_window(app);
            }
            if let tauri::RunEvent::Exit = event {
                // Persist window positions before the process dies so the next
                // launch restores them (close-event saving alone misses apps
                // quit while the windows are still open).
                if let Some(w) = app.get_webview_window("float") {
                    window::save_float_position(&w.as_ref().window_ref());
                }
                if let Some(w) = app.get_webview_window("main") {
                    window::save_main_position(&w.as_ref().window_ref());
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (app, event);
        });
}
