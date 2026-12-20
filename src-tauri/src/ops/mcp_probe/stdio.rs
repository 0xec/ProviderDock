//! Local stdio probing (NDJSON and Content-Length framing).

use super::jsonrpc::{initialize_request_payload, parse_initialize_response};
use super::McpTestResult;
use crate::agents::config_io::{m_env, parse_shell_args};
use crate::ops::mcp_transport::compact_snippet;
use serde_json::Value;
use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

const MAX_STDERR_BYTES: usize = 4096;
const MAX_CONTENT_LENGTH: usize = 4 * 1024 * 1024;

// ---------- Local stdio probing ----------

fn build_enriched_path_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(path) = env::var_os("PATH") {
        dirs.extend(env::split_paths(&path));
    }
    if let Some(home) = env::var_os("HOME") {
        let home = PathBuf::from(home);
        // Include newest nvm node bin first so GUI launches without shell rc still resolve npx/node.
        let nvm_dir = home.join(".nvm/versions/node");
        if let Ok(entries) = std::fs::read_dir(&nvm_dir) {
            let mut vers: Vec<PathBuf> = entries
                .filter_map(|e| e.ok().map(|x| x.path()))
                .filter(|p| p.is_dir())
                .collect();
            vers.sort();
            for v in vers.into_iter().rev() {
                dirs.push(v.join("bin"));
            }
        }
        dirs.extend([
            home.join(".local/bin"),
            home.join(".bun/bin"),
            home.join(".npm-global/bin"),
            home.join(".cargo/bin"),
            home.join(".volta/bin"),
            home.join(".fnm/current/bin"),
            home.join(".asdf/shims"),
            home.join(".mise/shims"),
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

    let mut dedup = Vec::new();
    for d in dirs {
        if !d.as_os_str().is_empty() && !dedup.contains(&d) {
            dedup.push(d);
        }
    }
    dedup
}

fn find_executable_in_dirs(prog: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let p = Path::new(prog);
    if prog.contains('/') || prog.contains('\\') || p.is_absolute() {
        return p.is_file().then(|| p.to_path_buf());
    }
    for dir in dirs {
        if cfg!(windows) {
            if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                let _ = ext;
                let cand = dir.join(prog);
                if cand.is_file() {
                    return Some(cand);
                }
            } else {
                for ext in ["exe", "cmd", "bat"] {
                    let cand = dir.join(format!("{}.{}", prog, ext));
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        } else {
            let cand = dir.join(prog);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if cand
                    .metadata()
                    .map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
                    .unwrap_or(false)
                {
                    return Some(cand);
                }
            }
            #[cfg(not(unix))]
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

async fn cleanup_child(mut child: Child, stdin: Option<ChildStdin>) {
    drop(stdin);
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        let _ = std::process::Command::new("/bin/kill")
            .args(["-KILL", &format!("-{pid}")])
            .status();
    }
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_millis(300), child.wait()).await;
}

async fn collect_stderr_bounded(handle: Option<tokio::task::JoinHandle<String>>) -> String {
    let Some(mut h) = handle else {
        return String::new();
    };
    match tokio::time::timeout(Duration::from_millis(200), &mut h).await {
        Ok(Ok(s)) => s,
        _ => {
            h.abort();
            String::new()
        }
    }
}

async fn drain_stderr(mut stderr: ChildStderr) -> String {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        match stderr.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                let remaining = MAX_STDERR_BYTES.saturating_sub(buf.len());
                if remaining > 0 {
                    buf.extend_from_slice(&chunk[..n.min(remaining)]);
                }
            }
        }
    }
    String::from_utf8_lossy(&buf).trim().to_string()
}

async fn read_stdio_initialize(
    stdout: ChildStdout,
) -> Result<(Option<String>, Option<String>), String> {
    use crate::ops::mcp_transport::{read_bounded_line, LineRead};
    let mut reader = BufReader::new(stdout);
    loop {
        let line_bytes = match read_bounded_line(&mut reader, MAX_CONTENT_LENGTH).await {
            Ok(LineRead::Eof) => return Err("EOF".to_string()),
            Ok(LineRead::TooLarge) => return Err("MCP 输出单行超出大小限制".to_string()),
            Ok(LineRead::Line(b)) => b,
            Err(e) => return Err(format!("读取 MCP 输出失败: {}", e)),
        };
        let line = String::from_utf8_lossy(&line_bytes);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // LSP / Content-Length framing support
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("Content-Length") {
                let len = v
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| "MCP 输出 Content-Length 非法".to_string())?;
                if len > MAX_CONTENT_LENGTH {
                    return Err("MCP 响应体过大".to_string());
                }
                // Consume remaining header lines until empty line
                loop {
                    let hdr_bytes = match read_bounded_line(&mut reader, 16 * 1024).await {
                        Ok(LineRead::Eof) => return Err("EOF".to_string()),
                        Ok(LineRead::TooLarge) => return Err("MCP 响应头过大".to_string()),
                        Ok(LineRead::Line(b)) => b,
                        Err(e) => return Err(format!("读取 MCP 响应头失败: {}", e)),
                    };
                    if String::from_utf8_lossy(&hdr_bytes).trim().is_empty() {
                        break;
                    }
                }
                let mut body = vec![0u8; len];
                reader
                    .read_exact(&mut body)
                    .await
                    .map_err(|_| "EOF".to_string())?;
                if let Ok(val) = serde_json::from_slice::<Value>(&body) {
                    if let Some(res) = parse_initialize_response(&val) {
                        return res;
                    }
                }
                continue;
            }
        }

        // NDJSON line-delimited framing (ignore non-JSON startup banners/logs)
        if trimmed.starts_with('{') {
            if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                if let Some(res) = parse_initialize_response(&val) {
                    return res;
                }
            }
        }
    }
}

pub(super) async fn probe_stdio(
    entry: &Value,
    transport: &str,
    timeout: Duration,
    start: Instant,
) -> McpTestResult {
    let tokens = parse_shell_args(transport);
    if tokens.is_empty() {
        return McpTestResult::failure("启动命令为空", start.elapsed().as_millis() as u64);
    }

    let path_dirs = build_enriched_path_dirs();
    let user_env = m_env(entry);
    // Preserve custom PATH precedence (first entry wins) ahead of default enriched dirs.
    let mut search_dirs = Vec::new();
    if let Some(custom_path) = user_env
        .as_object()
        .and_then(|o| o.get("PATH"))
        .and_then(|v| v.as_str())
    {
        for p in env::split_paths(custom_path) {
            if !search_dirs.contains(&p) {
                search_dirs.push(p);
            }
        }
    }
    for p in &path_dirs {
        if !search_dirs.contains(p) {
            search_dirs.push(p.clone());
        }
    }

    let prog = &tokens[0];
    let resolved = match find_executable_in_dirs(prog, &search_dirs) {
        Some(p) => p,
        None => {
            return McpTestResult::failure(
                format!("未找到可执行文件「{}」，请确认已安装或在 PATH 中", prog),
                start.elapsed().as_millis() as u64,
            );
        }
    };

    let joined_path = env::join_paths(&path_dirs).unwrap_or_default();
    let mut cmd = Command::new(&resolved);
    cmd.args(&tokens[1..])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Never hand the app's full environment (tokens, credentials, loader
    // variables) to a third-party MCP process: start from a minimal whitelist.
    cmd.env_clear();
    #[cfg(windows)]
    const PARENT_ENV_PASSTHROUGH: &[&str] = &[
        "HOME",
        "USERPROFILE",
        "USERNAME",
        "USER",
        "LOGNAME",
        "TMP",
        "TEMP",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "SystemRoot",
        "SystemDrive",
        "ComSpec",
        "PATHEXT",
        "APPDATA",
        "LOCALAPPDATA",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "ProgramData",
        "NUMBER_OF_PROCESSORS",
    ];
    #[cfg(not(windows))]
    const PARENT_ENV_PASSTHROUGH: &[&str] =
        &["HOME", "USER", "LOGNAME", "TMPDIR", "TMP", "TEMP", "LANG", "LC_ALL", "LC_CTYPE"];
    for key in PARENT_ENV_PASSTHROUGH {
        if let Some(val) = env::var_os(key) {
            cmd.env(key, val);
        }
    }
    cmd.env("PATH", &joined_path);
    #[cfg(unix)]
    {
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW
        cmd.creation_flags(0x08000000);
    }
    if let Some(obj) = user_env.as_object() {
        for (k, v) in obj {
            if !crate::agents::env_policy::is_allowed_mcp_env_key(k) {
                crate::logger::warn(
                    "providerdock.mcp_probe",
                    &format!("ignoring unsafe MCP env key during probe: {}", k),
                );
                continue;
            }
            if let Some(s) = v.as_str() {
                if k.eq_ignore_ascii_case("PATH") {
                    let mut merged: Vec<std::path::PathBuf> =
                        env::split_paths(s).collect();
                    for dir in &path_dirs {
                        if !merged.contains(dir) {
                            merged.push(dir.clone());
                        }
                    }
                    if let Ok(joined) = env::join_paths(&merged) {
                        cmd.env("PATH", joined);
                    }
                } else {
                    cmd.env(k.trim(), s);
                }
            }
        }
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return McpTestResult::failure(
                format!("启动本地进程失败: {}", e),
                start.elapsed().as_millis() as u64,
            );
        }
    };

    let mut stdin = match child.stdin.take() {
        Some(s) => s,
        None => {
            cleanup_child(child, None).await;
            return McpTestResult::failure(
                "无法打开进程标准输入",
                start.elapsed().as_millis() as u64,
            );
        }
    };
    let stdout = match child.stdout.take() {
        Some(s) => s,
        None => {
            cleanup_child(child, Some(stdin)).await;
            return McpTestResult::failure(
                "无法打开进程标准输出",
                start.elapsed().as_millis() as u64,
            );
        }
    };
    let stderr_handle = child.stderr.take().map(|s| tokio::spawn(drain_stderr(s)));

    let init_line = format!("{}\n", initialize_request_payload());
    if let Err(e) = stdin.write_all(init_line.as_bytes()).await {
        cleanup_child(child, Some(stdin)).await;
        let stderr_text = collect_stderr_bounded(stderr_handle).await;
        let detail = if stderr_text.is_empty() {
            format!("发送初始化请求失败: {}", e)
        } else {
            format!(
                "发送初始化请求失败: {}（{}）",
                e,
                compact_snippet(&stderr_text)
            )
        };
        return McpTestResult::failure(detail, start.elapsed().as_millis() as u64);
    }
    let _ = stdin.flush().await;

    let read_res = tokio::time::timeout(timeout, read_stdio_initialize(stdout)).await;
    let latency_ms = start.elapsed().as_millis() as u64;

    match read_res {
        Ok(Ok((name, version))) => {
            cleanup_child(child, Some(stdin)).await;
            if let Some(h) = stderr_handle {
                h.abort();
            }
            McpTestResult::success(name, version, latency_ms)
        }
        Ok(Err(err_msg)) => {
            drop(stdin);
            let exit_status = tokio::time::timeout(Duration::from_millis(300), child.wait()).await;
            if exit_status.is_err() {
                #[cfg(unix)]
                if let Some(pid) = child.id() {
                    let _ = std::process::Command::new("/bin/kill")
                        .args(["-KILL", &format!("-{pid}")])
                        .status();
                }
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
            }
            let stderr_text = collect_stderr_bounded(stderr_handle).await;
            let msg = if err_msg == "EOF" {
                let code_part = match exit_status {
                    Ok(Ok(st)) => match st.code() {
                        Some(c) => format!("进程提前退出（退出码 {}）", c),
                        None => "进程被信号终止".to_string(),
                    },
                    _ => "进程未返回 MCP 握手响应即关闭输出".to_string(),
                };
                if stderr_text.is_empty() {
                    code_part
                } else {
                    format!("{}: {}", code_part, compact_snippet(&stderr_text))
                }
            } else if stderr_text.is_empty() {
                err_msg
            } else {
                format!("{}: {}", err_msg, compact_snippet(&stderr_text))
            };
            McpTestResult::failure(msg, latency_ms)
        }
        Err(_) => {
            cleanup_child(child, Some(stdin)).await;
            let stderr_text = collect_stderr_bounded(stderr_handle).await;
            let msg = if stderr_text.is_empty() {
                format!("进程握手超时（{} 秒）", timeout.as_secs().max(1))
            } else {
                format!(
                    "进程握手超时（{} 秒）: {}",
                    timeout.as_secs().max(1),
                    compact_snippet(&stderr_text)
                )
            };
            McpTestResult::failure(msg, latency_ms)
        }
    }
}
