#[cfg(unix)]
use std::path::PathBuf;


/// Register or remove the app from the OS login-item list.
/// Mirrors the "开机自动启动" switch in Settings.
pub fn set_launch_at_login(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    #[cfg(target_os = "windows")]
    {
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        let mut cmd = std::process::Command::new("reg");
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
            // kSMErrorAlreadyRegistered(-69880)：已注册，视为成功。
            if rc == 0 || rc == -69880 {
                return Ok(());
            }
            return Err(format!("SMAppService error code {}", rc));
        }
        // 注销：kSMErrorJobNotFound(-69879) 表示本来就没注册，视为成功。
        let rc = unsafe { smapp_main_unregister() };
        if rc == 0 || rc == -69879 {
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
        let path = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("autostart/providerdock.desktop");
        if !enabled {
            let _ = std::fs::remove_file(&path);
            return Ok(());
        }
        let quoted_exe = exe
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let desktop = format!(
            "[Desktop Entry]\nType=Application\nName=ProviderDock\nExec=\"{}\"\nX-GNOME-Autostart-enabled=true\n",
            quoted_exe
        );
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&path, desktop).map_err(|e| e.to_string())?;
        return Ok(());
    }

    #[allow(unreachable_code)]
    Ok(())
}

/// 清理旧式 LaunchAgent 文件与已加载状态（SMAppService 注册成功后调用）。
#[cfg(target_os = "macos")]
fn unregister_legacy_launch_agent() {
    let path = dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Library/LaunchAgents/com.agent.provider.dock.plist");
    if path.exists() {
        let _ = std::process::Command::new("launchctl")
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
