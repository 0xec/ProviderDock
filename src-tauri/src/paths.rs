use std::path::{Path, PathBuf};

pub const APP_DIR_NAME: &str = ".providerdock";

pub fn app_dir() -> PathBuf {
    home_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join(APP_DIR_NAME)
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

/// 将用户主目录下的路径缩写为 `~/...`（Windows 下使用 `~\...`）供界面展示。
pub fn display_path(path: &Path) -> String {
    display_path_with_home(path, home_dir().as_deref())
}

fn display_path_with_home(path: &Path, home: Option<&Path>) -> String {
    if let Some(home) = home {
        if path == home {
            return "~".to_string();
        }
        if let Ok(rel) = path.strip_prefix(home) {
            return format!("~{}{}", std::path::MAIN_SEPARATOR, rel.to_string_lossy());
        }
    }
    path.to_string_lossy().to_string()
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
            if braced {
                if j < chars.len() && chars[j] == '}' {
                    j += 1;
                } else {
                    out.push(c);
                    i += 1;
                    continue;
                }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_path_abbreviates_home_directory() {
        let home = Path::new("/Users/alice");
        let sep = std::path::MAIN_SEPARATOR;
        assert_eq!(
            display_path_with_home(Path::new("/Users/alice"), Some(home)),
            "~"
        );
        assert_eq!(
            display_path_with_home(Path::new("/Users/alice/.providerdock/skills"), Some(home)),
            format!("~{sep}.providerdock/skills")
        );
        assert_eq!(
            display_path_with_home(Path::new("/Users/alice2/.providerdock/skills"), Some(home)),
            "/Users/alice2/.providerdock/skills"
        );
        assert_eq!(
            display_path_with_home(Path::new("/opt/providerdock/skills"), Some(home)),
            "/opt/providerdock/skills"
        );
        assert_eq!(
            display_path_with_home(Path::new("/Users/alice/.providerdock/skills"), None),
            "/Users/alice/.providerdock/skills"
        );
    }
}
