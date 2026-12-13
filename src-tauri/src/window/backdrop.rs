//! Native float-widget backdrop (macOS vibrancy, Windows acrylic/Mica) and opacity.

use crate::settings::{get_setting, set_setting};
use crate::state::{self, AppState};
use tauri::Emitter;
use tauri::Manager;

/// The persisted float-widget opacity (0.2–1.0). Values at/above this
/// threshold count as "fully opaque": the native backdrop drops the vibrant
/// glass layer and paints a solid surface instead.
#[cfg(target_os = "macos")]
const FLOAT_FULLY_OPAQUE: f64 = 0.995;

const FLOAT_MIN_OPACITY: f64 = 0.2;

/// The persisted "floatOpacity" setting clamped to the slider range.
#[cfg(target_os = "macos")]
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

    type ObserverTokenList = Vec<Retained<ProtocolObject<dyn NSObjectProtocol>>>;

    /// Observer tokens kept alive for the process lifetime (installed once,
    /// keyed on the first float window created). The observer objects are
    /// !Send/!Sync, so they are leaked and only the pointer is stored;
    /// observers are never removed while the app runs.
    static OBSERVER_TOKENS: OnceLock<MainThreadPtr<ObserverTokenList>> = OnceLock::new();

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
        let names: [&objc2_foundation::NSNotificationName; 3] = unsafe {
            [
                NSWindowDidBecomeKeyNotification,
                NSWindowDidResignKeyNotification,
                NSViewFrameDidChangeNotification,
            ]
        };
        for name in names {
            // SAFETY: the captured raw pointer is only dereferenced on the
            // main queue, and the float window is never destroyed while the
            // app runs.
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(name),
                    None,
                    None,
                    &block2::RcBlock::new(
                        move |_note: std::ptr::NonNull<objc2_foundation::NSNotification>| {
                            // SAFETY: see the outer SAFETY comment; main-queue only.
                            let win = (win_ptr as *mut NSWindow).as_ref();
                            if let Some(win) = win {
                                if let Some(content) = win.contentView() {
                                    let subviews: &NSArray<NSView> = &content.subviews();
                                    for view in subviews.iter() {
                                        if is_vibrancy_view(&view) {
                                            if let Ok(eff) = view.downcast::<NSVisualEffectView>() {
                                                eff.setState(NSVisualEffectState::Active);
                                            }
                                        }
                                    }
                                }
                            }
                        },
                    )
                    .copy(),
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
pub(crate) fn refresh_float_backdrop(app: &tauri::AppHandle, state: &state::AppInner) {
    let opacity = float_opacity(state);
    let theme_mode = get_setting(state, "themeMode").unwrap_or_else(|| "dark".to_string());
    let _ = with_float_ns_window(app, |ns_win| {
        float_backdrop::update(ns_win, opacity, &theme_mode);
    });
}

#[cfg(windows)]
pub(crate) fn refresh_float_backdrop(app: &tauri::AppHandle, state: &state::AppInner) {
    use tauri::window::{Effect, EffectsBuilder};

    // The pill shape is a capsule: a DWM backdrop always fills the
    // rectangular window and cannot follow a 23px corner radius, so the
    // material is only applied to the expanded card.
    let pill = get_setting(state, "winWidgetMode").is_some_and(|v| v == "1");
    let material = get_setting(state, "floatEffect").unwrap_or_else(|| "acrylic".to_string());

    let Some(win) = app.get_webview_window("float") else {
        return;
    };
    let theme_mode = get_setting(state, "themeMode").unwrap_or_else(|| "dark".to_string());
    let dark = match theme_mode.as_str() {
        "light" => false,
        "dark" => true,
        _ => !matches!(win.theme(), Ok(tauri::Theme::Light)),
    };

    // Centralize material mapping in a match block for better maintainability.
    let effect = if pill {
        None
    } else {
        match material.as_str() {
            "mica" => Some(if dark {
                Effect::MicaDark
            } else {
                Effect::MicaLight
            }),
            "micaAlt" => Some(if dark {
                Effect::TabbedDark
            } else {
                Effect::TabbedLight
            }),
            "none" => None,
            _ => Some(Effect::Acrylic),
        }
    };

    let Some(effect) = effect else {
        let _ = win.set_effects(None::<tauri::utils::config::WindowEffectsConfig>);
        set_native_window_frame(&win, None);
        return;
    };
    let _ = win.set_effects(EffectsBuilder::new().effect(effect).build());
    set_native_window_frame(&win, Some(dark));
}

/// Round the Win11 window and remove its system border. Without the corner
/// preference DWM paints its backdrop across the full rectangular window,
/// leaving square corners around the rounded card. `dark` also selects the
/// DWM light or dark acrylic tint; `None` restores the window defaults.
#[cfg(windows)]
fn set_native_window_frame(win: &tauri::WebviewWindow, dark: Option<bool>) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_DEFAULT, DWMWA_COLOR_NONE,
        DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
        DWMWCP_ROUND,
    };

    let Ok(hwnd) = win.hwnd() else {
        return;
    };
    let hwnd = HWND(hwnd.0);
    let corner = if dark.is_some() {
        DWMWCP_ROUND
    } else {
        DWMWCP_DONOTROUND
    };
    let border = if dark.is_some() {
        DWMWA_COLOR_NONE
    } else {
        DWMWA_COLOR_DEFAULT
    };
    // SAFETY: every pointer below refers to a live local of the length passed
    // alongside it; the calls only update this window's DWM attributes.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            std::ptr::from_ref(&corner).cast(),
            std::mem::size_of_val(&corner) as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            std::ptr::from_ref(&border).cast(),
            std::mem::size_of_val(&border) as u32,
        );
        if let Some(dark) = dark {
            let dark_flag = u32::from(dark);
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                std::ptr::from_ref(&dark_flag).cast(),
                std::mem::size_of_val(&dark_flag) as u32,
            );
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn refresh_float_backdrop(_app: &tauri::AppHandle, _state: &state::AppInner) {}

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
