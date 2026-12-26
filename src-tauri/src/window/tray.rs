//! Main window, silent start, and the menu-bar tray.

use super::float::toggle_floating_widget;
#[cfg(target_os = "macos")]
use super::misc::set_dock_icon_visible;
#[cfg(target_os = "macos")]
use crate::settings::get_setting_or;
use crate::settings::get_setting;
use crate::state::AppState;
use tauri::Manager;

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
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let _ = toggle_floating_widget(app, state.inner());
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

fn build_tray_menu(
    app: &tauri::AppHandle,
    locale: crate::i18n::Locale,
) -> tauri::Result<tauri::menu::Menu<tauri::Wry>> {
    use tauri::menu::{MenuBuilder, MenuItemBuilder};

    let open = MenuItemBuilder::with_id("tray_open", crate::i18n::t(locale, "tray.open"))
        .build(app)?;
    let float_toggle = MenuItemBuilder::with_id(
        "tray_float_toggle",
        crate::i18n::t(locale, "tray.floatToggle"),
    )
    .build(app)?;
    let quit = MenuItemBuilder::with_id("tray_quit", crate::i18n::t(locale, "tray.quit"))
        .build(app)?;
    MenuBuilder::new(app)
        .item(&open)
        .item(&float_toggle)
        .separator()
        .item(&quit)
        .build()
}

pub fn refresh_tray_menu(app: &tauri::AppHandle, state: &AppState) {
    let Some(tray) = app.tray_by_id("providerdock-tray") else {
        return;
    };
    let locale = crate::i18n::resolve_locale(state);
    if let Ok(menu) = build_tray_menu(app, locale) {
        let _ = tray.set_menu(Some(menu));
    }
}

pub fn setup_tray(app: &tauri::AppHandle, state: &AppState) -> tauri::Result<()> {
    use tauri::image::Image;
    use tauri::tray::TrayIconBuilder;

    let menu = build_tray_menu(app, crate::i18n::resolve_locale(state))?;

    #[cfg(target_os = "macos")]
    let builder = {
        let icon = Image::new(include_bytes!("../../icons/tray-macos.rgba"), 44, 44);
        let b = TrayIconBuilder::with_id("providerdock-tray").icon_templated(icon);
        if get_setting_or(state, "trayShowTokenSpeed", "true") == "true" {
            b.title(crate::token_speed::format_tray_speed(0))
        } else {
            b
        }
    };
    #[cfg(not(target_os = "macos"))]
    let builder = {
        let icon = Image::new(include_bytes!("../../icons/tray.rgba"), 64, 64);
        TrayIconBuilder::with_id("providerdock-tray").icon(icon)
    };

    let builder = builder
        .menu(&menu)
        // On Windows the menu lives on the right click; the left click opens the main window.
        .show_menu_on_left_click(!cfg!(windows))
        .tooltip("ProviderDock")
        .on_menu_event(|app, event| match event.id().as_ref() {
            "tray_open" => show_main_window(app),
            "tray_float_toggle" => toggle_float_window(app),
            "tray_quit" => {
                if let Some(state) = app.try_state::<AppState>() {
                    state.gateway.stop();
                }
                app.exit(0);
            }
            _ => {}
        });

    #[cfg(windows)]
    let builder = builder.on_tray_icon_event(|tray, event| {
        use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};
        match event {
            TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }
            | TrayIconEvent::DoubleClick {
                button: MouseButton::Left,
                ..
            } => show_main_window(tray.app_handle()),
            _ => {}
        }
    });

    builder.build(app)?;
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn spawn_tray_speed_loop(app: tauri::AppHandle, state: AppState) {
    let initial_enabled = get_setting_or(&state, "trayShowTokenSpeed", "true") == "true";
    let mut last_rendered = if initial_enabled {
        Some(crate::token_speed::format_tray_speed(0))
    } else {
        None
    };

    tauri::async_runtime::spawn(async move {
        loop {
            let Some(tray) = app.tray_by_id("providerdock-tray") else {
                break;
            };
            let enabled = get_setting_or(&state, "trayShowTokenSpeed", "true") == "true";
            if !enabled {
                if last_rendered.is_some() {
                    let _ = tray.set_title::<&str>(None);
                    last_rendered = None;
                }
                state.token_speed.notified_config().await;
                continue;
            }

            let snap = state.token_speed.snapshot();
            let title = crate::token_speed::format_tray_speed(snap.tps);
            if last_rendered.as_deref() != Some(title.as_str()) {
                let _ = tray.set_title(Some(&title));
                last_rendered = Some(title);
            }

            if snap.has_samples {
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_millis(500)) => {}
                    _ = state.token_speed.notified_config() => {}
                }
            } else {
                tokio::select! {
                    _ = state.token_speed.notified_activity() => {
                        // Brief coalesce window so initial burst updates immediately without thrashing.
                        tokio::select! {
                            _ = tokio::time::sleep(std::time::Duration::from_millis(150)) => {}
                            _ = state.token_speed.notified_config() => {}
                        }
                    }
                    _ = state.token_speed.notified_config() => {}
                }
            }
        }
    });
}
