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

/// The persisted float-widget opacity (0.2–1.0). Values at/above this
/// threshold count as "fully opaque": the native backdrop drops the vibrant
/// glass layer and paints a solid surface instead.
#[cfg(target_os = "macos")]
/// The persisted float-widget opacity (0.2–1.0). Values at/above this
/// threshold count as "fully opaque": the native backdrop drops the vibrant
/// glass layer and paints a solid surface instead.
const FLOAT_FULLY_OPAQUE: f64 = 0.995;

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

const FLOAT_MIN_OPACITY: f64 = 0.2;

/// The persisted "floatOpacity" setting clamped to the slider range.
fn float_opacity(state: &state::AppInner) -> f64 {
    get_setting(state, "floatOpacity")
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(1.0)
        .clamp(FLOAT_MIN_OPACITY, 1.0)
}

#[cfg(target_os = "macos")]
mod float_backdrop {
    //! Native window backdrop for the float widget.
    //!
    //! Why not CSS `backdrop-filter`: inside a transparent Tauri window the
    //! blur is re-composited by the web layer and drops out whenever the app
    //! is inactive, Spaces change, or a repaint races - the widget then flips
    //! between "frosted" and plain translucent. A native NSVisualEffectView
    //! is composited by AppKit itself, so the material is stable. At opacity
    //! 1.0 the vibrant layer is replaced by an opaque solid view instead.
    use objc2::rc::Retained;
    use objc2::runtime::ProtocolObject;
    use objc2::ClassType;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSColor, NSView, NSViewFrameDidChangeNotification, NSVisualEffectBlendingMode,
        NSVisualEffectMaterial, NSVisualEffectState, NSVisualEffectView, NSWindow,
        NSWindowDidBecomeKeyNotification, NSWindowDidResignKeyNotification, NSWindowOrderingMode,
    };
    use objc2_foundation::{NSArray, NSNotificationCenter, NSObjectProtocol};
    use std::sync::OnceLock;
    /// A `Send + Sync` wrapper around a raw pointer. The pointed-to data is
    /// only ever touched from AppKit's main thread (observer blocks run on
    /// the main queue), so sharing the *pointer* across threads is safe.
    struct MainThreadPtr<T>(#[allow(dead_code)] *mut T);
    unsafe impl<T> Send for MainThreadPtr<T> {}
    unsafe impl<T> Sync for MainThreadPtr<T> {}

    /// Observer tokens kept alive for the process lifetime (installed once,
    /// keyed on the first float window created). The observer objects are
    /// !Send/!Sync, so they are leaked and only the pointer is stored;
    /// observers are never removed while the app runs.
    static OBSERVER_TOKENS: OnceLock<MainThreadPtr<Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>>> =
        OnceLock::new();

    fn surface_color(dark: bool) -> Retained<NSColor> {
        if dark {
            NSColor::colorWithRed_green_blue_alpha(0.075, 0.075, 0.082, 1.0)
        } else {
            NSColor::colorWithRed_green_blue_alpha(0.973, 0.973, 0.980, 1.0)
        }
    }

    /// Window-level compositing alpha for a given user opacity setting.
    /// The slider's semantics are "transparency level": 20% is the MOST
    /// transparent setting, 100% fully opaque. The HUDWindow/Popover
    /// vibrancy materials are heavy on their own (a 0.2 web tint over them
    /// still read nearly opaque), so setAlphaValue multiplies the *final*
    /// composite (native material + web layer together) — and it maps 1:1
    /// onto the slider: alpha == opacity, i.e. 20% -> 0.2 window alpha,
    /// 50% -> 0.5, 100% -> fully solid.
    fn window_alpha(opacity: f64) -> f64 {
        if opacity >= super::FLOAT_FULLY_OPAQUE {
            return 1.0;
        }
        opacity.clamp(super::FLOAT_MIN_OPACITY, 1.0)
    }

    /// True when `view` is exactly an NSVisualEffectView (not a subclass).
    fn is_vibrancy_view(view: &NSView) -> bool {
        view.class() == NSVisualEffectView::class()
    }

    /// Remove every backdrop layer previously installed. NSVisualEffectView
    /// does not implement `setTag:` on modern AppKit, so layers are found by
    /// class instead of by tag.
    fn remove_backdrop_layers(content: &NSView) {
        let subviews: &NSArray<NSView> = &content.subviews();
        for view in subviews.iter() {
            if is_vibrancy_view(&view) {
                view.removeFromSuperview();
            }
        }
    }

    /// (Re)install the backdrop for the given opacity and theme.
    /// Must run on the main thread (AppKit requirement).
    pub fn update(ns_win: &NSWindow, opacity: f64, theme_mode: &str) {
        let dark = theme_mode != "light";
        let fully_opaque = opacity >= super::FLOAT_FULLY_OPAQUE;

        let Some(content) = ns_win.contentView() else {
            return;
        };

        // Replace whatever layer is installed.
        remove_backdrop_layers(&content);

        if fully_opaque {
            // Opaque mode: solid rounded view + opaque window. No vibrancy at
            // all, so nothing behind the widget can ever show through.
            ns_win.setOpaque(true);
            ns_win.setBackgroundColor(Some(&surface_color(dark)));
            // The opaque window background fills every pixel; the web layer's
            // alpha-1 tint paints the rounded card on top. No extra subview.
            ns_win.setAlphaValue(1.0);
        } else {
            // Frosted mode: real NSVisualEffectView pinned to Active so the
            // material never fades with window focus. The web layer paints a
            // translucent tint on top carrying the user's opacity.
            ns_win.setOpaque(false);
            let alpha = window_alpha(opacity);
            if (alpha - 1.0).abs() > f64::EPSILON {
                ns_win.setAlphaValue(alpha);
            }
            let mtm = match MainThreadMarker::new() {
                Some(m) => m,
                None => return,
            };
            let eff = NSVisualEffectView::initWithFrame(
                mtm.alloc::<NSVisualEffectView>(),
                content.bounds(),
            );
            eff.setMaterial(if dark {
                NSVisualEffectMaterial::HUDWindow
            } else {
                NSVisualEffectMaterial::Popover
            });
            // BehindWindow: blur what is behind the window (desktop/app content).
            eff.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
            // Active: never follow the window's active state - that fading is
            // exactly the "flip" users reported.
            eff.setState(NSVisualEffectState::Active);
            // Keep filling the window on resize (widget height changes with row count).
            eff.setAutoresizingMask(
                objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                    | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
            );
            content.addSubview_positioned_relativeTo(&eff, NSWindowOrderingMode::Below, None);
            ensure_observers(ns_win);
        }
    }

    /// Observe key-state changes once per process. On macOS versions where
    /// the visual effect layer still reacts to window key state despite
    /// `setState(Active)`, re-asserting the state keeps the material from
    /// dimming.
    fn ensure_observers(ns_win: &NSWindow) {
        if OBSERVER_TOKENS.get().is_some() {
            return;
        }
        let center = NSNotificationCenter::defaultCenter();
        let win_ptr: *const NSWindow = ns_win;
        let mut tokens: Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>> = Vec::new();
        // SAFETY: reading the extern static notification names is safe.
        let names: [&objc2_foundation::NSNotificationName; 3] = unsafe { [
            NSWindowDidBecomeKeyNotification,
            NSWindowDidResignKeyNotification,
            NSViewFrameDidChangeNotification,
        ] };
        for name in names {
            // SAFETY: the captured raw pointer is only dereferenced on the
            // main queue, and the float window is never destroyed while the
            // app runs.
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(&name),
                    None,
                    None,
                    &block2::RcBlock::new(move |_note: std::ptr::NonNull<objc2_foundation::NSNotification>| {
                        // SAFETY: see the outer SAFETY comment; main-queue only.
                        let win = (win_ptr as *mut NSWindow).as_ref();
                        if let Some(win) = win {
                            if let Some(content) = win.contentView() {
                                let subviews: &NSArray<NSView> = &content.subviews();
                                for view in subviews.iter() {
                                    if is_vibrancy_view(&view) {
                                        if let Ok(eff) =
                                            view.downcast::<NSVisualEffectView>()
                                        {
                                            eff.setState(NSVisualEffectState::Active);
                                        }
                                    }
                                }
                            }
                        }
                    }).copy(),
                )
            };
            tokens.push(token);
        }
        let boxed = Box::leak(Box::new(tokens));
        let _ = OBSERVER_TOKENS.set(MainThreadPtr(boxed as *mut _));
    }
}

/// Run a closure with the float window's raw NSWindow pointer on the main
/// thread (Tauri window events and commands already run there; this guards
/// against future call sites).
#[cfg(target_os = "macos")]
fn with_float_ns_window<R>(
    app: &tauri::AppHandle,
    f: impl FnOnce(&objc2_app_kit::NSWindow) -> R,
) -> Option<R> {
    use objc2::rc::Retained;
    use objc2_app_kit::NSWindow;
    let win = app.get_webview_window("float")?;
    let ptr = win.ns_window().ok()?;
    if ptr.is_null() {
        return None;
    }
    // SAFETY: tao guarantees the NSWindow outlives the Tauri window handle;
    // outer is a leak-free borrow managed by AppKit.
    let ns_win: &NSWindow = unsafe { &*Retained::retain(ptr as *mut NSWindow)? };
    Some(f(ns_win))
}

/// Re-apply the native backdrop from persisted settings (after create, after
/// opacity changes, or when "floatVisible" recreates the window).
#[cfg(target_os = "macos")]
fn refresh_float_backdrop(app: &tauri::AppHandle, state: &state::AppInner) {
    let opacity = float_opacity(state);
    let theme_mode = get_setting(state, "themeMode").unwrap_or_else(|| "dark".to_string());
    let _ = with_float_ns_window(app, |ns_win| {
        float_backdrop::update(ns_win, opacity, &theme_mode);
    });
}

#[cfg(not(target_os = "macos"))]
fn refresh_float_backdrop(_app: &tauri::AppHandle, _state: &state::AppInner) {}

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
    refresh_float_backdrop(app, state);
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
    let opacity = opacity.clamp(FLOAT_MIN_OPACITY, 1.0);
    set_setting(state, "floatOpacity", &format!("{:.2}", opacity));
    // Broadcast so the float widget applies the new opacity immediately.
    let _ = app.emit("float-opacity-changed", opacity);
    // Rebuild the native backdrop when the window exists (it may have been
    // hidden or not created yet; create_float_window applies it on build).
    if let Some(w) = app.get_webview_window("float") {
        #[cfg(target_os = "macos")]
        {
            let theme_mode = get_setting(state, "themeMode").unwrap_or_else(|| "dark".to_string());
            let _ = with_float_ns_window(app, |ns_win| {
                float_backdrop::update(ns_win, opacity, &theme_mode);
            });
        }
        let _ = w;
    }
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