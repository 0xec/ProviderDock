//! Window lifecycle and OS-facing helpers: the main window, the float widget,
//! the tray, and persisted window geometry.
//!
//! Window *preference* keys (position, opacity, always-on-top, widget mode,
//! silent start, "show float") are read/written through the `settings`
//! module's KV seam; nothing here touches the database directly.

mod backdrop;
mod float;
mod geometry;
mod misc;
mod taskbar_widget;
mod tray;

pub(crate) use backdrop::refresh_float_backdrop;
pub(crate) use misc::open_path;

pub use backdrop::set_floating_opacity;
pub use float::{
    create_startup_float, refresh_float_title, set_float_widget_visible,
    set_floating_always_on_top, toggle_floating_widget,
};
pub use geometry::{
    restore_main_position, save_float_position, save_float_position_after_move, save_main_position,
};
pub use misc::{open_backup_directory, open_log_directory, open_skills_directory};
#[cfg(target_os = "macos")]
pub use misc::set_dock_icon_visible;
pub use taskbar_widget::{
    estimate_tokens as estimate_stream_tokens, record_live_tokens as record_live_taskbar_tokens,
    set_accent_color as set_taskbar_speed_accent, set_visible as set_taskbar_speed_visible,
    stop as stop_taskbar_speed,
};
#[cfg(windows)]
pub use taskbar_widget::start as start_taskbar_speed;
pub use tray::{apply_silent_start, refresh_tray_menu, setup_tray};
#[cfg(target_os = "macos")]
pub use tray::{show_main_window, spawn_tray_speed_loop};
