//! Active MCP server health/availability probing via MCP JSON-RPC 2.0 `initialize` handshake.
//! Supports local `stdio` commands (NDJSON and `Content-Length` framing) and remote
//! Streamable HTTP / legacy SSE transports.

use crate::agents::config_io::{
    extract_http_url, is_remote_mcp_transport, m_env, m_headers, parse_shell_args, str_field,
};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, CONTENT_TYPE};
use serde::Serialize;
use serde_json::{json, Value};
use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};

const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_STDERR_BYTES: usize = 4096;
const MAX_CONTENT_LENGTH: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpTestResult {
    pub ok: bool,
    pub message: String,
    pub server_name: Option<String>,
    pub server_version: Option<String>,
    pub latency_ms: u64,
}

impl McpTestResult {
    fn success(
        server_name: Option<String>,
        server_version: Option<String>,
        latency_ms: u64,
    ) -> Self {
        let info = match (&server_name, &server_version) {
            (Some(n), Some(v)) if !n.is_empty() && !v.is_empty() => format!(" · {} v{}", n, v),
            (Some(n), _) if !n.is_empty() => format!(" · {}", n),
            _ => String::new(),
        };
        Self {
            ok: true,
            message: format!("验证通过{}", info),
            server_name,
            server_version,
            latency_ms,
        }
    }

    fn failure(msg: impl Into<String>, latency_ms: u64) -> Self {
        Self {
            ok: false,
            message: msg.into(),
            server_name: None,
            server_version: None,
            latency_ms,
        }
    }
}

fn initialize_request_payload() -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {
                "name": "ProviderDock",
                "version": env!("CARGO_PKG_VERSION")
            }
        }
    })
}

type ServerIdentity = (Option<String>, Option<String>);
type InitParseOutcome = Option<Result<ServerIdentity, String>>;

/// Inspect a JSON-RPC payload for the `id: 1` `initialize` response.
/// Returns `None` for notifications or unrelated IDs.
fn parse_initialize_response(val: &Value) -> InitParseOutcome {
    let id = val.get("id")?;
    let id_matches = id.as_i64() == Some(1)
        || id.as_u64() == Some(1)
        || id.as_str() == Some("1");
    if !id_matches {
        return None;
    }

    if let Some(err) = val.get("error").filter(|e| !e.is_null()) {
        let msg = err
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("服务端返回 JSON-RPC 错误");
        let code = err.get("code").and_then(|v| v.as_i64());
        return Some(Err(match code {
            Some(c) => format!("握手失败 ({}): {}", c, msg),
            None => format!("握手失败: {}", msg),
        }));
    }

    if let Some(res) = val.get("result").and_then(|r| r.as_object()) {
        let info = res.get("serverInfo").and_then(|i| i.as_object());
        let name = info
            .and_then(|i| i.get("name"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let version = info
            .and_then(|i| i.get("version"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        return Some(Ok((name, version)));
    }

    None
}

pub async fn probe_mcp_server(entry: &Value) -> McpTestResult {
    probe_mcp_server_with_timeout(entry, DEFAULT_PROBE_TIMEOUT).await
}

pub async fn probe_mcp_server_with_timeout(entry: &Value, timeout: Duration) -> McpTestResult {
    let start = Instant::now();
    let transport = str_field(entry, "transport");
    let trimmed = transport.trim();
    if trimmed.is_empty() {
        return McpTestResult::failure("未配置启动命令或服务地址", 0);
    }

    if is_remote_mcp_transport(trimmed) {
        let res = tokio::time::timeout(timeout, probe_remote(entry, trimmed)).await;
        let latency_ms = start.elapsed().as_millis() as u64;
        match res {
            Ok(Ok((name, version))) => McpTestResult::success(name, version, latency_ms),
            Ok(Err(e)) => McpTestResult::failure(e, latency_ms),
            Err(_) => McpTestResult::failure(
                format!("连接超时（{} 秒）", timeout.as_secs().max(1)),
                latency_ms,
            ),
        }
    } else {
        probe_stdio(entry, trimmed, timeout, start).await
    }
}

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
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

async fn cleanup_child(mut child: Child, stdin: Option<ChildStdin>) {
    drop(stdin);
    let _ = child.start_kill();
    let _ = tokio::time::timeout(Duration::from_millis(300), child.wait()).await;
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
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| format!("读取 MCP 输出失败: {}", e))?;
        if n == 0 {
            return Err("EOF".to_string());
        }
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
                    let mut hdr = String::new();
                    let hn = reader
                        .read_line(&mut hdr)
                        .await
                        .map_err(|e| format!("读取 MCP 响应头失败: {}", e))?;
                    if hn == 0 {
                        return Err("EOF".to_string());
                    }
                    if hdr.trim().is_empty() {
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

async fn probe_stdio(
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
    // Collect additional search dirs if user supplied custom PATH in env.
    let mut search_dirs = path_dirs.clone();
    if let Some(custom_path) = user_env
        .as_object()
        .and_then(|o| o.get("PATH"))
        .and_then(|v| v.as_str())
    {
        for p in env::split_paths(custom_path) {
            if !search_dirs.contains(&p) {
                search_dirs.insert(0, p);
            }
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
        .kill_on_drop(true)
        .env("PATH", &joined_path);
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW
        cmd.creation_flags(0x08000000);
    }
    if let Some(obj) = user_env.as_object() {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                cmd.env(k, s);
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
            return McpTestResult::failure("无法打开进程标准输入", start.elapsed().as_millis() as u64);
        }
    };
    let stdout = match child.stdout.take() {
        Some(s) => s,
        None => {
            cleanup_child(child, Some(stdin)).await;
            return McpTestResult::failure("无法打开进程标准输出", start.elapsed().as_millis() as u64);
        }
    };
    let stderr_handle = child.stderr.take().map(|s| tokio::spawn(drain_stderr(s)));

    let init_line = format!("{}\n", initialize_request_payload());
    if let Err(e) = stdin.write_all(init_line.as_bytes()).await {
        cleanup_child(child, Some(stdin)).await;
        let stderr_text = match stderr_handle {
            Some(h) => h.await.unwrap_or_default(),
            None => String::new(),
        };
        let detail = if stderr_text.is_empty() {
            format!("发送初始化请求失败: {}", e)
        } else {
            format!("发送初始化请求失败: {}（{}）", e, compact_snippet(&stderr_text))
        };
        return McpTestResult::failure(detail, start.elapsed().as_millis() as u64);
    }
    let _ = stdin.flush().await;

    let read_res = tokio::time::timeout(timeout, read_stdio_initialize(stdout)).await;
    let latency_ms = start.elapsed().as_millis() as u64;

    match read_res {
        Ok(Ok((name, version))) => {
            cleanup_child(child, Some(stdin)).await;
            McpTestResult::success(name, version, latency_ms)
        }
        Ok(Err(err_msg)) => {
            drop(stdin);
            let exit_status =
                tokio::time::timeout(Duration::from_millis(300), child.wait()).await;
            if exit_status.is_err() {
                let _ = child.start_kill();
                let _ = tokio::time::timeout(Duration::from_millis(200), child.wait()).await;
            }
            let stderr_text = match stderr_handle {
                Some(h) => h.await.unwrap_or_default(),
                None => String::new(),
            };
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
            let stderr_text = match stderr_handle {
                Some(h) => h.await.unwrap_or_default(),
                None => String::new(),
            };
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

fn compact_snippet(s: &str) -> String {
    let single_line = s
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    let mut out = String::new();
    for ch in single_line.chars().take(180) {
        out.push(ch);
    }
    if single_line.chars().count() > 180 {
        out.push_str("...");
    }
    out
}

// ---------- Remote HTTP / SSE probing ----------

enum StreamableError {
    Auth(String),
    FallbackEligible(String),
    Terminal(String),
}

fn build_custom_headers(entry: &Value) -> Result<HeaderMap, String> {
    let mut map = HeaderMap::new();
    if let Some(obj) = m_headers(entry).as_object() {
        for (k, v) in obj {
            let name = HeaderName::from_bytes(k.trim().as_bytes())
                .map_err(|_| format!("请求头名称非法: {}", k))?;
            let val_str = v.as_str().unwrap_or("");
            let val = HeaderValue::from_str(val_str)
                .map_err(|_| format!("请求头「{}」的值包含非法字符", k))?;
            map.insert(name, val);
        }
    }
    Ok(map)
}

#[derive(Default)]
struct SseBuffer {
    raw: String,
    current_event: String,
    current_data: Vec<String>,
}

impl SseBuffer {
    fn push_bytes(&mut self, bytes: &[u8]) -> Vec<(String, String)> {
        let chunk = String::from_utf8_lossy(bytes);
        self.raw.push_str(&chunk);
        let mut events = Vec::new();
        while let Some(pos) = self.raw.find('\n') {
            let mut line = self.raw[..pos].to_string();
            self.raw.drain(..=pos);
            if line.ends_with('\r') {
                line.pop();
            }
            if line.is_empty() {
                if !self.current_data.is_empty() {
                    let ev_name = if self.current_event.is_empty() {
                        "message".to_string()
                    } else {
                        std::mem::take(&mut self.current_event)
                    };
                    let data = std::mem::take(&mut self.current_data).join("\n");
                    events.push((ev_name, data));
                } else {
                    self.current_event.clear();
                }
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            if let Some(rest) = line.strip_prefix("event:") {
                self.current_event = rest.trim().to_string();
            } else if let Some(rest) = line.strip_prefix("data:") {
                let d = rest.strip_prefix(' ').unwrap_or(rest);
                self.current_data.push(d.to_string());
            }
        }
        events
    }
}

async fn read_sse_initialize_from_response(
    mut resp: reqwest::Response,
) -> Result<(Option<String>, Option<String>), String> {
    let mut sse = SseBuffer::default();
    loop {
        match resp.chunk().await {
            Ok(Some(bytes)) => {
                for (_ev, data) in sse.push_bytes(&bytes) {
                    if let Ok(val) = serde_json::from_str::<Value>(data.trim()) {
                        if let Some(res) = parse_initialize_response(&val) {
                            return res;
                        }
                    }
                }
            }
            Ok(None) => {
                return Err("SSE 数据流结束但未收到 MCP 初始化响应".to_string());
            }
            Err(e) => {
                return Err(format!("读取 SSE 响应失败: {}", e));
            }
        }
    }
}

async fn try_streamable_http(
    client: &reqwest::Client,
    url: &reqwest::Url,
    headers: &HeaderMap,
) -> Result<(Option<String>, Option<String>), StreamableError> {
    let mut req = client
        .post(url.clone())
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json, text/event-stream")
        .json(&initialize_request_payload());
    for (k, v) in headers {
        req = req.header(k, v);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| StreamableError::Terminal(format!("请求失败: {}", e)))?;
    let status = resp.status();
    let code = status.as_u16();
    if code == 401 || code == 403 {
        return Err(StreamableError::Auth(format!(
            "鉴权失败 (HTTP {})，请检查请求头或授权状态",
            code
        )));
    }
    if matches!(code, 400 | 404 | 405 | 415 | 501) {
        return Err(StreamableError::FallbackEligible(format!(
            "HTTP {}",
            code
        )));
    }
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        let snippet = compact_snippet(&body);
        return Err(StreamableError::Terminal(if snippet.is_empty() {
            format!("服务端返回 HTTP {}", code)
        } else {
            format!("HTTP {}: {}", code, snippet)
        }));
    }

    let is_sse = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|ct| ct.to_ascii_lowercase().contains("text/event-stream"))
        .unwrap_or(false);

    if is_sse {
        return read_sse_initialize_from_response(resp)
            .await
            .map_err(StreamableError::Terminal);
    }

    let text = resp
        .text()
        .await
        .map_err(|e| StreamableError::Terminal(format!("读取响应失败: {}", e)))?;
    let val: Value = serde_json::from_str(text.trim())
        .map_err(|_| StreamableError::Terminal("服务端未返回有效 JSON-RPC 响应".to_string()))?;
    match parse_initialize_response(&val) {
        Some(Ok(ok)) => Ok(ok),
        Some(Err(e)) => Err(StreamableError::Terminal(e)),
        None => Err(StreamableError::Terminal(
            "响应缺少有效的 MCP initialize 结果".to_string(),
        )),
    }
}

async fn try_legacy_sse(
    client: &reqwest::Client,
    url: &reqwest::Url,
    headers: &HeaderMap,
) -> Result<(Option<String>, Option<String>), String> {
    let mut req = client.get(url.clone()).header(ACCEPT, "text/event-stream");
    for (k, v) in headers {
        req = req.header(k, v);
    }
    let mut sse_resp = req.send().await.map_err(|e| format!("SSE 连接失败: {}", e))?;
    let status = sse_resp.status();
    let code = status.as_u16();
    if code == 401 || code == 403 {
        return Err(format!("鉴权失败 (HTTP {})，请检查请求头或授权状态", code));
    }
    if !status.is_success() {
        return Err(format!("SSE 端点返回 HTTP {}", code));
    }
    let ct = sse_resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !ct.contains("text/event-stream") {
        return Err("服务端未返回 text/event-stream 响应".to_string());
    }

    let mut sse = SseBuffer::default();
    let mut endpoint_url: Option<reqwest::Url> = None;
    let mut early_result: InitParseOutcome = None;

    while endpoint_url.is_none() {
        match sse_resp.chunk().await {
            Ok(Some(bytes)) => {
                for (ev, data) in sse.push_bytes(&bytes) {
                    if ev == "endpoint" {
                        let ep = data.trim();
                        if !ep.is_empty() {
                            endpoint_url = Some(
                                url.join(ep)
                                    .map_err(|e| format!("解析 SSE endpoint 地址失败: {}", e))?,
                            );
                        }
                    } else if let Ok(val) = serde_json::from_str::<Value>(data.trim()) {
                        if let Some(res) = parse_initialize_response(&val) {
                            early_result = Some(res);
                        }
                    }
                }
            }
            Ok(None) => return Err("SSE 连接在发送 endpoint 事件前已关闭".to_string()),
            Err(e) => return Err(format!("读取 SSE 事件失败: {}", e)),
        }
    }

    if let Some(res) = early_result {
        return res;
    }

    let post_url = endpoint_url.expect("endpoint_url verified non-none");
    let mut post_req = client
        .post(post_url)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json, text/event-stream")
        .json(&initialize_request_payload());
    for (k, v) in headers {
        post_req = post_req.header(k, v);
    }

    let post_resp = post_req
        .send()
        .await
        .map_err(|e| format!("发送初始化请求失败: {}", e))?;
    let post_status = post_resp.status();
    let post_code = post_status.as_u16();
    if post_code == 401 || post_code == 403 {
        return Err(format!(
            "鉴权失败 (HTTP {})，请检查请求头或授权状态",
            post_code
        ));
    }
    if !post_status.is_success() {
        return Err(format!("初始化请求返回 HTTP {}", post_code));
    }

    let post_ct = post_resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if post_ct.contains("text/event-stream") {
        return read_sse_initialize_from_response(post_resp).await;
    }

    let post_body = post_resp.text().await.unwrap_or_default();
    if let Ok(val) = serde_json::from_str::<Value>(post_body.trim()) {
        if let Some(res) = parse_initialize_response(&val) {
            return res;
        }
    }

    // Legacy SSE normally replies 202 Accepted to POST and pushes JSON-RPC over GET SSE stream.
    loop {
        match sse_resp.chunk().await {
            Ok(Some(bytes)) => {
                for (_ev, data) in sse.push_bytes(&bytes) {
                    if let Ok(val) = serde_json::from_str::<Value>(data.trim()) {
                        if let Some(res) = parse_initialize_response(&val) {
                            return res;
                        }
                    }
                }
            }
            Ok(None) => return Err("SSE 连接结束但未收到 MCP 初始化响应".to_string()),
            Err(e) => return Err(format!("读取 SSE 初始化响应失败: {}", e)),
        }
    }
}

async fn probe_remote(
    entry: &Value,
    transport: &str,
) -> Result<(Option<String>, Option<String>), String> {
    let raw_url = extract_http_url(transport);
    let url = reqwest::Url::parse(&raw_url).map_err(|e| format!("服务器 URL 无效: {}", e))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("仅支持 http:// 或 https:// 远程地址".to_string());
    }
    let headers = build_custom_headers(entry)?;
    let client = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败: {}", e))?;

    let lower_t = transport.trim().to_ascii_lowercase();
    let prefer_legacy_sse = lower_t.starts_with("sse ")
        || lower_t.starts_with("sse:")
        || url.path().trim_end_matches('/').ends_with("/sse");

    if prefer_legacy_sse {
        match try_legacy_sse(&client, &url, &headers).await {
            Ok(ok) => Ok(ok),
            Err(sse_err) => {
                if sse_err.starts_with("鉴权失败") {
                    return Err(sse_err);
                }
                match try_streamable_http(&client, &url, &headers).await {
                    Ok(ok) => Ok(ok),
                    Err(StreamableError::Auth(e)) => Err(e),
                    Err(_) => Err(sse_err),
                }
            }
        }
    } else {
        match try_streamable_http(&client, &url, &headers).await {
            Ok(ok) => Ok(ok),
            Err(StreamableError::Auth(e)) | Err(StreamableError::Terminal(e)) => Err(e),
            Err(StreamableError::FallbackEligible(http_err)) => {
                match try_legacy_sse(&client, &url, &headers).await {
                    Ok(ok) => Ok(ok),
                    Err(sse_err) if sse_err.starts_with("鉴权失败") => Err(sse_err),
                    Err(sse_err) => Err(format!("{} / {}", http_err, sse_err)),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[cfg(unix)]
    #[tokio::test]
    async fn stdio_probe_succeeds_with_initialize_and_skips_noise() {
        let entry = json!({
            "transport": "/bin/sh -c 'read line; echo \"startup log line\"; echo \"{\\\"jsonrpc\\\":\\\"2.0\\\",\\\"id\\\":1,\\\"result\\\":{\\\"protocolVersion\\\":\\\"2025-03-26\\\",\\\"capabilities\\\":{},\\\"serverInfo\\\":{\\\"name\\\":\\\"mock-stdio\\\",\\\"version\\\":\\\"1.2.3\\\"}}}\"'",
        });
        let res = probe_mcp_server_with_timeout(&entry, Duration::from_secs(5)).await;
        assert!(res.ok, "unexpected failure: {:?}", res);
        assert_eq!(res.server_name.as_deref(), Some("mock-stdio"));
        assert_eq!(res.server_version.as_deref(), Some("1.2.3"));
        assert!(res.message.contains("mock-stdio v1.2.3"));
    }

    #[tokio::test]
    async fn stdio_probe_reports_missing_executable_and_early_exit() {
        let missing = json!({
            "transport": "providerdock-definitely-missing-mcp-bin-xyz --stdio"
        });
        let r1 = probe_mcp_server_with_timeout(&missing, Duration::from_secs(3)).await;
        assert!(!r1.ok);
        assert!(r1.message.contains("未找到可执行文件"), "msg={}", r1.message);

        #[cfg(unix)]
        {
            let early = json!({
                "transport": "/bin/sh -c 'echo boom >&2; exit 2'"
            });
            let r2 = probe_mcp_server_with_timeout(&early, Duration::from_secs(3)).await;
            assert!(!r2.ok);
            assert!(
                r2.message.contains("boom") || r2.message.contains("退出"),
                "msg={}",
                r2.message
            );
        }
    }

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 2048];
        let header_end = loop {
            let n = stream.read(&mut tmp).await.unwrap_or(0);
            if n == 0 {
                return String::from_utf8_lossy(&buf).to_string();
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let header_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let content_len = header_str
            .lines()
            .find_map(|l| {
                let (k, v) = l.split_once(':')?;
                k.trim()
                    .eq_ignore_ascii_case("content-length")
                    .then(|| v.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        while buf.len() < header_end + content_len {
            let n = stream.read(&mut tmp).await.unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        String::from_utf8_lossy(&buf).to_string()
    }

    #[tokio::test]
    async fn remote_probe_streamable_http_json_and_auth_error() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let req = read_http_request(&mut sock).await;
                let has_auth = req
                    .lines()
                    .any(|l| l.to_ascii_lowercase().starts_with("authorization: bearer good"));
                if has_auth {
                    let body = json!({
                        "jsonrpc": "2.0",
                        "id": 1,
                        "result": {
                            "protocolVersion": "2025-03-26",
                            "serverInfo": { "name": "remote-http", "version": "2.0.0" }
                        }
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                } else {
                    let resp = "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            }
        });

        let ok_entry = json!({
            "transport": format!("http://{}/mcp", addr),
            "headers": { "Authorization": "Bearer good" }
        });
        let ok_res = probe_mcp_server_with_timeout(&ok_entry, Duration::from_secs(5)).await;
        assert!(ok_res.ok, "unexpected failure: {:?}", ok_res);
        assert_eq!(ok_res.server_name.as_deref(), Some("remote-http"));

        let bad_entry = json!({
            "transport": format!("http://{}/mcp", addr),
            "headers": { "Authorization": "Bearer wrong" }
        });
        let bad_res = probe_mcp_server_with_timeout(&bad_entry, Duration::from_secs(5)).await;
        srv.abort();
        assert!(!bad_res.ok);
        assert!(bad_res.message.contains("401"), "msg={}", bad_res.message);
    }

    #[tokio::test]
    async fn remote_probe_streamable_http_sse_stream_succeeds_without_waiting_eof() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let _req = read_http_request(&mut sock).await;
            let event_payload = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": {
                    "serverInfo": { "name": "stream-sse", "version": "0.9.1" }
                }
            })
            .to_string();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\nevent: message\ndata: {}\n\n",
                event_payload
            );
            let _ = sock.write_all(head.as_bytes()).await;
            let _ = sock.flush().await;
            // Deliberately keep socket open until test completes to verify incremental read.
            let _ = done_rx.await;
        });

        let entry = json!({ "transport": format!("http://{}/mcp", addr) });
        let res = probe_mcp_server_with_timeout(&entry, Duration::from_secs(3)).await;
        let _ = done_tx.send(());
        srv.abort();
        assert!(res.ok, "unexpected failure: {:?}", res);
        assert_eq!(res.server_name.as_deref(), Some("stream-sse"));
        assert_eq!(res.server_version.as_deref(), Some("0.9.1"));
    }

    #[tokio::test]
    async fn remote_probe_falls_back_to_legacy_sse_on_405() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();

        let srv = tokio::spawn(async move {
            // 1. Streamable POST -> 405
            let (mut s1, _) = listener.accept().await.unwrap();
            let req1 = read_http_request(&mut s1).await;
            assert!(req1.starts_with("POST "), "req1={}", req1);
            let _ = s1
                .write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            drop(s1);

            // 2. Legacy SSE GET -> keep open & send endpoint event
            let (mut s_sse, _) = listener.accept().await.unwrap();
            let req2 = read_http_request(&mut s_sse).await;
            assert!(req2.starts_with("GET "), "req2={}", req2);
            let _ = s_sse
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\nevent: endpoint\ndata: /messages?session=1\n\n",
                )
                .await;
            let _ = s_sse.flush().await;

            // 3. POST /messages?session=1 -> 202 Accepted, then emit JSON-RPC on s_sse
            let (mut s_post, _) = listener.accept().await.unwrap();
            let req3 = read_http_request(&mut s_post).await;
            assert!(req3.starts_with("POST /messages?session=1"), "req3={}", req3);
            let _ = s_post
                .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
            drop(s_post);

            let msg = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "result": { "serverInfo": { "name": "legacy-sse", "version": "3.1.0" } }
            })
            .to_string();
            let ev = format!("event: message\ndata: {}\n\n", msg);
            let _ = s_sse.write_all(ev.as_bytes()).await;
            let _ = s_sse.flush().await;
            let _ = stop_rx.await;
        });

        let entry = json!({ "transport": format!("http://{}/mcp", addr) });
        let res = probe_mcp_server_with_timeout(&entry, Duration::from_secs(5)).await;
        let _ = stop_tx.send(());
        srv.abort();
        assert!(res.ok, "unexpected failure: {:?}", res);
        assert_eq!(res.server_name.as_deref(), Some("legacy-sse"));
        assert_eq!(res.server_version.as_deref(), Some("3.1.0"));
    }
}
