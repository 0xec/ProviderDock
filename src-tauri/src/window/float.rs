//! Float widget lifecycle and behavior.

use super::backdrop::refresh_float_backdrop;
use super::geometry::resolve_saved_position;
use crate::settings::{get_setting, set_setting};
use crate::state::AppState;
use crate::widget_sync::sync_widget_state;
use tauri::Emitter;
use tauri::Manager;

pub fn toggle_floating_widget(app: &tauri::AppHandle, state: &AppState) -> Result<bool, String> {
    if let Some(w) = app.get_webview_window("float") {
        let visible = w.is_visible().unwrap_or(false);
        if visible {
            let _ = w.hide();
            // Sync with floatVisible setting and sync widget state
            let _ = set_setting(state, "floatVisible", "false");
            sync_widget_visibility(state, false);
            if let Some(handle) = state.app_handle.get() {
                let _ = handle.emit("float-widget-changed", &serde_json::json!({}));
            }
            Ok(false)
        } else {
            let _ = w.show();
            let _ = w.set_focus();
            // Sync with floatVisible setting and sync widget state
            let _ = set_setting(state, "floatVisible", "true");
            sync_widget_visibility(state, true);
            if let Some(handle) = state.app_handle.get() {
                let _ = handle.emit("float-widget-changed", &serde_json::json!({}));
            }
            Ok(true)
        }
    } else {
        create_float_window(app, state)?;
        // When opening for the first time, update settings
        let _ = set_setting(state, "floatVisible", "true");
        sync_widget_visibility(state, true);
        if let Some(handle) = state.app_handle.get() {
            let _ = handle.emit("float-widget-changed", &serde_json::json!({}));
        }
        Ok(true)
    }
}

pub fn create_float_window(app: &tauri::AppHandle, state: &AppState) -> Result<(), String> {
    use tauri::{WebviewUrl, WebviewWindowBuilder};
    let pill = get_setting(state, "winWidgetMode").is_some_and(|v| v == "1");
    let always_on_top = get_setting(state, "floatAlwaysOnTop")
        .map(|v| v != "0" && v != "false")
        .unwrap_or(true);
    let (w, h) = if pill { (210.0, 46.0) } else { (380.0, 330.0) };
    // Pass the position to the native builder. On Windows, moving a window
    // that is still hidden via set_position is ignored, which made the widget
    // reopen at the OS default location. Off-monitor saved points pin to
    // (0, 0) so the widget stays reachable.
    let saved_position = resolve_saved_position(app, state, "floatPosX", "floatPosY")
        .map(|(x, y, on_screen)| if on_screen { (x, y) } else { (40.0, 60.0) });
    let mut builder =
        WebviewWindowBuilder::new(app, "float", WebviewUrl::App("index.html?float=1".into()))
            .title(crate::i18n::app_t(state, "float.title"))
            .inner_size(w, h)
            .decorations(false)
            .transparent(true)
            .background_color(tauri::window::Color(0, 0, 0, 0))
            .resizable(true)
            .minimizable(false)
            .maximizable(false)
            .always_on_top(always_on_top)
            .skip_taskbar(true)
            .shadow(false);
    if let Some((x, y)) = saved_position {
        builder = builder.position(x, y);
    }
    #[cfg(target_os = "macos")]
    let builder = builder.visible_on_all_workspaces(true);
    let win = builder.build().map_err(|e| e.to_string())?;
    let _ = win.show();
    refresh_float_backdrop(app, state);
    Ok(())
}

pub fn refresh_float_title(app: &tauri::AppHandle, state: &AppState) {
    if let Some(win) = app.get_webview_window("float") {
        let _ = win.set_title(&crate::i18n::app_t(state, "float.title"));
    }
}

/// Drive the float widget visibility from the persisted "floatVisible" switch
/// (the caller persists the setting first). Immediate effect at runtime, not
/// just at next launch, matching the desktop-companion page behavior.
pub fn set_float_widget_visible(app: &tauri::AppHandle, state: &AppState, value: &str) {
    if value == "true" {
        if let Some(handle) = state.app_handle.get() {
            if handle.get_webview_window("float").is_none() {
                let _ = create_float_window(handle, state);
            } else if let Some(w) = handle.get_webview_window("float") {
                let _ = w.show();
            }
        }
        // Also sync widget visibility to show desktop companion
        sync_widget_visibility(state, true);
    } else {
        if let Some(w) = app.get_webview_window("float") {
            let _ = w.hide();
        }
        // Always sync widget visibility even if the float window has not been created yet.
        sync_widget_visibility(state, false);
    }
}

/// Notify the macOS WidgetKit extension about the current visibility state.
/// This ensures both the floating window and desktop widget respect the same
/// "floatVisible" setting.
fn sync_widget_visibility(state: &AppState, _visible: bool) {
    // Update both the float widget window AND notify the WidgetKit extension
    // Deref the Arc<AppInner> to get &AppInner
    sync_widget_state(state);
}

pub fn set_floating_always_on_top(
    app: &tauri::AppHandle,
    state: &AppState,
    always_on_top: bool,
) -> Result<bool, String> {
    let _ = set_setting(
        state,
        "floatAlwaysOnTop",
        if always_on_top { "1" } else { "0" },
    );
    if let Some(w) = app.get_webview_window("float") {
        w.set_always_on_top(always_on_top)
            .map_err(|e| e.to_string())?;
    }
    Ok(always_on_top)
}

/// Startup: create the float widget when the "floatVisible" setting allows.
pub fn create_startup_float(app: &tauri::AppHandle, state: &AppState) {
    let float_visible = get_setting(state, "floatVisible")
        .map(|v| v == "true")
        .unwrap_or(true);
    if float_visible {
        let _ = create_float_window(app, state);
    }
}
