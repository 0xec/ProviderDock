mod agents;
mod analytics;
mod autostart;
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
mod widget_sync;

use serde_json::Value;
use std::sync::atomic::Ordering;
use tauri::image::Image;
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::TrayIconBuilder;
use tauri::Manager;

type App = state::AppState;

#[tauri::command]
fn get_snapshot(app: tauri::State<'_, App>) -> Value {
    let hub = app.inner().clone();
    serde_json::json!({
        "agents": state::agents_model(&hub),
        "subscriptions": state::subscriptions_model(&hub),
        "providers": state::provider_catalog_model(),
        "mcpServers": ops::mcp_servers(&hub),
        "skills": ops::skills_model(&hub),
        "skillAgents": ops::skill_agents_model(),
        "usageLogs": ops::logs(&hub, 1000),
        "settings": ops::get_settings(&hub),
        "centralSkillsDir": paths::central_skills_dir().to_string_lossy().to_string(),
    })
}

#[tauri::command]
fn toggle_agent_enabled(app: tauri::State<'_, App>, agent_id: String) -> String {
    ops::toggle_agent_enabled(&app.inner().clone(), &agent_id).unwrap_or_default()
}

#[tauri::command]
fn set_agent_route_mode(app: tauri::State<'_, App>, agent_id: String, mode: String) -> String {
    ops::set_agent_route_mode(&app.inner().clone(), &agent_id, &mode).unwrap_or_default()
}

#[tauri::command]
fn toggle_model_binding(
    app: tauri::State<'_, App>,
    agent_id: String,
    sub_id: String,
    model_id: String,
) -> String {
    ops::toggle_model_binding(&app.inner().clone(), &agent_id, &sub_id, &model_id)
        .unwrap_or_default()
}

#[tauri::command]
fn toggle_all_models_for_sub(
    app: tauri::State<'_, App>,
    agent_id: String,
    sub_id: String,
) -> String {
    ops::toggle_all_models_for_sub(&app.inner().clone(), &agent_id, &sub_id).unwrap_or_default()
}

#[tauri::command]
fn move_model_binding(
    app: tauri::State<'_, App>,
    agent_id: String,
    from_index: usize,
    to_index: usize,
) -> String {
    ops::move_model_binding(&app.inner().clone(), &agent_id, from_index, to_index)
        .unwrap_or_default()
}

#[tauri::command]
fn set_default_model(
    app: tauri::State<'_, App>,
    agent_id: String,
    sub_id: String,
    model_id: String,
) -> String {
    ops::set_default_model(&app.inner().clone(), &agent_id, &sub_id, &model_id).unwrap_or_default()
}

#[tauri::command]
fn preview_agent_config(app: tauri::State<'_, App>, agent_id: String) -> String {
    ops::preview_agent_config(&app.inner().clone(), &agent_id)
}

#[tauri::command]
fn sync_agent_config(app: tauri::State<'_, App>, agent_id: String) -> String {
    ops::sync_agent_config(&app.inner().clone(), &agent_id).unwrap_or_default()
}

#[tauri::command]
fn save_agent_env(
    app: tauri::State<'_, App>,
    agent_id: String,
    env: std::collections::BTreeMap<String, String>,
) -> Result<String, String> {
    ops::save_agent_env(&app.inner().clone(), &agent_id, env)
}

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
    let (id, toast) = ops::save_subscription(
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
fn delete_subscription_account(app: tauri::State<'_, App>, sub_id: String) -> String {
    ops::delete_subscription(&app.inner().clone(), &sub_id)
}

#[tauri::command]
fn toggle_subscription_floating(app: tauri::State<'_, App>, sub_id: String) -> String {
    ops::toggle_subscription_floating(&app.inner().clone(), &sub_id)
}

#[tauri::command]
fn update_model_limits(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_id: String,
    ctx_k: i32,
    out_k: i32,
) -> String {
    ops::update_model_limits(&app.inner().clone(), &sub_id, &model_id, ctx_k, out_k)
}

#[tauri::command]
fn update_model_display_name(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_id: String,
    display_name: String,
) -> String {
    ops::update_model_display_name(&app.inner().clone(), &sub_id, &model_id, &display_name)
}

#[tauri::command]
fn toggle_model_modality(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_id: String,
    modality: String,
) -> String {
    ops::toggle_model_modality(&app.inner().clone(), &sub_id, &model_id, &modality)
}

#[tauri::command]
fn toggle_model_reasoning(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_id: String,
    level: String,
) -> String {
    ops::toggle_model_reasoning(&app.inner().clone(), &sub_id, &model_id, &level)
}

#[tauri::command]
fn remote_catalog_for_sub(app: tauri::State<'_, App>, sub_id: String) -> Vec<String> {
    ops::remote_catalog_for_sub(&app.inner().clone(), &sub_id)
}

#[tauri::command]
fn add_models_to_sub(app: tauri::State<'_, App>, sub_id: String, model_ids: Vec<String>) -> String {
    ops::add_models_to_sub(&app.inner().clone(), &sub_id, &model_ids)
}

#[tauri::command]
fn remove_models_from_sub(
    app: tauri::State<'_, App>,
    sub_id: String,
    model_ids: Vec<String>,
) -> String {
    ops::remove_models_from_sub(&app.inner().clone(), &sub_id, &model_ids)
}

#[tauri::command]
async fn fetch_remote_models_for_sub(
    app: tauri::State<'_, App>,
    sub_id: String,
) -> Result<Value, String> {
    match ops::fetch_remote_models(&app.inner().clone(), &sub_id).await {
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
    Ok(ops::enrich_model_from_models_dev(&app.inner().clone(), &sub_id, &model_id).await)
}

#[tauri::command]
async fn refresh_models_dev_catalog(app: tauri::State<'_, App>) -> Result<String, String> {
    let hub = app.inner().clone();
    Ok(match hub.models_dev.refresh_from_remote().await {
        Ok(count) => format!("✓ 已从 models.dev 同步 {} 个模型参数", count),
        Err(e) => format!("models.dev 同步失败: {}", e),
    })
}

#[tauri::command]
fn save_mcp_server(
    app: tauri::State<'_, App>,
    mcp_id: String,
    name: String,
    transport: String,
    desc: String,
) -> String {
    ops::save_mcp_server(&app.inner().clone(), &mcp_id, &name, &transport, &desc)
}

#[tauri::command]
fn delete_mcp_server(app: tauri::State<'_, App>, mcp_id: String) -> String {
    ops::delete_mcp_server(&app.inner().clone(), &mcp_id)
}

#[tauri::command]
fn toggle_mcp_target(app: tauri::State<'_, App>, mcp_id: String, agent_id: String) -> String {
    ops::toggle_mcp_target(&app.inner().clone(), &mcp_id, &agent_id)
}

#[tauri::command]
fn scan_agent_mcp_servers(app: tauri::State<'_, App>) -> String {
    ops::scan_mcp(&app.inner().clone())
}

#[tauri::command]
fn sync_all_mcp_servers(app: tauri::State<'_, App>) -> String {
    ops::sync_all_mcp(&app.inner().clone())
}

#[tauri::command]
fn scan_agent_skills(app: tauri::State<'_, App>) -> String {
    ops::scan_skills(&app.inner().clone())
}

#[tauri::command]
fn toggle_skill_target(app: tauri::State<'_, App>, skill_id: String, agent_id: String) -> String {
    ops::toggle_skill_target(&app.inner().clone(), &skill_id, &agent_id)
}

#[tauri::command]
fn delete_skill(app: tauri::State<'_, App>, skill_id: String) -> String {
    ops::delete_skill(&app.inner().clone(), &skill_id)
}

#[tauri::command]
async fn search_skills_sh(query: String) -> Result<Value, String> {
    Ok(match ops::search_skills(&query).await {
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
        tauri::async_runtime::spawn_blocking(move || ops::install_skills(&hub, &items))
            .await
            .unwrap_or_default(),
    )
}

#[tauri::command]
async fn check_skill_updates(app: tauri::State<'_, App>) -> Result<String, String> {
    let hub = app.inner().clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || ops::check_skill_updates(&hub))
            .await
            .unwrap_or_default(),
    )
}

#[tauri::command]
async fn update_skill(app: tauri::State<'_, App>, skill_id: String) -> Result<String, String> {
    let hub = app.inner().clone();
    Ok(
        tauri::async_runtime::spawn_blocking(move || ops::update_skills(&hub, &[skill_id]))
            .await
            .unwrap_or_default(),
    )
}

#[tauri::command]
async fn update_all_skills(app: tauri::State<'_, App>) -> Result<String, String> {
    let hub = app.inner().clone();
    Ok(tauri::async_runtime::spawn_blocking(move || {
        let list = ops::skills_model(&hub);
        let ids: Vec<String> = list
            .iter()
            .filter(|m| {
                m.get("updateAvailable")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            })
            .filter_map(|m| m.get("id").and_then(|v| v.as_str()).map(String::from))
            .collect();
        ops::update_skills(&hub, &ids)
    })
    .await
    .unwrap_or_default())
}

#[tauri::command]
fn compute_analytics(
    app: tauri::State<'_, App>,
    agent_filter: String,
    metric_idx: i32,
    range: Option<String>,
) -> Value {
    ops::analytics(
        &app.inner().clone(),
        &agent_filter,
        metric_idx,
        range.as_deref().unwrap_or("30"),
    )
}

#[tauri::command]
fn get_usage_logs_page(
    app: tauri::State<'_, App>,
    agent_filter: String,
    range: String,
    page: i64,
    page_size: i64,
) -> Value {
    ops::logs_page(&app.inner().clone(), &agent_filter, &range, page, page_size)
}

#[tauri::command]
fn clear_usage_logs(app: tauri::State<'_, App>) -> String {
    ops::clear_logs(&app.inner().clone())
}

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
        return Ok(
            serde_json::json!({"ok": false, "toast": format!("⚠ 「{}」未配置 API Key，无法刷新额度", sub.name)}),
        );
    }
    if sub.quota_mode == model::QuotaMode::None {
        return Ok(
            serde_json::json!({"ok": false, "toast": format!("「{}」已关闭额度查询", sub.name)}),
        );
    }
    Ok(match state::fetch_quota_for(&hub, &sub).await {
        Ok(_) => serde_json::json!({"ok": true, "toast": format!("✓ 已刷新「{}」额度", sub.name)}),
        Err(e) => {
            serde_json::json!({"ok": false, "toast": format!("⚠ {} 额度刷新失败: {}", sub.name, e)})
        }
    })
}

#[tauri::command]
fn icon_data_uri(app: tauri::State<'_, App>, name: String, color_hex: String) -> String {
    ops::icon_data_uri(&app.inner().clone(), &name, &color_hex)
}

#[tauri::command]
fn get_settings(app: tauri::State<'_, App>) -> Value {
    ops::get_settings(&app.inner().clone())
}

#[tauri::command]
fn set_setting(app: tauri::State<'_, App>, key: String, value: String) -> String {
    ops::set_setting_value(&app.inner().clone(), &key, &value)
}

#[tauri::command]
fn set_gateway_port(app: tauri::State<'_, App>, port: u16) -> String {
    ops::set_gateway_port(&app.inner().clone(), port)
}

#[tauri::command]
fn gateway_toggle(app: tauri::State<'_, App>) -> String {
    ops::gateway_toggle(&app.inner().clone())
}

#[tauri::command]
fn gateway_start(app: tauri::State<'_, App>) -> String {
    ops::gateway_start(&app.inner().clone())
}

#[tauri::command]
fn gateway_stop(app: tauri::State<'_, App>) -> String {
    ops::gateway_stop(&app.inner().clone())
}

#[tauri::command]
fn open_log_directory(app: tauri::State<'_, App>) -> String {
    let dir = paths::logs_dir();
    let _ = std::fs::create_dir_all(&dir);
    open_path(&dir.to_string_lossy());
    let _ = &app;
    String::new()
}

#[tauri::command]
fn open_backup_directory() -> String {
    let dir = paths::backups_dir();
    let _ = std::fs::create_dir_all(&dir);
    open_path(&dir.to_string_lossy());
    String::new()
}

#[tauri::command]
fn gateway_running(app: tauri::State<'_, App>) -> bool {
    app.gateway.is_running()
}

#[tauri::command]
async fn toggle_floating_widget(
    app: tauri::AppHandle,
    state: tauri::State<'_, App>,
) -> Result<bool, String> {
    if let Some(w) = app.get_webview_window("float") {
        let visible = w.is_visible().unwrap_or(false);
        if visible {
            let _ = w.hide();
            Ok(false)
        } else {
            let _ = w.show();
            let _ = w.set_focus();
            Ok(true)
        }
    } else {
        create_float_window(&app, &state.inner().clone()).map(|_| true)
    }
}

pub fn create_float_window(app: &tauri::AppHandle, state: &state::AppState) -> Result<(), String> {
    use tauri::{WebviewUrl, WebviewWindowBuilder};
    let pill = crate::ops::get_setting(state, "winWidgetMode")
        .map(|v| v == "1")
        .unwrap_or(false);
    let always_on_top = crate::ops::get_setting(state, "floatAlwaysOnTop")
        .map(|v| v != "0" && v != "false")
        .unwrap_or(true);
    let (w, h) = if pill { (210.0, 46.0) } else { (380.0, 330.0) };
    let mut builder =
        WebviewWindowBuilder::new(app, "float", WebviewUrl::App("index.html?float=1".into()))
            .title("AI 额度总览")
            .inner_size(w, h)
            .decorations(false)
            .transparent(true)
            .background_color(tauri::window::Color(0, 0, 0, 0))
            .resizable(true)
            .always_on_top(always_on_top)
            .skip_taskbar(true)
            .shadow(false);
    #[cfg(target_os = "macos")]
    {
        builder = builder.visible_on_all_workspaces(true);
    }
    let win = builder.build().map_err(|e| e.to_string())?;
    restore_float_position(app, state, &win);
    let _ = win.show();
    Ok(())
}

/// Restores the float window position saved at the last close. Falls back to
/// (0, 0) when the saved point is off every connected monitor (e.g. a display
/// was disconnected since the last session).
fn restore_float_position(
    app: &tauri::AppHandle,
    state: &state::AppState,
    win: &tauri::WebviewWindow,
) {
    let (Some(raw_x), Some(raw_y)) = (
        crate::ops::get_setting(state, "floatPosX")
            .and_then(|v| v.parse::<f64>().ok()),
        crate::ops::get_setting(state, "floatPosY")
            .and_then(|v| v.parse::<f64>().ok()),
    ) else {
        return; // No saved position: keep the default placement.
    };
    // Older builds stored physical pixels; values far outside the primary
    // display's logical bounds are treated as physical and divided by scale.
    let (x, y) = {
        let primary = app.primary_monitor().ok().flatten();
        let (pw, ph) = primary
            .as_ref()
            .map(|m| {
                let s = m.size().to_logical::<f64>(m.scale_factor());
                (s.width, s.height)
            })
            .unwrap_or((1920.0, 1080.0));
        let scale = primary.map(|m| m.scale_factor()).unwrap_or(1.0);
        let looks_physical = raw_x > pw * 1.5 || raw_y > ph * 1.5;
        if looks_physical {
            (raw_x / scale, raw_y / scale)
        } else {
            (raw_x, raw_y)
        }
    };

    let monitors = app.available_monitors().unwrap_or_default();
    let on_screen = monitors.iter().any(|m| {
        let p = m.position().to_logical::<f64>(m.scale_factor());
        let s = m.size().to_logical::<f64>(m.scale_factor());
        x >= p.x
            && y >= p.y
            && x <= p.x + s.width - 1.0
            && y <= p.y + s.height - 1.0
    });
    if on_screen {
        let _ = win.set_position(tauri::LogicalPosition::new(x, y));
    } else {
        let _ = win.set_position(tauri::LogicalPosition::new(0.0, 0.0));
    }
}

fn save_float_position(win: &tauri::Window) {
    // Store logical pixels: restore_float_position() parses them as logical
    // and set_position() takes logical coordinates. Saving raw physical
    // values breaks restore on scaled (Retina) displays.
    if let Ok(p) = win.outer_position() {
        let scale = win.scale_factor().unwrap_or(1.0);
        let lx = p.x as f64 / scale;
        let ly = p.y as f64 / scale;
        crate::ops::set_setting(&win.state::<App>().inner().clone(), "floatPosX", &format!("{:.1}", lx));
        crate::ops::set_setting(&win.state::<App>().inner().clone(), "floatPosY", &format!("{:.1}", ly));
    }
}

fn save_main_position(win: &tauri::Window) {
    // Same logical-pixel convention as the float widget (see save_float_position).
    if let Ok(p) = win.outer_position() {
        let scale = win.scale_factor().unwrap_or(1.0);
        let lx = p.x as f64 / scale;
        let ly = p.y as f64 / scale;
        crate::ops::set_setting(&win.state::<App>().inner().clone(), "mainPosX", &format!("{:.1}", lx));
        crate::ops::set_setting(&win.state::<App>().inner().clone(), "mainPosY", &format!("{:.1}", ly));
    }
}

fn restore_main_position(app: &tauri::AppHandle, state: &state::AppState, win: &tauri::WebviewWindow) {
    let (Some(raw_x), Some(raw_y)) = (
        crate::ops::get_setting(state, "mainPosX")
            .and_then(|v| v.parse::<f64>().ok()),
        crate::ops::get_setting(state, "mainPosY")
            .and_then(|v| v.parse::<f64>().ok()),
    ) else {
        return; // No saved position: keep the configured default (centered).
    };
    let (x, y) = {
        let primary = app.primary_monitor().ok().flatten();
        let (pw, ph) = primary
            .as_ref()
            .map(|m| {
                let s = m.size().to_logical::<f64>(m.scale_factor());
                (s.width, s.height)
            })
            .unwrap_or((1920.0, 1080.0));
        let scale = primary.map(|m| m.scale_factor()).unwrap_or(1.0);
        let looks_physical = raw_x > pw * 1.5 || raw_y > ph * 1.5;
        if looks_physical {
            (raw_x / scale, raw_y / scale)
        } else {
            (raw_x, raw_y)
        }
    };
    let monitors = app.available_monitors().unwrap_or_default();
    let on_screen = monitors.iter().any(|m| {
        let p = m.position().to_logical::<f64>(m.scale_factor());
        let s = m.size().to_logical::<f64>(m.scale_factor());
        x >= p.x
            && y >= p.y
            && x <= p.x + s.width - 1.0
            && y <= p.y + s.height - 1.0
    });
    if on_screen {
        let _ = win.set_position(tauri::LogicalPosition::new(x, y));
    }
}

#[tauri::command]
fn set_floating_always_on_top(
    app: tauri::AppHandle,
    state: tauri::State<'_, App>,
    always_on_top: bool,
) -> Result<bool, String> {
    use tauri::Manager;
    crate::ops::set_setting(
        &state.inner().clone(),
        "floatAlwaysOnTop",
        if always_on_top { "1" } else { "0" },
    );
    if let Some(w) = app.get_webview_window("float") {
        w.set_always_on_top(always_on_top)
            .map_err(|e| e.to_string())?;
    }
    Ok(always_on_top)
}

#[tauri::command]
fn set_floating_opacity(
    app: tauri::AppHandle,
    state: tauri::State<'_, App>,
    opacity: f64,
) -> Result<f64, String> {
    use tauri::Emitter;
    let opacity = opacity.clamp(0.2, 1.0);
    crate::ops::set_setting(
        &state.inner().clone(),
        "floatOpacity",
        &format!("{:.2}", opacity),
    );
    // Broadcast so the float widget applies the new opacity immediately.
    let _ = app.emit("float-opacity-changed", opacity);
    Ok(opacity)
}

fn open_path(path: &str) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(path).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}

#[cfg(target_os = "macos")]
fn set_dock_icon_visible(app: &tauri::AppHandle, visible: bool) {
    let policy = if visible {
        tauri::ActivationPolicy::Regular
    } else {
        tauri::ActivationPolicy::Accessory
    };
    let _ = app.set_activation_policy(policy);
}

fn show_main_window(app: &tauri::AppHandle) {
    #[cfg(target_os = "macos")]
    set_dock_icon_visible(app, true);
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

fn apply_silent_start(app: &tauri::AppHandle, state: &state::AppState) {
    if crate::ops::get_setting(state, "silentStart")
        .map(|v| v == "true")
        .unwrap_or(false)
    {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.hide();
        }
        #[cfg(target_os = "macos")]
        set_dock_icon_visible(app, false);
    }
}

fn toggle_float_window(app: &tauri::AppHandle) {
    use tauri::Manager;
    if let Some(w) = app.get_webview_window("float") {
        let visible = w.is_visible().unwrap_or(false);
        if visible {
            let _ = w.hide();
        } else {
            let _ = w.show();
            let _ = w.set_focus();
        }
    }
}

fn setup_tray(app: &tauri::AppHandle) -> tauri::Result<()> {
    let open = MenuItemBuilder::with_id("tray_open", "打开窗口").build(app)?;
    let float_toggle = MenuItemBuilder::with_id("tray_float_toggle", "显示/隐藏悬浮窗总览").build(app)?;
    let quit = MenuItemBuilder::with_id("tray_quit", "退出").build(app)?;
    let menu = MenuBuilder::new(app)
        .item(&open)
        .item(&float_toggle)
        .separator()
        .item(&quit)
        .build()?;

    let icon = Image::new(include_bytes!("../icons/tray.rgba"), 44, 44);

    #[cfg(target_os = "macos")]
    let builder = TrayIconBuilder::with_id("providerdock-tray").icon_templated(icon);
    #[cfg(not(target_os = "macos"))]
    let builder = TrayIconBuilder::with_id("providerdock-tray").icon(icon);

    builder
        .menu(&menu)
        .show_menu_on_left_click(true)
        .tooltip("ProviderDock")
        .on_menu_event(|app, event| match event.id().as_ref() {
            "tray_open" => show_main_window(app),
            "tray_float_toggle" => toggle_float_window(app),
            "tray_quit" => {
                if let Some(state) = app.try_state::<App>() {
                    state.gateway.stop();
                }
                app.exit(0);
            }
            _ => {}
        })
        .build(app)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    logger::info("aisub.app", "Application starting");

    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .on_window_event(|window, event| {
            // Closing the main window only hides it; the gateway and tray keep running.
            // On macOS the Dock icon is hidden too (Accessory policy) so the app only
            // lives in the menu bar until the window is reopened from the tray.
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    save_main_position(window);
                    let _ = window.hide();
                    #[cfg(target_os = "macos")]
                    set_dock_icon_visible(window.app_handle(), false);
                }
                if let tauri::WindowEvent::Focused(false) = event {
                    save_main_position(window);
                }
            }
            if window.label() == "float" {
                // Remember where the float widget was closed so the next open
                // restores the position (validated against monitors on create).
                if let tauri::WindowEvent::CloseRequested { .. } = event {
                    save_float_position(window);
                }
                // Also persist on focus loss (e.g. user drags the widget, then
                // clicks elsewhere / switches apps): dragging moves the window
                // without any close event, so the position would otherwise be
                // lost when the app is quit or killed.
                if let tauri::WindowEvent::Focused(false) = event {
                    save_float_position(window);
                }
            }
        })
        .setup(|app| {
            setup_tray(app.handle())?;
            let state = state::AppInner::new();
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
            if let Some(w) = app.get_webview_window("main") {
                restore_main_position(app.handle(), &state, &w);
            }

            // Silent start: keep the app in the menu bar only, no main window.
            apply_silent_start(app.handle(), &state);

            // Float widget visibility follows the user's setting (desktop companion page).
            let float_visible = crate::ops::get_setting(&state, "floatVisible")
                .map(|v| v == "true")
                .unwrap_or(true);
            if float_visible {
                let _ = create_float_window(app.handle(), &state);
            }

            // Background quota refresh: shortly after startup, then respecting each
            // subscription's configured refresh_interval_minutes.
            {
                let hub = state.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
                    let mut last_refreshed: std::collections::HashMap<String, std::time::Instant> =
                        std::collections::HashMap::new();
                    loop {
                        let now = std::time::Instant::now();
                        let subs = hub.subs();
                        let active_ids: std::collections::HashSet<String> =
                            subs.iter().map(|s| s.id.clone()).collect();
                        last_refreshed.retain(|id, _| active_ids.contains(id));

                        for sub in subs {
                            if sub.api_key.trim().is_empty()
                                || sub.quota_mode == model::QuotaMode::None
                            {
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
                            let _ = state::fetch_quota_for(&hub, &sub).await;
                        }
                        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                    }
                });
            }

            app.manage(state);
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
            save_agent_env,
            save_subscription_account,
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
            gateway_running,
            toggle_floating_widget,
            set_floating_always_on_top,
            set_floating_opacity,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                show_main_window(app);
            }
            if let tauri::RunEvent::Exit = event {
                // Persist window positions before the process dies so the next
                // launch restores them (close-event saving alone misses apps
                // quit while the windows are still open).
                if let Some(w) = app.get_webview_window("float") {
                    save_float_position(&w.as_ref().window_ref());
                }
                if let Some(w) = app.get_webview_window("main") {
                    save_main_position(&w.as_ref().window_ref());
                }
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (app, event);
        });
}
