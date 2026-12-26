//! Settings and gateway lifecycle operations: the settings surface exposed to
//! the frontend, plus start/stop/port control of the local routing gateway.

use super::common::{gateway_port, with_refreshed_agents};
use super::hooks;
use crate::settings::{get_setting_or, set_setting};
use crate::state::AppState;
use tauri::Emitter;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;

// ---------- Settings and gateway lifecycle operations ----------

const ALLOWED_SETTING_KEYS: &[&str] = &[
    "quotaDisplayMode",
    "trayShowTokenSpeed",
    "widgetBarWidthStyle",
    "widgetSubOrder",
    "widgetSubSelected",
    "launchAtLogin",
    "silentStart",
    "gatewayAutoStart",
    "gatewayAllowLan",
    "settingsCategory",
    "winWidgetMode",
    "floatAlwaysOnTop",
    "floatOpacity",
    "floatVisible",
    "floatEffect",
    "taskbarSpeedVisible",
    "themeMode",
    "lightPreset",
    "darkPreset",
    "highContrast",
    "uiAnimations",
    "customAccent",
    "language",
];

fn parse_string_vec_setting(app: &AppState, key: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(&get_setting_or(app, key, "[]")).unwrap_or_default()
}

fn sanitize_hex_color(color_hex: &str) -> &str {
    let trimmed = color_hex.trim();
    let Some(hex) = trimmed.strip_prefix('#') else {
        return "#888888";
    };
    if matches!(hex.len(), 3 | 6 | 8) && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        trimmed
    } else {
        "#888888"
    }
}

pub fn get_settings(app: &AppState) -> Value {
    json!({
        "quotaDisplayMode": get_setting_or(app, "quotaDisplayMode", "used"),
        "trayShowTokenSpeed": get_setting_or(app, "trayShowTokenSpeed", "true") == "true",
        "widgetBarWidthStyle": get_setting_or(app, "widgetBarWidthStyle", "fullWidth"),
        "widgetSubOrder": parse_string_vec_setting(app, "widgetSubOrder"),
        "widgetSubSelected": parse_string_vec_setting(app, "widgetSubSelected"),
        "launchAtLogin": get_setting_or(app, "launchAtLogin", "false") == "true",
        "silentStart": get_setting_or(app, "silentStart", "false") == "true",
        "gatewayAutoStart": get_setting_or(app, "gatewayAutoStart", "false") == "true",
        "gatewayAllowLan": get_setting_or(app, "gatewayAllowLan", "false") == "true",
        "gatewayPort": get_setting_or(app, "gatewayPort", "18080").parse::<u16>().unwrap_or(18080),
        "gatewayApiKey": get_setting_or(app, "gatewayApiKey", ""),
        "settingsCategory": get_setting_or(app, "settingsCategory", "1").parse::<i32>().unwrap_or(1),
        "winWidgetMode": get_setting_or(app, "winWidgetMode", "0").parse::<i32>().unwrap_or(0),
        "floatAlwaysOnTop": get_setting_or(app, "floatAlwaysOnTop", "1"),
        "floatOpacity": get_setting_or(app, "floatOpacity", "1").parse::<f64>().unwrap_or(1.0),
        "floatVisible": get_setting_or(app, "floatVisible", "true") == "true",
        "floatEffect": get_setting_or(app, "floatEffect", "acrylic"),
        "taskbarSpeedVisible": get_setting_or(app, "taskbarSpeedVisible", "true") == "true",
        "themeMode": get_setting_or(app, "themeMode", "dark"),
        "lightPreset": get_setting_or(app, "lightPreset", "default"),
        "darkPreset": get_setting_or(app, "darkPreset", "default"),
        "highContrast": get_setting_or(app, "highContrast", "false") == "true",
        "uiAnimations": get_setting_or(app, "uiAnimations", "true") == "true",
        "customAccent": get_setting_or(app, "customAccent", ""),
        "language": get_setting_or(app, "language", "system"),
        "logDir": crate::paths::display_path(&crate::paths::logs_dir()),
        "logFile": crate::paths::display_path(&crate::paths::log_file_path()),
        "backupDir": crate::paths::display_path(&crate::paths::backups_dir()),
        "centralSkillsDir": crate::paths::display_path(&crate::paths::central_skills_dir()),
        "gatewayRunning": app.gateway.is_running(),
        "gatewayActivePort": gateway_port(app),
    })
}

pub fn set_setting_value(app: &AppState, key: &str, value: &str) -> String {
    if !ALLOWED_SETTING_KEYS.contains(&key) {
        return crate::i18n::app_tf(app, "settings.disallowKey", &[("key", key)]);
    }
    if key == "language" && !crate::i18n::ALLOWED_LANGUAGE_VALUES.contains(&value) {
        return crate::i18n::app_tf(app, "settings.invalidLanguage", &[("value", value)]);
    }
    if key == "floatOpacity" && !value.parse::<f64>().is_ok_and(|v| v.is_finite()) {
        return crate::i18n::app_t(app, "settings.invalidOpacity");
    }
    let previous_value = get_setting_or(app, key, "");
    if key == "launchAtLogin" {
        if let Err(e) = crate::autostart::set_launch_at_login(value == "true") {
            return crate::i18n::app_tf(
                app,
                "settings.launchAtLoginFailed",
                &[("error", &e.to_string())],
            );
        }
    }
    let mut started_for_autostart = false;
    let mut stopped_for_autostart = false;
    if key == "gatewayAutoStart" {
        if value == "true" {
            if !app.gateway.is_running() {
                let port = gateway_port(app);
                if !app.gateway.start(port, app.clone(), app.models_dev.clone()) {
                    return crate::i18n::app_tf(
                        app,
                        "settings.gatewayStartFailedPort",
                        &[("port", &port.to_string())],
                    );
                }
                started_for_autostart = true;
            }
        } else if app.gateway.is_running() {
            app.gateway.stop();
            stopped_for_autostart = true;
        }
    }
    let mut restarted_for_lan = false;
    let previous_allow_lan = app.gateway.allow_lan();
    if key == "gatewayAllowLan" {
        let new_allow_lan = value == "true";
        app.gateway.set_allow_lan(new_allow_lan);
        if app.gateway.is_running() && new_allow_lan != previous_allow_lan {
            let port = gateway_port(app);
            app.gateway.stop();
            if !app.gateway.start(port, app.clone(), app.models_dev.clone()) {
                app.gateway.set_allow_lan(previous_allow_lan);
                if !app.gateway.start(port, app.clone(), app.models_dev.clone()) {
                    crate::logger::warn(
                        "providerdock.gateway",
                        &format!("恢复本地路由网关监听失败（端口 {}）", port),
                    );
                }
                return crate::i18n::app_tf(
                    app,
                    "settings.gatewayLanFailed",
                    &[("port", &port.to_string())],
                );
            }
            restarted_for_lan = true;
        }
    }
    if let Err(e) = set_setting(app, key, value) {
        if restarted_for_lan {
            let port = gateway_port(app);
            app.gateway.stop();
            app.gateway.set_allow_lan(previous_allow_lan);
            if !app.gateway.start(port, app.clone(), app.models_dev.clone()) {
                crate::logger::warn(
                    "providerdock.gateway",
                    &format!("回滚本地路由网关监听失败（端口 {}）", port),
                );
            }
        } else if key == "gatewayAllowLan" {
            app.gateway.set_allow_lan(previous_allow_lan);
        }
        if started_for_autostart {
            app.gateway.stop();
        }
        if stopped_for_autostart {
            let port = gateway_port(app);
            if !app.gateway.start(port, app.clone(), app.models_dev.clone()) {
                crate::logger::warn(
                    "providerdock.gateway",
                    &format!("回滚启动本地路由网关失败（端口 {}）", port),
                );
            }
        }
        if key == "launchAtLogin" {
            let _ = crate::autostart::set_launch_at_login(previous_value == "true");
        }
        return crate::i18n::app_tf(app, "settings.saveFailed", &[("error", &e.to_string())]);
    }
    // Widget-layout keys notify the desktop companion listeners immediately.
    if key == "quotaDisplayMode"
        || key == "widgetBarWidthStyle"
        || key == "widgetSubOrder"
        || key == "widgetSubSelected"
    {
        app.emit_subscriptions_updated();
    }
    if crate::cloud_sync::is_synced_setting_key(key) {
        app.notify_sync_dirty();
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
    if key == "taskbarSpeedVisible" {
        crate::window::set_taskbar_speed_visible(value == "true");
    }
    if key == "customAccent" {
        crate::window::set_taskbar_speed_accent(value);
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
    if key.starts_with("theme")
        || key.contains("Preset")
        || key == "highContrast"
        || key == "customAccent"
        || key == "uiAnimations"
    {
        app.emit_theme_changed();
        if let Some(handle) = app.app_handle.get() {
            crate::window::refresh_float_backdrop(handle, app);
        }
    }
    if key == "language" {
        app.emit_language_changed();
        if let Some(handle) = app.app_handle.get() {
            crate::window::refresh_tray_menu(handle, app);
            crate::window::refresh_float_title(handle, app);
        }
    }
    if key == "trayShowTokenSpeed" {
        app.token_speed.notify_config_changed();
    }
    String::new()
}

pub fn set_runtime_locale(app: &AppState, locale_tag: &str) {
    let Some(loc) = crate::i18n::Locale::from_tag(locale_tag) else {
        return;
    };
    app.set_runtime_system_locale(loc);
    let pref = get_setting_or(app, "language", "system");
    if pref == "system" {
        if let Some(handle) = app.app_handle.get() {
            crate::window::refresh_tray_menu(handle, app);
            crate::window::refresh_float_title(handle, app);
        }
    }
}

pub fn set_gateway_port(app: &AppState, port: u16) -> String {
    let port = if port < 1024 { 18080 } else { port };
    let previous_port = gateway_port(app);
    let was_running = app.gateway.is_running();
    if was_running {
        app.gateway.stop();
        if !app.gateway.start(port, app.clone(), app.models_dev.clone()) {
            // Restore the previous port so runtime and persisted settings stay consistent.
            if !app
                .gateway
                .start(previous_port, app.clone(), app.models_dev.clone())
            {
                crate::logger::warn(
                    "providerdock.gateway",
                    &format!("恢复原端口 {} 失败", previous_port),
                );
            }
            return crate::i18n::app_tf(
                app,
                "settings.gatewayPortStartFailed",
                &[("port", &port.to_string())],
            );
        }
    }
    app.gateway.port.store(port, Ordering::SeqCst);
    if let Err(e) = set_setting(app, "gatewayPort", &port.to_string()) {
        app.gateway.port.store(previous_port, Ordering::SeqCst);
        if was_running {
            app.gateway.stop();
            if !app
                .gateway
                .start(previous_port, app.clone(), app.models_dev.clone())
            {
                crate::logger::warn(
                    "providerdock.gateway",
                    &format!("恢复原端口 {} 失败", previous_port),
                );
            }
        }
        return crate::i18n::app_tf(app, "settings.savePortFailed", &[("error", &e.to_string())]);
    }
    app.notify_sync_dirty();
    with_refreshed_agents(
        app,
        crate::i18n::app_tf(app, "settings.portSaved", &[("port", &port.to_string())]),
    )
}

pub fn set_gateway_api_key(app: &AppState, api_key: &str) -> String {
    let trimmed = api_key.trim();
    if let Err(e) = set_setting(app, "gatewayApiKey", trimmed) {
        return crate::i18n::app_tf(
            app,
            "settings.saveApiKeyFailed",
            &[("error", &e.to_string())],
        );
    }
    let token = if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    };
    app.gateway.set_expected_auth_token(token.clone());
    crate::gateway_auth::set_active_gateway_token(token);
    let msg = if trimmed.is_empty() {
        crate::i18n::app_t(app, "settings.apiKeyDisabled")
    } else {
        crate::i18n::app_t(app, "settings.apiKeySaved")
    };
    with_refreshed_agents(app, msg)
}

pub fn gateway_toggle(app: &AppState) -> String {
    if app.gateway.is_running() {
        app.gateway.stop();
        crate::i18n::app_t(app, "settings.gatewayStopped")
    } else {
        let port = gateway_port(app);
        if app.gateway.start(port, app.clone(), app.models_dev.clone()) {
            crate::i18n::app_tf(
                app,
                "settings.gatewayStarted",
                &[("port", &port.to_string())],
            )
        } else {
            crate::i18n::app_tf(
                app,
                "settings.gatewayToggleFailed",
                &[("port", &port.to_string())],
            )
        }
    }
}

pub fn gateway_start(app: &AppState) -> String {
    if app.gateway.is_running() {
        return String::new();
    }
    let port = gateway_port(app);
    if app.gateway.start(port, app.clone(), app.models_dev.clone()) {
        crate::i18n::app_tf(
            app,
            "settings.gatewayStarted",
            &[("port", &port.to_string())],
        )
    } else {
        crate::i18n::app_tf(
            app,
            "settings.gatewayToggleFailed",
            &[("port", &port.to_string())],
        )
    }
}

pub fn gateway_stop(app: &AppState) -> String {
    if !app.gateway.is_running() {
        return String::new();
    }
    app.gateway.stop();
    crate::i18n::app_t(app, "settings.gatewayStopped")
}

pub fn icon_data_uri(app: &AppState, name: &str, color_hex: &str) -> String {
    let svg = match app.icon_svg(name) {
        Some(s) => s,
        None => return String::new(),
    };
    let safe_color = sanitize_hex_color(color_hex);
    let svg = svg.replace("currentColor", safe_color);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AppInner;

    #[test]
    fn tray_show_token_speed_defaults_true_and_toggles() {
        let app = AppInner::new_in_memory(vec![], vec![]);
        assert_eq!(get_settings(&app)["trayShowTokenSpeed"], true);

        let err = set_setting_value(&app, "trayShowTokenSpeed", "false");
        assert!(err.is_empty(), "unexpected error: {err}");
        assert_eq!(get_settings(&app)["trayShowTokenSpeed"], false);

        let err = set_setting_value(&app, "trayShowTokenSpeed", "true");
        assert!(err.is_empty(), "unexpected error: {err}");
        assert_eq!(get_settings(&app)["trayShowTokenSpeed"], true);
    }
}