//! Application bootstrap and command registration.
//!
//! Command adapters live in `commands::*` (thin argument-marshalling over the
//! service layers); this module only wires them into Tauri, sets up windows
//! and tray, and spawns the background loops.

mod agents;
mod analytics;
mod autostart;
mod cloud_sync;
mod commands;
mod crypto;
mod gateway;
mod gateway_auth;
mod i18n;
mod icons;
mod logger;
mod model;
mod modelsdev;
mod net_guard;
mod ops;
mod paths;
mod protocol;
mod providers;
mod quota;
mod quota_types;
mod settings;
mod skills;
mod snapshot;
mod state;
mod storage;
#[cfg(test)]
mod tests;
mod token_speed;
mod updater;
mod util;
mod widget_sync;
mod window;

use std::sync::atomic::Ordering;
use tauri::Manager;

type App = state::AppState;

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
                let _ = ops::quota::fetch_quota_for(&state, &sub).await;
            }
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        }
    });
}

/// Headless `ProviderDock mcp-bridge` entrypoint. Must not initialize Tauri,
/// GUI, or SQLite.
pub fn run_mcp_bridge_cli(args: Vec<String>) -> i32 {
    ops::mcp_bridge::run_cli(args)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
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
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    // Prevent destroying the float NSWindow so native observers
                    // and cached window state stay valid for the lifetime of the app.
                    api.prevent_close();
                    window::save_float_position(window);
                    let _ = window.hide();
                    if let Some(state) = window.try_state::<state::AppState>() {
                        let _ = settings::set_setting(state.inner(), "floatVisible", "false");
                        let _ = tauri::Emitter::emit(window.app_handle(), "float-widget-changed", false);
                        widget_sync::sync_widget_state(state.inner());
                    }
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

            window::setup_tray(app.handle(), &state)?;
            state.set_app_handle(app.handle().clone());
            #[cfg(target_os = "macos")]
            window::spawn_tray_speed_loop(app.handle().clone(), state.clone());
            state.set_on_subscriptions_updated(widget_sync::sync_widget_state);
            let widget_refresh_state = state.clone();
            widget_sync::init_widget_refresh_listener(move || {
                let hub = widget_refresh_state.clone();
                Box::pin(async move {
                    for sub in hub.subs() {
                        if sub.api_key.trim().is_empty()
                            || sub.quota_mode == model::QuotaMode::None
                        {
                            continue;
                        }
                        let _ = ops::quota::fetch_quota_for(&hub, &sub).await;
                    }
                })
            });
            widget_sync::sync_widget_state(&state);

            // Ensure per-install local gateway auth token exists; if newly generated
            // on upgrade, refresh enabled agent configs so they pick up the new token.
            let (_, gateway_token_created) = gateway_auth::ensure_gateway_auth_token();

            // Seed gateway port from the persisted setting (single source of truth).
            let port = ops::common::gateway_port(&state);
            state.gateway.port.store(port, Ordering::SeqCst);
            if settings::get_setting_or(&state, "gatewayAutoStart", "false") == "true" {
                state
                    .gateway
                    .start(port, state.clone(), state.models_dev.clone());
            }
            if gateway_token_created {
                let token_refresh_state = state.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    let errs = ops::common::refresh_enabled_agent_configs(&token_refresh_state);
                    if !errs.is_empty() {
                        logger::warn(
                            "providerdock.gateway",
                            &format!(
                                "Initial gateway token agent refresh had errors: {}",
                                errs.join("; ")
                            ),
                        );
                    }
                });
            }

            // Restore the main window position saved at the last close/quit.
            window::restore_main_position(app.handle());

            // Silent start: keep the app in the menu bar only, no main window.
            window::apply_silent_start(app.handle(), &state);

            // Float widget visibility follows the user's setting (desktop companion page).
            window::create_startup_float(app.handle(), &state);

            // Windows taskbar live token-speed indicator.
            #[cfg(windows)]
            {
                let initial_visible =
                    settings::get_setting_or(&state, "taskbarSpeedVisible", "true") == "true";
                let initial_accent = settings::get_setting_or(&state, "customAccent", "");
                window::start_taskbar_speed(
                    app.handle().clone(),
                    initial_visible,
                    &initial_accent,
                );
            }

            // Background quota refresh loop.
            spawn_quota_refresh_loop(state.clone());

            // Background cloud sync periodic pull & debounced auto upload loops.
            cloud_sync::spawn_background_loops(state.clone());

            // Refresh Claude Desktop mcp-bridge command path / version on startup when needed.
            let bridge_state = state.clone();
            tauri::async_runtime::spawn_blocking(move || {
                ops::mcp::refresh_claude_desktop_bridge_if_needed(&bridge_state);
            });

            // Background update check from GitHub releases.
            updater::spawn_check(app.handle().clone());

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app::get_snapshot,
            commands::app::get_floating_widget_snapshot,
            commands::app::get_available_update,
            commands::agents::toggle_agent_enabled,
            commands::agents::set_agent_route_mode,
            commands::agents::set_lock_auxiliary_model,
            commands::agents::set_thinking_fallback_direction,
            commands::agents::toggle_model_binding,
            commands::agents::toggle_all_models_for_sub,
            commands::agents::move_model_binding,
            commands::agents::set_default_model,
            commands::agents::preview_agent_config,
            commands::agents::sync_agent_config,
            commands::agents::read_agent_config_file,
            commands::agents::reset_agent_to_default,
            commands::agents::save_agent_env,
            commands::subscriptions::save_subscription_account,
            commands::subscriptions::move_subscription,
            commands::subscriptions::delete_subscription_account,
            commands::subscriptions::toggle_subscription_floating,
            commands::subscriptions::update_model_limits,
            commands::subscriptions::update_model_display_name,
            commands::subscriptions::toggle_model_modality,
            commands::subscriptions::toggle_model_reasoning,
            commands::subscriptions::remote_catalog_for_sub,
            commands::subscriptions::add_models_to_sub,
            commands::subscriptions::remove_models_from_sub,
            commands::subscriptions::fetch_remote_models_for_sub,
            commands::subscriptions::test_subscription_connection,
            commands::subscriptions::get_subscription_api_key,
            commands::subscriptions::probe_subscription_signals,
            commands::subscriptions::search_models_dev_candidates,
            commands::subscriptions::apply_models_dev_candidate,
            commands::subscriptions::enrich_model_from_models_dev,
            commands::subscriptions::refresh_models_dev_catalog,
            commands::mcp::save_mcp_server,
            commands::mcp::delete_mcp_server,
            commands::mcp::toggle_mcp_target,
            commands::mcp::scan_agent_mcp_servers,
            commands::mcp::sync_all_mcp_servers,
            commands::mcp::test_mcp_server,
            commands::skills::scan_agent_skills,
            commands::skills::toggle_skill_target,
            commands::skills::delete_skill,
            commands::skills::search_skills_sh,
            commands::skills::install_skills_from_sh,
            commands::skills::check_skill_updates,
            commands::skills::update_skill,
            commands::skills::update_all_skills,
            commands::usage::compute_analytics,
            commands::usage::get_usage_logs_page,
            commands::usage::get_usage_log_detail,
            commands::usage::clear_usage_logs,
            commands::quota::refresh_all_quotas,
            commands::quota::refresh_quota_for_sub,
            commands::settings::icon_data_uri,
            commands::settings::get_settings,
            commands::settings::set_setting,
            commands::settings::set_runtime_locale,
            commands::settings::set_gateway_port,
            commands::settings::set_gateway_api_key,
            commands::settings::gateway_toggle,
            commands::settings::gateway_start,
            commands::settings::gateway_stop,
            commands::cloud_sync::get_cloud_sync_state,
            commands::cloud_sync::save_cloud_sync_config,
            commands::cloud_sync::clear_cloud_sync_config,
            commands::cloud_sync::toggle_cloud_sync_provider,
            commands::cloud_sync::test_cloud_sync_connection,
            commands::cloud_sync::upload_cloud_sync,
            commands::cloud_sync::download_cloud_sync,
            commands::cloud_sync::open_icloud_sync_dir,
            commands::app::gateway_running,
            commands::window::toggle_floating_widget,
            commands::window::set_floating_always_on_top,
            commands::window::set_floating_opacity,
            commands::window::open_log_directory,
            commands::window::open_backup_directory,
            commands::window::open_skills_directory,
            commands::app::check_for_updates,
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
                window::stop_taskbar_speed();
            }
            #[cfg(not(target_os = "macos"))]
            let _ = (app, event);
        });
}
