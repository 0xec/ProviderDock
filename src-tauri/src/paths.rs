use std::path::PathBuf;

pub const APP_DIR_NAME: &str = ".providerdock";
pub const LEGACY_APP_DIR_NAME: &str = ".ai-sub-switch";

/// ~/.providerdock — 旧版本的 ~/.ai-sub-switch 会在启动时迁移过来。
pub fn app_dir() -> PathBuf {
    let home = home_dir().unwrap_or_else(|| PathBuf::from("."));
    let current = home.join(APP_DIR_NAME);
    // 迁移失败时继续使用旧目录，避免数据“消失”。
    if !current.exists() && home.join(LEGACY_APP_DIR_NAME).exists() {
        return home.join(LEGACY_APP_DIR_NAME);
    }
    current
}

/// 启动时尽早调用：旧数据目录存在且新目录尚未创建时整体改名。
pub fn migrate_legacy_app_dir() {
    let Some(home) = home_dir() else {
        return;
    };
    if let Err(e) = migrate_legacy_app_dir_in(&home) {
        crate::logger::warn(
            "providerdock.app",
            &format!(
                "迁移数据目录 {}/{} -> {}/{} 失败，继续使用旧目录：{}",
                home.display(),
                LEGACY_APP_DIR_NAME,
                home.display(),
                APP_DIR_NAME,
                e
            ),
        );
    }
}

pub(crate) fn migrate_legacy_app_dir_in(home: &std::path::Path) -> std::io::Result<()> {
    let legacy = home.join(LEGACY_APP_DIR_NAME);
    let current = home.join(APP_DIR_NAME);
    if !legacy.exists() || current.exists() {
        return Ok(());
    }
    std::fs::rename(&legacy, &current)
}

pub fn db_path() -> PathBuf {
    app_dir().join("data.db")
}

pub fn logs_dir() -> PathBuf {
    app_dir().join("logs")
}

pub fn log_file_path() -> PathBuf {
    logs_dir().join("app.log")
}

pub fn backups_dir() -> PathBuf {
    app_dir().join("backups")
}

pub fn cloud_sync_rollback_path() -> PathBuf {
    backups_dir().join("cloud-sync-rollback.json")
}

pub fn icloud_drive_root() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let root = home_dir()?
            .join("Library")
            .join("Mobile Documents")
            .join("com~apple~CloudDocs");
        if root.is_dir() {
            return Some(root);
        }
        None
    }
    #[cfg(windows)]
    {
        let root = home_dir()?.join("iCloudDrive");
        if root.is_dir() {
            return Some(root);
        }
        None
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        None
    }
}

pub fn icloud_service_dir() -> Option<PathBuf> {
    icloud_drive_root().map(|r| r.join("ProviderDock"))
}

pub fn central_skills_dir() -> PathBuf {
    app_dir().join("skills")
}

pub fn providers_plugin_dir() -> PathBuf {
    app_dir().join("plugins").join("providers")
}

pub fn models_dev_cache_path() -> PathBuf {
    app_dir().join("models_dev_cache.json")
}

fn home_dir() -> Option<PathBuf> {
    // dirs::home_dir 在 Windows 走 Known Folder API，不读取运行期设置的环境变量，
    // 这里让 USERPROFILE 优先，便于测试临时切换 HOME。
    #[cfg(windows)]
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        return Some(PathBuf::from(profile));
    }
    dirs::home_dir()
}

pub fn expand_home(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = home_dir() {
            return home.join(rest);
        }
    }
    if path == "~" {
        if let Some(home) = home_dir() {
            return home;
        }
    }
    expand_env_vars(path)
}

fn expand_env_vars(path: &str) -> PathBuf {
    let mut out = String::new();
    let chars: Vec<char> = path.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '$' && i + 1 < chars.len() {
            let mut name = String::new();
            let mut j = i + 1;
            let braced = chars[j] == '{';
            if braced {
                j += 1;
            }
            while j < chars.len() && (chars[j].is_ascii_alphanumeric() || chars[j] == '_') {
                name.push(chars[j]);
                j += 1;
            }
            if braced && j < chars.len() && chars[j] == '}' {
                j += 1;
            }
            if !name.is_empty() {
                if let Ok(val) = std::env::var(&name) {
                    out.push_str(&val);
                    i = j;
                    continue;
                }
            }
            out.push(c);
            i += 1;
        } else if c == '%' {
            if let Some(end) = chars[i + 1..].iter().position(|&x| x == '%') {
                let name: String = chars[i + 1..i + 1 + end].iter().collect();
                if let Ok(val) = std::env::var(&name) {
                    out.push_str(&val);
                    i = i + 1 + end + 1;
                    continue;
                }
            }
            out.push(c);
            i += 1;
        } else {
            out.push(c);
            i += 1;
        }
    }
    PathBuf::from(out)
}
