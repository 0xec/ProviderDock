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
        .filter(|v| v.is_finite())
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
    /// Wrapper marking observer tokens as `Send + Sync` so they can live in a
    /// `OnceLock<Mutex<...>>`. Tokens are only ever created, read, and removed
    /// from the AppKit main thread.
    struct MainThreadToken(Retained<ProtocolObject<dyn NSObjectProtocol>>);
    unsafe impl Send for MainThreadToken {}
    unsafe impl Sync for MainThreadToken {}

    type ObserverRegistry = Option<(usize, Vec<MainThreadToken>)>;

    /// Observer tokens scoped strictly to the active float window.
    static OBSERVER_TOKENS: OnceLock<std::sync::Mutex<ObserverRegistry>> = OnceLock::new();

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
        let to_remove: Vec<objc2::rc::Retained<NSView>> = subviews
            .iter()
            .filter(|view| is_vibrancy_view(view))
            .collect();
        for view in to_remove {
            view.removeFromSuperview();
        }
    }

    /// (Re)install the backdrop for the given opacity and theme.
    /// Must run on the main thread (AppKit requirement).
    pub fn update(ns_win: &NSWindow, opacity: f64, theme_mode: &str) {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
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
            ns_win.setBackgroundColor(Some(&NSColor::clearColor()));
            let alpha = window_alpha(opacity);
            if (alpha - 1.0).abs() > f64::EPSILON {
                ns_win.setAlphaValue(alpha);
            } else {
                ns_win.setAlphaValue(1.0);
            }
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
            ensure_observers(ns_win, &content);
        }
    }

    fn reassert_active_for_window(win: &NSWindow) {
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

    /// Observe key-state and content-view frame changes scoped strictly to the
    /// float window on the main queue, without capturing raw NSWindow pointers.
    fn ensure_observers(ns_win: &NSWindow, content: &NSView) {
        let win_addr = ns_win as *const NSWindow as usize;
        let lock = OBSERVER_TOKENS.get_or_init(|| std::sync::Mutex::new(None));
        let Ok(mut slot) = lock.lock() else {
            return;
        };
        if let Some((registered_addr, _)) = slot.as_ref() {
            if *registered_addr == win_addr {
                return;
            }
        }

        let center = NSNotificationCenter::defaultCenter();
        if let Some((_, old_tokens)) = slot.take() {
            for token in old_tokens {
                // SAFETY: removing tokens previously registered on `center`.
                unsafe {
                    center.removeObserver(token.0.as_ref());
                }
            }
        }

        let main_queue = objc2_foundation::NSOperationQueue::mainQueue();
        let mut tokens: Vec<MainThreadToken> = Vec::new();

        // SAFETY: reading the extern static notification names is safe.
        let win_names: [&objc2_foundation::NSNotificationName; 2] =
            unsafe { [NSWindowDidBecomeKeyNotification, NSWindowDidResignKeyNotification] };
        let win_obj: &objc2::runtime::AnyObject = ns_win.as_ref();
        for name in win_names {
            // SAFETY: scoped to `ns_win` on `mainQueue`; reads the window from
            // `note.object()` instead of capturing a raw pointer.
            let token = unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(name),
                    Some(win_obj),
                    Some(&main_queue),
                    &block2::RcBlock::new(
                        move |note: std::ptr::NonNull<objc2_foundation::NSNotification>| {
                            if let Some(obj) = note.as_ref().object() {
                                if let Ok(win) = obj.downcast::<NSWindow>() {
                                    reassert_active_for_window(&win);
                                }
                            }
                        },
                    )
                    .copy(),
                )
            };
            tokens.push(MainThreadToken(token));
        }

        // SAFETY: reading the extern static notification name is safe.
        let frame_name: &objc2_foundation::NSNotificationName =
            unsafe { NSViewFrameDidChangeNotification };
        let content_obj: &objc2::runtime::AnyObject = content.as_ref();
        // SAFETY: scoped to `content` on `mainQueue`; reads the view from
        // `note.object()` instead of capturing a raw pointer.
        let frame_token = unsafe {
            center.addObserverForName_object_queue_usingBlock(
                Some(frame_name),
                Some(content_obj),
                Some(&main_queue),
                &block2::RcBlock::new(
                    move |note: std::ptr::NonNull<objc2_foundation::NSNotification>| {
                        if let Some(obj) = note.as_ref().object() {
                            if let Ok(view) = obj.downcast::<NSView>() {
                                if let Some(win) = view.window() {
                                    reassert_active_for_window(&win);
                                }
                            }
                        }
                    },
                )
                .copy(),
            )
        };
        tokens.push(MainThreadToken(frame_token));

        *slot = Some((win_addr, tokens));
    }
}

/// Dispatch float-window backdrop updates onto the main thread (AppKit requirement).
#[cfg(target_os = "macos")]
fn with_float_ns_window_on_main(app: &tauri::AppHandle, opacity: f64, theme_mode: String) {
    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        use objc2::rc::Retained;
        use objc2_app_kit::NSWindow;
        let Some(win) = app_handle.get_webview_window("float") else {
            return;
        };
        let resolved_mode = match theme_mode.as_str() {
            "light" => "light",
            "dark" => "dark",
            _ => match win.theme() {
                Ok(tauri::Theme::Light) => "light",
                _ => "dark",
            },
        };
        let Ok(ptr) = win.ns_window() else {
            return;
        };
        if ptr.is_null() {
            return;
        }
        // SAFETY: executing on the main thread; tao guarantees the NSWindow
        // outlives the live Tauri window handle.
        if let Some(ns_win) = unsafe { Retained::retain(ptr as *mut NSWindow) } {
            float_backdrop::update(&ns_win, opacity, resolved_mode);
        }
    });
}

/// Re-apply the native backdrop from persisted settings (after create, after
/// opacity changes, or when "floatVisible" recreates the window).
#[cfg(target_os = "macos")]
pub(crate) fn refresh_float_backdrop(app: &tauri::AppHandle, state: &state::AppInner) {
    let opacity = float_opacity(state);
    let theme_mode = get_setting(state, "themeMode").unwrap_or_else(|| "dark".to_string());
    with_float_ns_window_on_main(app, opacity, theme_mode);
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
    if !opacity.is_finite() {
        return Err("无效的透明度数值".to_string());
    }
    let opacity = opacity.clamp(FLOAT_MIN_OPACITY, 1.0);
    let _ = set_setting(state, "floatOpacity", &format!("{:.2}", opacity));
    // Broadcast so the float widget applies the new opacity immediately.
    let _ = app.emit("float-opacity-changed", opacity);
    // Rebuild the native backdrop when the window exists (it may have been
    // hidden or not created yet; create_float_window applies it on build).
    if app.get_webview_window("float").is_some() {
        #[cfg(target_os = "macos")]
        {
            let theme_mode = get_setting(state, "themeMode").unwrap_or_else(|| "dark".to_string());
            with_float_ns_window_on_main(app, opacity, theme_mode);
        }
    }
    Ok(opacity)
}
