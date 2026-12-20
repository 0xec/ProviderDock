//! Built-in zero-dependency stdio <-> remote HTTP/SSE MCP bridge.
//!
//! Invoked via `ProviderDock mcp-bridge ...` so Claude Desktop (which only
//! accepts `stdio` command entries in `claude_desktop_config.json`) can connect
//! to remote Streamable HTTP or Legacy SSE MCP servers without Node/Python.

mod context;
mod jsonrpc;
mod registry;
mod stdout;

#[cfg(test)]
mod tests;

use self::context::{BridgeContext, TransportState};
use self::jsonrpc::{
    extract_cancelled_request_id, jsonrpc_error, parse_jsonrpc_message, InboundMessage,
};
use self::registry::RequestRegistry;
use self::stdout::StdoutWriter;
use crate::agents::mcp_bridge_config::{
    resolve_bridge_runtime_config, BridgeRuntimeConfig, BridgeTransportMode,
};
use crate::ops::mcp_transport::{build_http_client, read_bounded_line, LineRead};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::sync::{watch, Mutex, RwLock};

const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(300);
const DEFAULT_MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// CLI entrypoint for `ProviderDock mcp-bridge ...`.
/// Must remain completely headless: never initializes Tauri, GUI, or SQLite.
pub fn run_cli(args: Vec<String>) -> i32 {
    let config = match resolve_bridge_runtime_config(&args, |k| std::env::var(k).ok()) {
        Ok(cfg) => cfg,
        Err(e) => {
            eprintln!("[mcp-bridge] 参数配置错误: {}", e);
            return 2;
        }
    };

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("[mcp-bridge] 创建异步运行时失败: {}", e);
            return 1;
        }
    };

    match rt.block_on(run_bridge_with_io(
        config,
        tokio::io::stdin(),
        tokio::io::stdout(),
    )) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("[mcp-bridge] 运行异常退出: {}", e);
            1
        }
    }
}

pub(crate) async fn run_bridge_with_io<R, W>(
    config: BridgeRuntimeConfig,
    stdin: R,
    stdout: W,
) -> Result<(), String>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    run_bridge_with_io_and_limits(
        config,
        stdin,
        stdout,
        DEFAULT_REQUEST_TIMEOUT,
        DEFAULT_MAX_FRAME_BYTES,
    )
    .await
}

pub(crate) async fn run_bridge_with_io_and_limits<R, W>(
    config: BridgeRuntimeConfig,
    stdin: R,
    stdout: W,
    request_timeout: Duration,
    max_frame_bytes: usize,
) -> Result<(), String>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let client = build_http_client(&config.url)?;
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let stdout = Arc::new(StdoutWriter::new(stdout, shutdown_tx.clone()));
    let registry = Arc::new(RequestRegistry::default());

    let initial_state = match config.mode {
        BridgeTransportMode::Auto => TransportState::Undecided,
        BridgeTransportMode::Http => TransportState::StreamableHttp {
            session_id: None,
            protocol_version: None,
        },
        BridgeTransportMode::Sse => TransportState::LegacySsePending,
    };

    let ctx = Arc::new(BridgeContext {
        client,
        config,
        request_timeout,
        stdout: stdout.clone(),
        registry: registry.clone(),
        state: RwLock::new(initial_state),
        init_gate: Mutex::new(()),
        shutdown_tx: shutdown_tx.clone(),
        background_aborts: Mutex::new(Vec::new()),
    });

    let mut reader = BufReader::new(stdin);
    let mut run_error: Option<String> = None;

    loop {
        if *shutdown_rx.borrow() {
            run_error = stdout.take_error().await;
            break;
        }

        let read_res = tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    run_error = stdout.take_error().await;
                    break;
                }
                continue;
            }
            res = read_bounded_line(&mut reader, max_frame_bytes) => res,
        };

        match read_res {
            Ok(LineRead::Eof) => {
                break;
            }
            Ok(LineRead::TooLarge) => {
                let err_val = jsonrpc_error(
                    Value::Null,
                    -32700,
                    format!("请求帧大小超过上限（{} 字节）", max_frame_bytes),
                );
                if let Err(e) = stdout.write_json(&err_val).await {
                    run_error = Some(e);
                    break;
                }
            }
            Ok(LineRead::Line(raw_bytes)) => {
                let Ok(text) = std::str::from_utf8(&raw_bytes) else {
                    let err_val = jsonrpc_error(Value::Null, -32700, "请求不是有效 UTF-8");
                    if let Err(e) = stdout.write_json(&err_val).await {
                        run_error = Some(e);
                        break;
                    }
                    continue;
                };
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let parsed = match parse_jsonrpc_message(trimmed) {
                    Ok(msg) => msg,
                    Err(err_val) => {
                        if let Err(e) = stdout.write_json(&err_val).await {
                            run_error = Some(e);
                            break;
                        }
                        continue;
                    }
                };

                if let InboundMessage::Notification {
                    ref method,
                    ref raw,
                } = parsed
                {
                    if method == "notifications/cancelled" {
                        if let Some(cancel_key) = extract_cancelled_request_id(raw) {
                            registry.cancel_request(&cancel_key).await;
                        }
                    }
                }

                let ctx_task = ctx.clone();
                let reg_key = match &parsed {
                    InboundMessage::Request {
                        id_key, id_value, ..
                    } => Some((id_key.clone(), id_value.clone())),
                    _ => None,
                };
                let entry_handle = if let Some((ref id_key, ref id_value)) = reg_key {
                    Some(
                        registry
                            .register(id_key.clone(), id_value.clone(), parsed.is_initialize())
                            .await,
                    )
                } else {
                    None
                };

                let join_handle = tokio::spawn(async move {
                    ctx_task.handle_message(parsed, entry_handle).await;
                });

                if let Some((id_key, _)) = reg_key {
                    registry
                        .attach_abort(&id_key, join_handle.abort_handle())
                        .await;
                }
            }
            Err(e) => {
                run_error = Some(format!("读取 stdin 失败: {}", e));
                break;
            }
        }
    }

    let _ = shutdown_tx.send(true);
    registry.abort_all().await;
    ctx.abort_background_tasks().await;

    match run_error {
        Some(e) => Err(e),
        None => match stdout.take_error().await {
            Some(e) => Err(e),
            None => Ok(()),
        },
    }
}
