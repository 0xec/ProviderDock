/// Register or remove the app from the OS login-item list.
/// Mirrors the "开机自动启动" switch in Settings.
pub fn set_launch_at_login(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        let reg_exe = std::env::var_os("SystemRoot")
            .map(|r| std::path::PathBuf::from(r).join("System32").join("reg.exe"))
            .unwrap_or_else(|| std::path::PathBuf::from("reg"));
        let mut cmd = std::process::Command::new(reg_exe);
        if enabled {
            cmd.args(["add", key, "/v", "ProviderDock", "/t", "REG_SZ", "/d"])
                .arg(format!("\"{}\"", exe.display()))
                .arg("/f");
        } else {
            cmd.args(["delete", key, "/v", "ProviderDock", "/f"]);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x08000000);
        }
        let out = cmd.output().map_err(|e| e.to_string())?;
        if enabled && !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    {
        // 使用官方 ServiceManagement API（macOS 13+）注册 app 级登录项：
        // 系统设置里显示应用图标与名称，用户可直接开关。
        // 先清理旧式 LaunchAgent，避免与 SMAppService 重复注册。
        unregister_legacy_launch_agent();
        if enabled {
            let rc = unsafe { smapp_main_register() };
            // kSMErrorAlreadyRegistered (12; legacy alias -69880)：已注册，视为成功。
            if rc == 0 || rc == 12 || rc == -69880 {
                return Ok(());
            }
            return Err(format!("SMAppService error code {}", rc));
        }
        // 注销：kSMErrorJobNotFound (6; legacy alias -69879) 表示本来就没注册，视为成功。
        let rc = unsafe { smapp_main_unregister() };
        if rc == 0 || rc == 6 || rc == -69879 {
            return Ok(());
        }
        // 用户在系统设置里手动开关过该登录项时，unregister 可能返回
        // -102（Operation not permitted）；此时登录项已交由用户控制，
        // 视为成功，避免设置页开关与系统状态脱节。
        if rc == -102 {
            return Ok(());
        }
        return Err(format!("SMAppService error code {}", rc));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let config_dir = dirs::config_dir()
            .ok_or_else(|| "无法定位用户配置目录（XDG_CONFIG_HOME / HOME 未设置）".to_string())?;
        let path = config_dir.join("autostart/providerdock.desktop");
        if !enabled {
            let _ = std::fs::remove_file(&path);
            return Ok(());
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe_str = exe.to_string_lossy();
        if exe_str.contains('\n') || exe_str.contains('\r') || exe_str.contains('\0') {
            return Err("可执行文件路径包含非法换行或空字符".to_string());
        }
        let escaped_exe = escape_desktop_exec_arg(&exe_str);
        let desktop = format!(
            "[Desktop Entry]\nType=Application\nName=ProviderDock\nExec=\"{}\"\nX-GNOME-Autostart-enabled=true\n",
            escaped_exe
        );
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&path, desktop).map_err(|e| e.to_string())?;
        return Ok(());
    }

    #[allow(unreachable_code)]
    Ok(())
}

/// Escape an argument for use inside double quotes in a Freedesktop `.desktop` `Exec` entry.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn escape_desktop_exec_arg(arg: &str) -> String {
    let mut out = String::with_capacity(arg.len());
    for ch in arg.chars() {
        match ch {
            // Desktop-entry string escaping + Exec double-quote escaping.
            '\\' => out.push_str("\\\\\\\\"),
            '"' => out.push_str("\\\\\""),
            '`' => out.push_str("\\\\`"),
            '$' => out.push_str("\\\\$"),
            '%' => out.push_str("%%"),
            _ => out.push(ch),
        }
    }
    out
}

/// 清理旧式 LaunchAgent 文件与已加载状态（SMAppService 注册成功后调用）。
#[cfg(target_os = "macos")]
fn unregister_legacy_launch_agent() {
    let Some(home) = dirs::home_dir() else {
        return;
    };
    let path = home.join("Library/LaunchAgents/com.agent.provider.dock.plist");
    if path.exists() {
        let _ = std::process::Command::new("/bin/launchctl")
            .args(["unload", "-w", &path.to_string_lossy()])
            .status();
        let _ = std::fs::remove_file(&path);
    }
}

// SMAppService 桥接（build.rs 编译 macos-native/smapp.m 生成 libsmapp.a）。
// 返回 0 表示成功；其余为 NSError code。
#[cfg(target_os = "macos")]
extern "C" {
    fn smapp_main_register() -> i32;
    fn smapp_main_unregister() -> i32;
}

#[cfg(test)]
mod tests {
    use super::escape_desktop_exec_arg;

    #[test]
    fn escapes_desktop_exec_special_chars() {
        assert_eq!(
            escape_desktop_exec_arg("/opt/my$app/`x`/%u/\"bin\"\\a"),
            "/opt/my\\\\$app/\\\\`x\\\\`/%%u/\\\\\"bin\\\\\"\\\\\\\\a"
        );
    }
}
