#[cfg(target_os = "macos")]
use std::path::PathBuf;

/// Register or remove the app from the OS login-item list.
/// Mirrors the "开机自动启动" switch in Settings.
pub fn set_launch_at_login(enabled: bool) -> Result<(), String> {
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
        let path = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Library/LaunchAgents/com.agent.provider.dock.plist");
        if !enabled {
            let _ = std::fs::remove_file(&path);
            return Ok(());
        }
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>com.agent.provider.dock</string>
  <key>ProgramArguments</key>
  <array><string>{}</string></array>
  <key>RunAtLoad</key><true/>
</dict>
</plist>
"#,
            exe.display()
        );
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&path, plist).map_err(|e| e.to_string())?;
        let _ = std::process::Command::new("launchctl")
            .args(["load", "-w", &path.to_string_lossy()])
            .status();
        return Ok(());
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
        let desktop = format!(
            "[Desktop Entry]\nType=Application\nName=ProviderDock\nExec={}\nX-GNOME-Autostart-enabled=true\n",
            exe.display()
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
