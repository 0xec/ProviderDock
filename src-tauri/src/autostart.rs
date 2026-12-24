/// Register or remove the app from the OS login-item list.
/// Mirrors the "开机自动启动" switch in Settings.
pub fn set_launch_at_login(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        return windows_autostart::set_launch_at_login(enabled);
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

#[cfg(target_os = "windows")]
mod windows_autostart {
    use serde::Serialize;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    const APP_TASK_NAME: &str = "ProviderDock";
    const LEGACY_RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const TASK_XML_NS: &str = "http://schemas.microsoft.com/windows/2004/02/mit/task";

    #[derive(Serialize)]
    #[serde(rename = "Task")]
    struct TaskDef<'a> {
        #[serde(rename = "@version")]
        version: &'a str,
        #[serde(rename = "@xmlns")]
        xmlns: &'a str,
        #[serde(rename = "Triggers")]
        triggers: Triggers<'a>,
        #[serde(rename = "Principals")]
        principals: Principals<'a>,
        #[serde(rename = "Settings")]
        settings: Settings<'a>,
        #[serde(rename = "Actions")]
        actions: Actions<'a>,
    }

    #[derive(Serialize)]
    struct Triggers<'a> {
        #[serde(rename = "LogonTrigger")]
        logon_trigger: LogonTrigger<'a>,
    }

    #[derive(Serialize)]
    struct LogonTrigger<'a> {
        #[serde(rename = "Enabled")]
        enabled: bool,
        #[serde(rename = "UserId")]
        user_id: &'a str,
    }

    #[derive(Serialize)]
    struct Principals<'a> {
        #[serde(rename = "Principal")]
        principal: Principal<'a>,
    }

    #[derive(Serialize)]
    struct Principal<'a> {
        #[serde(rename = "@id")]
        id: &'a str,
        #[serde(rename = "UserId")]
        user_id: &'a str,
        #[serde(rename = "LogonType")]
        logon_type: &'a str,
        #[serde(rename = "RunLevel")]
        run_level: &'a str,
    }

    #[derive(Serialize)]
    struct Settings<'a> {
        #[serde(rename = "MultipleInstancesPolicy")]
        multiple_instances_policy: &'a str,
        #[serde(rename = "DisallowStartIfOnBatteries")]
        disallow_start_if_on_batteries: bool,
        #[serde(rename = "StopIfGoingOnBatteries")]
        stop_if_going_on_batteries: bool,
        #[serde(rename = "AllowHardTerminate")]
        allow_hard_terminate: bool,
        #[serde(rename = "StartWhenAvailable")]
        start_when_available: bool,
        #[serde(rename = "RunOnlyIfNetworkAvailable")]
        run_only_if_network_available: bool,
        #[serde(rename = "IdleSettings")]
        idle_settings: IdleSettings,
        #[serde(rename = "AllowStartOnDemand")]
        allow_start_on_demand: bool,
        #[serde(rename = "Enabled")]
        enabled: bool,
        #[serde(rename = "Hidden")]
        hidden: bool,
        #[serde(rename = "RunOnlyIfIdle")]
        run_only_if_idle: bool,
        #[serde(rename = "WakeToRun")]
        wake_to_run: bool,
        #[serde(rename = "ExecutionTimeLimit")]
        execution_time_limit: &'a str,
        #[serde(rename = "Priority")]
        priority: u8,
    }

    #[derive(Serialize)]
    struct IdleSettings {
        #[serde(rename = "StopOnIdleEnd")]
        stop_on_idle_end: bool,
        #[serde(rename = "RestartOnIdle")]
        restart_on_idle: bool,
    }

    #[derive(Serialize)]
    struct Actions<'a> {
        #[serde(rename = "@Context")]
        context: &'a str,
        #[serde(rename = "Exec")]
        exec: ExecAction<'a>,
    }

    #[derive(Serialize)]
    struct ExecAction<'a> {
        #[serde(rename = "Command")]
        command: &'a str,
        #[serde(rename = "WorkingDirectory")]
        working_directory: &'a str,
    }

    struct TempFileGuard(PathBuf);

    impl Drop for TempFileGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    /// Manage the Windows Scheduled Task (logon trigger) for login startup.
    /// Never writes to `HKCU\...\Run` and removes any legacy Run entry.
    pub fn set_launch_at_login(enabled: bool) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        set_task_for_exe(APP_TASK_NAME, enabled, &exe)?;
        remove_legacy_run_entry();
        Ok(())
    }

    pub(super) fn set_task_for_exe(task_name: &str, enabled: bool, exe: &Path) -> Result<(), String> {
        if !enabled {
            if !task_exists(task_name) {
                return Ok(());
            }
            let out = hidden_schtasks()
                .args(["/Delete", "/F", "/TN", task_name])
                .output()
                .map_err(|e| e.to_string())?;
            if !out.status.success() {
                return Err(format!(
                    "删除开机启动计划任务失败：{}",
                    command_error_text(&out.stderr, &out.stdout)
                ));
            }
            return Ok(());
        }

        let work_dir = exe
            .parent()
            .ok_or_else(|| "无法获取可执行文件所在目录".to_string())?;
        let user_sid = current_user_sid()?;
        let xml = build_task_xml(&user_sid, &exe.to_string_lossy(), &work_dir.to_string_lossy())?;
        let xml_bytes = encode_utf16le_with_bom(&xml);

        let tmp_path = std::env::temp_dir().join(format!(
            "providerdock-autostart-{}.xml",
            uuid::Uuid::new_v4()
        ));
        let _guard = TempFileGuard(tmp_path.clone());
        std::fs::write(&tmp_path, xml_bytes).map_err(|e| e.to_string())?;

        let out = hidden_schtasks()
            .args(["/Create", "/F", "/TN", task_name, "/XML"])
            .arg(&tmp_path)
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!(
                "创建开机启动计划任务失败：{}",
                command_error_text(&out.stderr, &out.stdout)
            ));
        }
        Ok(())
    }

    pub(super) fn task_exists(task_name: &str) -> bool {
        hidden_schtasks()
            .args(["/Query", "/TN", task_name])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn hidden_schtasks() -> Command {
        let exe = std::env::var_os("SystemRoot")
            .map(|r| PathBuf::from(r).join("System32").join("schtasks.exe"))
            .unwrap_or_else(|| PathBuf::from("schtasks.exe"));
        let mut cmd = Command::new(exe);
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd
    }

    fn command_error_text(stderr: &[u8], stdout: &[u8]) -> String {
        let err = String::from_utf8_lossy(stderr).trim().to_string();
        if !err.is_empty() {
            err
        } else {
            String::from_utf8_lossy(stdout).trim().to_string()
        }
    }

    pub(super) fn build_task_xml(
        user_sid: &str,
        exec_path: &str,
        work_dir: &str,
    ) -> Result<String, String> {
        let task = TaskDef {
            version: "1.2",
            xmlns: TASK_XML_NS,
            triggers: Triggers {
                logon_trigger: LogonTrigger {
                    enabled: true,
                    user_id: user_sid,
                },
            },
            principals: Principals {
                principal: Principal {
                    id: "Author",
                    user_id: user_sid,
                    logon_type: "InteractiveToken",
                    run_level: "LeastPrivilege",
                },
            },
            settings: Settings {
                multiple_instances_policy: "IgnoreNew",
                disallow_start_if_on_batteries: false,
                stop_if_going_on_batteries: false,
                allow_hard_terminate: true,
                start_when_available: false,
                run_only_if_network_available: false,
                idle_settings: IdleSettings {
                    stop_on_idle_end: false,
                    restart_on_idle: false,
                },
                allow_start_on_demand: true,
                enabled: true,
                hidden: false,
                run_only_if_idle: false,
                wake_to_run: false,
                execution_time_limit: "PT0S",
                priority: 7,
            },
            actions: Actions {
                context: "Author",
                exec: ExecAction {
                    command: exec_path,
                    working_directory: work_dir,
                },
            },
        };
        let body = quick_xml::se::to_string(&task)
            .map_err(|e| format!("序列化计划任务 XML 失败：{e}"))?;
        Ok(format!("<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n{body}\n"))
    }

    pub(super) fn encode_utf16le_with_bom(s: &str) -> Vec<u8> {
        let units: Vec<u16> = s.encode_utf16().collect();
        let mut buf = Vec::with_capacity(2 + units.len() * 2);
        buf.extend_from_slice(&[0xFF, 0xFE]);
        for u in units {
            buf.extend_from_slice(&u.to_le_bytes());
        }
        buf
    }

    fn current_user_sid() -> Result<String, String> {
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)
                .map_err(|e| format!("获取当前进程令牌失败：{e}"))?;

            let result = (|| {
                let mut needed = 0u32;
                let _ = GetTokenInformation(token, TokenUser, None, 0, &mut needed);
                if needed == 0 {
                    return Err("获取用户信息缓冲区大小失败".to_string());
                }
                let mut buffer = vec![0u8; needed as usize];
                GetTokenInformation(
                    token,
                    TokenUser,
                    Some(buffer.as_mut_ptr().cast()),
                    needed,
                    &mut needed,
                )
                .map_err(|e| format!("读取当前用户 SID 信息失败：{e}"))?;

                let token_user = &*(buffer.as_ptr().cast::<TOKEN_USER>());
                let mut sid_ptr = PWSTR::null();
                ConvertSidToStringSidW(token_user.User.Sid, &mut sid_ptr)
                    .map_err(|e| format!("转换用户 SID 字符串失败：{e}"))?;
                let sid_string = sid_ptr
                    .to_string()
                    .map_err(|e| format!("解码用户 SID 字符串失败：{e}"))?;
                let _ = LocalFree(Some(HLOCAL(sid_ptr.0.cast())));
                Ok(sid_string)
            })();

            let _ = CloseHandle(token);
            result
        }
    }

    /// Remove any legacy `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\ProviderDock` entry
    /// without ever creating or writing to the Run key.
    fn remove_legacy_run_entry() {
        let key_w = to_wide_null(LEGACY_RUN_KEY);
        let value_w = to_wide_null(APP_TASK_NAME);
        unsafe {
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(key_w.as_ptr()),
                Some(0),
                KEY_SET_VALUE,
                &mut hkey,
            )
            .is_ok()
            {
                let _ = RegDeleteValueW(hkey, PCWSTR(value_w.as_ptr()));
                let _ = RegCloseKey(hkey);
            }
        }
    }

    fn to_wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }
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

    #[cfg(target_os = "windows")]
    mod windows_tests {
        use super::super::windows_autostart::{
            build_task_xml, encode_utf16le_with_bom, set_task_for_exe, task_exists,
        };

        #[test]
        fn builds_valid_task_scheduler_xml() {
            let xml = build_task_xml(
                "S-1-5-21-1-2-3-1001",
                r"C:\Program Files\ProviderDock\A&B.exe",
                r"C:\Program Files\ProviderDock",
            )
            .expect("serialize task xml");
            assert!(xml.starts_with("<?xml version=\"1.0\" encoding=\"UTF-16\"?>\n"));
            assert!(xml.contains("<LogonTrigger>"), "xml: {xml}");
            assert!(xml.contains("<UserId>S-1-5-21-1-2-3-1001</UserId>"), "xml: {xml}");
            assert!(xml.contains("<LogonType>InteractiveToken</LogonType>"), "xml: {xml}");
            assert!(xml.contains("<RunLevel>LeastPrivilege</RunLevel>"), "xml: {xml}");
            assert!(xml.contains("A&amp;B.exe"), "xml: {xml}");
            assert!(
                xml.contains("<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>"),
                "xml: {xml}"
            );
            assert!(
                xml.contains("<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>"),
                "xml: {xml}"
            );
            assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"), "xml: {xml}");
            assert!(
                xml.contains("<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>"),
                "xml: {xml}"
            );
        }

        #[test]
        fn encodes_utf16le_with_bom() {
            let bytes = encode_utf16le_with_bom("AB");
            assert_eq!(bytes, vec![0xFF, 0xFE, b'A', 0x00, b'B', 0x00]);
        }

        #[test]
        fn scheduled_task_round_trip() {
            const TEST_TASK: &str = "ProviderDockAutoStartTest";
            let exe = std::env::current_exe().expect("current_exe");
            // Ensure clean state before test.
            let _ = set_task_for_exe(TEST_TASK, false, &exe);
            set_task_for_exe(TEST_TASK, true, &exe).expect("create scheduled task");
            assert!(task_exists(TEST_TASK), "expected test task to exist");
            set_task_for_exe(TEST_TASK, false, &exe).expect("delete scheduled task");
            assert!(!task_exists(TEST_TASK), "expected test task to be deleted");
        }
    }
}
