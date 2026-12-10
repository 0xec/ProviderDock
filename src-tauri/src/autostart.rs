#[cfg(unix)]
use std::path::PathBuf;

#[cfg(target_os = "macos")]
fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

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
        // 自启目标统一指向正式安装路径，避免开发构建（target/debug）
        // 把临时路径注册进系统登录项。安装版不存在时回退当前 exe。
        let installed = std::path::Path::new("/Applications/ProviderDock.app/Contents/MacOS/providerdock");
        let exe = if installed.exists() {
            installed.to_path_buf()
        } else {
            std::env::current_exe().map_err(|e| e.to_string())?
        };
        let path = dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Library/LaunchAgents/com.agent.provider.dock.plist");
        if !enabled {
            if path.exists() {
                let _ = std::process::Command::new("launchctl")
                    .args(["unload", "-w", &path.to_string_lossy()])
                    .status();
            }
            let _ = std::fs::remove_file(&path);
            return Ok(());
        }
        let escaped_exe = escape_xml(&exe.to_string_lossy());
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
            escaped_exe
        );
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // Writing to ~/Library/LaunchAgents registers the agent for next login
        // without calling `launchctl load -w`, which with RunAtLoad=true would
        // immediately spawn a duplicate instance of ProviderDock.
        std::fs::write(&path, plist).map_err(|e| e.to_string())?;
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
