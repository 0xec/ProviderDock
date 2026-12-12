//! Settings and gateway lifecycle operations: the settings surface exposed to
//! the frontend, plus start/stop/port control of the local routing gateway.

use super::common::{gateway_port, with_refreshed_agents};
use super::hooks;
use crate::state::AppState;
use tauri::Emitter;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;

// ---------- Settings and gateway lifecycle operations ----------

fn setting(app: &AppState, key: &str, default_val: &str) -> String {
    app.db
        .lock()
        .ok()
        .map(|db| db.get_setting(key, default_val))
        .unwrap_or_else(|| default_val.to_string())
}

/// Persist a setting with side effects: widget-layout keys notify listeners,
/// and theme-affecting keys are broadcast window-wide (see `hooks`).
pub fn set_setting(app: &AppState, key: &str, value: &str) {
    if let Ok(db) = app.db.lock() {
        let _ = db.set_setting(key, value);
    }
    if key == "quotaDisplayMode"
        || key == "widgetBarWidthStyle"
        || key == "widgetSubOrder"
        || key == "widgetSubSelected"
    {
        app.emit_subscriptions_updated();
    }
}

pub fn get_settings(app: &AppState) -> Value {
    json!({
        "quotaDisplayMode": setting(app, "quotaDisplayMode", "used"),
        "widgetBarWidthStyle": setting(app, "widgetBarWidthStyle", "fullWidth"),
        "widgetSubOrder": serde_json::from_str::<Value>(&setting(app, "widgetSubOrder", "[]")).unwrap_or_else(|_| json!([])),
        "widgetSubSelected": serde_json::from_str::<Value>(&setting(app, "widgetSubSelected", "[]")).unwrap_or_else(|_| json!([])),
        "launchAtLogin": setting(app, "launchAtLogin", "false") == "true",
        "silentStart": setting(app, "silentStart", "false") == "true",
        "gatewayAutoStart": setting(app, "gatewayAutoStart", "false") == "true",
        "gatewayPort": setting(app, "gatewayPort", "18080").parse::<u16>().unwrap_or(18080),
        "settingsCategory": setting(app, "settingsCategory", "1").parse::<i32>().unwrap_or(1),
        "winWidgetMode": setting(app, "winWidgetMode", "0").parse::<i32>().unwrap_or(0),
        "floatAlwaysOnTop": setting(app, "floatAlwaysOnTop", "1"),
        "floatOpacity": setting(app, "floatOpacity", "1").parse::<f64>().unwrap_or(1.0),
        "floatVisible": setting(app, "floatVisible", "true") == "true",
        "floatEffect": setting(app, "floatEffect", "acrylic"),
        "themeMode": setting(app, "themeMode", "dark"),
        "lightPreset": setting(app, "lightPreset", "default"),
        "darkPreset": setting(app, "darkPreset", "default"),
        "highContrast": setting(app, "highContrast", "false") == "true",
        "customAccent": setting(app, "customAccent", ""),
        "logDir": crate::paths::logs_dir().to_string_lossy().to_string(),
        "logFile": crate::paths::log_file_path().to_string_lossy().to_string(),
        "backupDir": crate::paths::backups_dir().to_string_lossy().to_string(),
        "centralSkillsDir": crate::paths::central_skills_dir().to_string_lossy().to_string(),
        "gatewayRunning": app.gateway.is_running(),
        "gatewayActivePort": gateway_port(app),
    })
}

pub fn set_setting_value(app: &AppState, key: &str, value: &str) -> String {
    if key == "launchAtLogin" {
        if let Err(e) = crate::autostart::set_launch_at_login(value == "true") {
            return format!("⚠ 无法设置开机启动: {}", e);
        }
    }
    set_setting(app, key, value);
    if crate::cloud_sync::is_synced_setting_key(key) {
        app.notify_sync_dirty();
    }
    if key == "gatewayAutoStart" {
        if value == "true" {
            if !app.gateway.is_running() {
                let port = gateway_port(app);
                app.gateway.start(port, app.clone(), app.models_dev.clone());
            }
        } else {
            app.gateway.stop();
        }
    }
    // The desktop-companion "show float widget" switch controls the float
    // window immediately (same as the header toggle), not just at next launch.
    if key == "floatVisible" {
        if let Some(handle) = app.app_handle.get() {
            hooks::set_float_widget_visible(handle, app, value);
            // Emit event to sync all windows and frontend UI
            let _ = handle.emit("float-widget-changed", &serde_json::json!({}));
        }
    }
    // The backdrop depends on the widget shape (capsule vs card) and on the
    // material switch itself, so both settings re-apply it immediately.
    if key == "floatEffect" || key == "winWidgetMode" {
        if let Some(handle) = app.app_handle.get() {
            crate::window::refresh_float_backdrop(handle, app);
            if key == "floatEffect" {
                let _ = handle.emit("float-widget-changed", &serde_json::json!({}));
            }
        }
    }
    // Theme-affecting settings must refresh every window (float widget lives
    // in a separate webview that never sees the main window's local events).
    if key.starts_with("theme") || key.contains("Preset") || key == "highContrast" || key == "customAccent" {
        app.emit_theme_changed();
        if let Some(handle) = app.app_handle.get() {
            crate::window::refresh_float_backdrop(handle, app);
        }
    }
    String::new()
}

pub fn set_gateway_port(app: &AppState, port: u16) -> String {
    let port = if port < 1024 { 18080 } else { port };
    let was_running = app.gateway.is_running();
    app.gateway.port.store(port, Ordering::SeqCst);
    set_setting(app, "gatewayPort", &port.to_string());
    app.notify_sync_dirty();
    if was_running {
        app.gateway.stop();
        let _ = app.gateway.start(port, app.clone(), app.models_dev.clone());
    }
    with_refreshed_agents(app, format!("✓ 路由端口已设为 {}", port))
}

pub fn gateway_toggle(app: &AppState) -> String {
    if app.gateway.is_running() {
        app.gateway.stop();
        "路由已停止".into()
    } else {
        let port = gateway_port(app);
        app.gateway.start(port, app.clone(), app.models_dev.clone());
        format!("✓ 路由已开启（127.0.0.1:{}）", port)
    }
}

pub fn gateway_start(app: &AppState) -> String {
    if app.gateway.is_running() {
        return String::new();
    }
    let port = gateway_port(app);
    app.gateway.start(port, app.clone(), app.models_dev.clone());
    format!("✓ 路由已开启（127.0.0.1:{}）", port)
}

pub fn gateway_stop(app: &AppState) -> String {
    if !app.gateway.is_running() {
        return String::new();
    }
    app.gateway.stop();
    "路由已停止".into()
}

pub fn icon_data_uri(app: &AppState, name: &str, color_hex: &str) -> String {
    let svg = match app.icon_svg(name) {
        Some(s) => s,
        None => return String::new(),
    };
    let svg = svg.replace("currentColor", color_hex);
    format!("data:image/svg+xml;utf8,{}", percent_encode(&svg))
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}