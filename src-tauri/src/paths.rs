use std::path::PathBuf;

/// ~/.ai-sub-switch — kept identical to the Qt app so existing data carries over.
pub fn app_dir() -> PathBuf {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    home.join(".ai-sub-switch")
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
