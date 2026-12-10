//! Window lifecycle and OS-facing helpers: the main window, the float widget,
//! the tray, and persisted window geometry.
//!
//! Window *preference* keys (position, opacity, always-on-top, widget mode,
//! silent start, "show float") live in the app settings store; the raw
//! read/write helpers below historically lived in `ops` while `lib.rs` back-
//! referenced them, creating a state<->ops<->lib tangle. Everything that is
//! purely about windows now lives here, with one-way dependencies:
//! window -> state (settings storage), window -> paths.

use crate::state::{self, AppState};
use tauri::Emitter;
use tauri::Manager;
// Import widget sync function for desktop companion visibility
use crate::widget_sync::sync_widget_state;

// ---------- Settings accessors (window-preference keys) ----------

/// A saved setting or `None` when unset/blank; callers interpret the value.
pub fn get_setting(app: &state::AppInner, key: &str) -> Option<String> {
    app.db
        .lock()
        .ok()
        .map(|db| db.get_setting(key, ""))
        .filter(|v| !v.is_empty())
}

/// Persist a setting raw, without side effects (no event emission).
pub fn set_setting(app: &state::AppInner, key: &str, value: &str) {
    if let Ok(db) = app.db.lock() {
        let _ = db.set_setting(key, value);
    }
}

// ---------- Open directory helpers ----------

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

pub fn open_log_directory() -> String {
    let dir = crate::paths::logs_dir();
    let _ = std::fs::create_dir_all(&dir);
    open_path(&dir.to_string_lossy());
    String::new()
}

pub fn open_backup_directory() -> String {
    let dir = crate::paths::backups_dir();
    let _ = std::fs::create_dir_all(&dir);
    open_path(&dir.to_string_lossy());
    String::new()
}

// ---------- Float widget ----------

pub fn toggle_floating_widget(app: &tauri::AppHandle, state: &AppState) -> Result<bool, String> {
    if let Some(w) = app.get_webview_window("float") {
        let visible = w.is_visible().unwrap_or(false);
        if visible {
            let _ = w.hide();
            // Sync with floatVisible setting and sync widget state
            set_setting(&**state, "floatVisible", "false");
            sync_widget_visibility(state, false);
            if let Some(handle) = state.app_handle.get() {
                let _ = handle.emit("float-widget-changed", &serde_json::json!({}));
            }
            Ok(false)
        } else {
            let _ = w.show();
            let _ = w.set_focus();
            // Sync with floatVisible setting and sync widget state
            set_setting(&**state, "floatVisible", "true");
            sync_widget_visibility(state, true);
            if let Some(handle) = state.app_handle.get() {
                let _ = handle.emit("float-widget-changed", &serde_json::json!({}));
            }
            Ok(true)
        }
    } else {
        create_float_window(app, state)?;
        // When opening for the first time, update settings
        set_setting(&**state, "floatVisible", "true");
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
    // Off-monitor saved points pin the widget to (0, 0) so it stays reachable.
    restore_geometry(app, &win, "floatPosX", "floatPosY", false);
    let _ = win.show();
    Ok(())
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
    } else if let Some(w) = app.get_webview_window("float") {
        let _ = w.hide();
        // Also sync widget visibility to hide desktop companion
        sync_widget_visibility(state, false);
    }
}

/// Notify the macOS WidgetKit extension about the current visibility state.
/// This ensures both the floating window and desktop widget respect the same
/// "floatVisible" setting.
#[cfg(target_os = "macos")]
fn sync_widget_visibility(state: &AppState, _visible: bool) {
    // Update both the float widget window AND notify the WidgetKit extension
    // Deref the Arc<AppInner> to get &AppInner
    sync_widget_state(&**state);
}

pub fn set_floating_always_on_top(
    app: &tauri::AppHandle,
    state: &AppState,
    always_on_top: bool,
) -> Result<bool, String> {
    set_setting(state, "floatAlwaysOnTop", if always_on_top { "1" } else { "0" });
    if let Some(w) = app.get_webview_window("float") {
        w.set_always_on_top(always_on_top)
            .map_err(|e| e.to_string())?;
    }
    Ok(always_on_top)
}

pub fn set_floating_opacity(
    app: &tauri::AppHandle,
    state: &AppState,
    opacity: f64,
) -> Result<f64, String> {
    let opacity = opacity.clamp(0.2, 1.0);
    set_setting(state, "floatOpacity", &format!("{:.2}", opacity));
    // Broadcast so the float widget applies the new opacity immediately.
    let _ = app.emit("float-opacity-changed", opacity);
    Ok(opacity)
}

// ---------- Window geometry (saved positions) ----------

/// Persist the window's position in *logical* pixels under `x_key`/`y_key`.
/// Saving raw physical values breaks restore on scaled (Retina) displays, so
/// the float widget and the main window share this one implementation.
fn save_geometry(win: &tauri::Window, x_key: &str, y_key: &str) {
    // Window events (Focused/CloseRequested) can fire before `setup()` runs
    // `app.manage()` on macOS (tao activates windows during
    // applicationDidFinishLaunching). Managed state is absent then; skipping
    // the save is safe — setup() restores/creates windows right after.
    let Some(state) = win.try_state::<state::AppInner>() else {
        return;
    };
    if let Ok(p) = win.outer_position() {
        let scale = win.scale_factor().unwrap_or(1.0);
        let lx = p.x as f64 / scale;
        let ly = p.y as f64 / scale;
        set_setting(state.inner(), x_key, &format!("{:.1}", lx));
        set_setting(state.inner(), y_key, &format!("{:.1}", ly));
    }
}

pub fn save_float_position(win: &tauri::Window) {
    save_geometry(win, "floatPosX", "floatPosY");
}

pub fn save_main_position(win: &tauri::Window) {
    save_geometry(win, "mainPosX", "mainPosY");
}

/// Restore a saved position when it is plausible: values far outside the
/// primary display's logical bounds are treated as stale *physical* pixels
/// (older builds stored those) and divided by the current scale factor. The
/// point must land on some connected monitor; otherwise `keep_default` decides
/// the fallback — keep the default placement (main window) or pin to (0, 0)
/// (float widget) — so a display disconnected since last session can never
/// strand the window off-screen.
fn restore_geometry(
    app: &tauri::AppHandle,
    win: &tauri::WebviewWindow,
    x_key: &str,
    y_key: &str,
    keep_default: bool,
) {
    // Same pre-`manage()` window: nothing saved to restore from yet.
    let Some(state) = win.try_state::<state::AppInner>() else {
        return;
    };
    let (Some(raw_x), Some(raw_y)) = (
        get_setting(state.inner(), x_key).and_then(|v| v.parse::<f64>().ok()),
        get_setting(state.inner(), y_key).and_then(|v| v.parse::<f64>().ok()),
    ) else {
        return; // No saved position: keep the default placement.
    };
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
    let (x, y) = if looks_physical {
        (raw_x / scale, raw_y / scale)
    } else {
        (raw_x, raw_y)
    };

    let on_screen = app.available_monitors().unwrap_or_default().iter().any(|m| {
        let p = m.position().to_logical::<f64>(m.scale_factor());
        let s = m.size().to_logical::<f64>(m.scale_factor());
        x >= p.x && y >= p.y && x <= p.x + s.width - 1.0 && y <= p.y + s.height - 1.0
    });
    if on_screen {
        let _ = win.set_position(tauri::LogicalPosition::new(x, y));
    } else if !keep_default {
        let _ = win.set_position(tauri::LogicalPosition::new(0.0, 0.0));
    }
}

// ---------- Main window, Dock icon, tray ----------

#[cfg(target_os = "macos")]
pub fn set_dock_icon_visible(app: &tauri::AppHandle, visible: bool) {
    let policy = if visible {
        tauri::ActivationPolicy::Regular
    } else {
        tauri::ActivationPolicy::Accessory
    };
    let _ = app.set_activation_policy(policy);
}

pub fn show_main_window(app: &tauri::AppHandle) {
    #[cfg(target_os = "macos")]
    set_dock_icon_visible(app, true);
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}

pub fn toggle_float_window(app: &tauri::AppHandle) {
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

/// Silent start: keep the app in the menu bar only, no main window.
pub fn apply_silent_start(app: &tauri::AppHandle, state: &AppState) {
    if get_setting(state, "silentStart").is_some_and(|v| v == "true") {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.hide();
        }
        #[cfg(target_os = "macos")]
        set_dock_icon_visible(app, false);
    }
}

pub fn setup_tray(app: &tauri::AppHandle) -> tauri::Result<()> {
    use tauri::image::Image;
    use tauri::menu::{MenuBuilder, MenuItemBuilder};
    use tauri::tray::TrayIconBuilder;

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
                if let Some(state) = app.try_state::<state::AppInner>() {
                    state.gateway.stop();
                }
                app.exit(0);
            }
            _ => {}
        })
        .build(app)?;
    Ok(())
}

/// Startup: restore the main window's saved position. Off-screen saved points
/// keep the default placement (centered), which is always sane.
pub fn restore_main_position(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        restore_geometry(app, &w, "mainPosX", "mainPosY", true);
    }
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