//! Thread-safe newline-delimited JSON writer for the bridge stdout pipe.

use serde_json::Value;
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::sync::{watch, Mutex};

pub(super) struct StdoutWriter<W> {
    writer: Mutex<W>,
    shutdown_tx: watch::Sender<bool>,
    last_error: Mutex<Option<String>>,
}

impl<W: AsyncWrite + Unpin> StdoutWriter<W> {
    pub(super) fn new(writer: W, shutdown_tx: watch::Sender<bool>) -> Self {
        Self {
            writer: Mutex::new(writer),
            shutdown_tx,
            last_error: Mutex::new(None),
        }
    }

    pub(super) async fn write_json(&self, val: &Value) -> Result<(), String> {
        let mut line =
            serde_json::to_string(val).map_err(|e| format!("序列化 JSON-RPC 输出失败: {}", e))?;
        line.push('\n');

        let mut guard = self.writer.lock().await;
        if let Err(e) = guard.write_all(line.as_bytes()).await {
            let msg = format!("写入 stdout 失败: {}", e);
            *self.last_error.lock().await = Some(msg.clone());
            let _ = self.shutdown_tx.send(true);
            return Err(msg);
        }
        if let Err(e) = guard.flush().await {
            let msg = format!("刷新 stdout 失败: {}", e);
            *self.last_error.lock().await = Some(msg.clone());
            let _ = self.shutdown_tx.send(true);
            return Err(msg);
        }
        Ok(())
    }

    pub(super) async fn take_error(&self) -> Option<String> {
        self.last_error.lock().await.clone()
    }
}
