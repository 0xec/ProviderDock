//! Directory opening and Dock-icon helpers.

pub(crate) fn open_path(path: &str) {
    #[cfg(windows)]
    let spawned = std::process::Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let spawned = std::process::Command::new("open").args(["--", path]).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let spawned = std::process::Command::new("xdg-open").arg(path).spawn();

    if let Ok(mut child) = spawned {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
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

pub fn open_skills_directory() -> String {
    let dir = crate::paths::central_skills_dir();
    let _ = std::fs::create_dir_all(&dir);
    open_path(&dir.to_string_lossy());
    String::new()
}

#[cfg(target_os = "macos")]
pub fn set_dock_icon_visible(app: &tauri::AppHandle, visible: bool) {
    let policy = if visible {
        tauri::ActivationPolicy::Regular
    } else {
        tauri::ActivationPolicy::Accessory
    };
    let _ = app.set_activation_policy(policy);
}
