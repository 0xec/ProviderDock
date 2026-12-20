//! Local Agent installation detection helpers (PATH, apps, config dirs).

use std::env;
use std::path::PathBuf;

/// 检查命令是否存在于 PATH 或常见安装目录，避免 GUI 应用继承的 PATH 不完整。
pub fn command_exists(command: &str) -> bool {
    let mut dirs = vec![];
    if let Some(path) = env::var_os("PATH") {
        dirs.extend(env::split_paths(&path));
    }
    if let Some(home) = env::var_os("HOME") {
        let home = PathBuf::from(home);
        dirs.extend([
            home.join(".local/bin"),
            home.join(".bun/bin"),
            home.join(".npm-global/bin"),
        ]);
    }
    if let Some(profile) = env::var_os("USERPROFILE") {
        let profile = PathBuf::from(profile);
        dirs.extend([
            profile.join(".local/bin"),
            profile.join(".bun/bin"),
            profile.join("AppData/Roaming/npm"),
            profile.join(".cargo/bin"),
            profile.join("scoop/shims"),
        ]);
    }
    if let Some(scoop) = env::var_os("SCOOP") {
        dirs.push(PathBuf::from(scoop).join("shims"));
    }
    if let Some(local_app_data) = env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local_app_data).join("Microsoft/WinGet/Links"));
    }
    if let Some(choco) = env::var_os("ChocolateyInstall") {
        dirs.push(PathBuf::from(choco).join("bin"));
    } else if let Some(program_data) = env::var_os("ProgramData") {
        dirs.push(PathBuf::from(program_data).join("chocolatey/bin"));
    }
    dirs.extend([
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
    ]);
    let dirs_check = |dir: &PathBuf| {
        if cfg!(windows) {
            ["exe", "cmd", "bat", "ps1"]
                .iter()
                .any(|ext| dir.join(format!("{}.{}", command, ext)).is_file())
        } else {
            dir.join(command).is_file()
        }
    };
    dirs.iter().any(dirs_check)
}

/// 检查桌面应用是否安装；不把残留配置目录视为安装依据。
pub fn application_exists(names: &[&str]) -> bool {
    #[cfg(target_os = "macos")]
    {
        let mut roots = vec![PathBuf::from("/Applications")];
        if let Some(home) = env::var_os("HOME") {
            roots.push(PathBuf::from(home).join("Applications"));
        }
        names.iter().any(|name| {
            roots
                .iter()
                .any(|root| root.join(format!("{}.app", name)).is_dir())
        })
    }
    #[cfg(windows)]
    {
        let mut roots = vec![];
        for key in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Some(value) = env::var_os(key) {
                let p = PathBuf::from(value);
                if key == "LOCALAPPDATA" {
                    roots.push(p.join("Programs"));
                }
                roots.push(p);
            }
        }
        names.iter().any(|name| {
            roots.iter().any(|root| {
                root.join(format!("{}.exe", name)).is_file()
                    || root.join(name).join(format!("{}.exe", name)).is_file()
            })
        })
    }
    #[cfg(target_os = "linux")]
    {
        let mut roots = vec![PathBuf::from("/usr/share/applications")];
        if let Some(data_home) = env::var_os("XDG_DATA_HOME") {
            roots.push(PathBuf::from(data_home).join("applications"));
        }
        if let Some(home) = env::var_os("HOME") {
            roots.push(PathBuf::from(home).join(".local/share/applications"));
        }
        return names.iter().any(|name| {
            let prefix = format!("{}.", name.to_lowercase());
            roots.iter().any(|root| {
                std::fs::read_dir(root).ok().is_some_and(|entries| {
                    entries.flatten().any(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .to_lowercase()
                            .starts_with(&prefix)
                    })
                })
            })
        });
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        let _ = names;
        false
    }
}

/// 检查用户主目录下的配置目录是否存在（兼容 Scoop / Winget / Store / 便携版等非标准安装）。
pub fn config_dir_exists(path: &str) -> bool {
    crate::paths::expand_home(path).is_dir()
}

