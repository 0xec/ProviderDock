//! Active MCP server health/availability probing via MCP JSON-RPC 2.0 `initialize` handshake.
//! Supports local `stdio` commands (NDJSON and `Content-Length` framing) and remote
//! Streamable HTTP / legacy SSE transports.

mod jsonrpc;
mod remote;
mod stdio;
mod util;

#[cfg(test)]
mod tests;

use self::remote::probe_remote;
pub(crate) use self::remote::SseBuffer;
use self::stdio::probe_stdio;
pub(crate) use self::util::compact_snippet;
use crate::agents::config_io::{is_remote_mcp_transport, str_field};
use serde::Serialize;
use serde_json::Value;
use std::time::{Duration, Instant};

const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(15);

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
