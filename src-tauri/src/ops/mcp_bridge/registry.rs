//! In-flight JSON-RPC request tracking, cancellation, and abort handles.

use super::jsonrpc::{jsonrpc_error, RequestIdKey};
use super::stdout::StdoutWriter;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::io::AsyncWrite;
use tokio::sync::{oneshot, Mutex};
use tokio::task::AbortHandle;

pub(super) struct RequestEntry {
    pub(super) id_value: Value,
    pub(super) is_initialize: bool,
    cancelled: Arc<AtomicBool>,
    responded: Arc<AtomicBool>,
    abort_handle: Mutex<Option<AbortHandle>>,
    done_tx: Mutex<Option<oneshot::Sender<()>>>,
}

#[derive(Clone)]
pub(super) struct RegisteredRequest {
    pub(super) id_value: Value,
    pub(super) cancelled: Arc<AtomicBool>,
    pub(super) responded: Arc<AtomicBool>,
    pub(super) done_rx: Arc<Mutex<Option<oneshot::Receiver<()>>>>,
}

impl RegisteredRequest {
    pub(super) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    pub(super) fn try_claim(&self) -> bool {
        !self.is_cancelled()
            && self
                .responded
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
    }
}

#[derive(Default)]
pub(super) struct RequestRegistry {
    pending: Mutex<HashMap<RequestIdKey, Arc<RequestEntry>>>,
}

impl RequestRegistry {
    pub(super) async fn register(
        &self,
        key: RequestIdKey,
        id_value: Value,
        is_initialize: bool,
    ) -> RegisteredRequest {
        let cancelled = Arc::new(AtomicBool::new(false));
        let responded = Arc::new(AtomicBool::new(false));
        let (done_tx, done_rx) = oneshot::channel();
        let entry = Arc::new(RequestEntry {
            id_value: id_value.clone(),
            is_initialize,
            cancelled: cancelled.clone(),
            responded: responded.clone(),
            abort_handle: Mutex::new(None),
            done_tx: Mutex::new(Some(done_tx)),
        });
        let prev = {
            let mut guard = self.pending.lock().await;
            guard.insert(key, entry)
        };
        if let Some(prev) = prev {
            prev.cancelled.store(true, Ordering::Release);
            if let Some(abort) = prev.abort_handle.lock().await.take() {
                abort.abort();
            }
            if let Some(tx) = prev.done_tx.lock().await.take() {
                let _ = tx.send(());
            }
        }
        RegisteredRequest {
            id_value,
            cancelled,
            responded,
            done_rx: Arc::new(Mutex::new(Some(done_rx))),
        }
    }

    pub(super) async fn attach_abort(&self, key: &RequestIdKey, handle: AbortHandle) {
        let entry = {
            let guard = self.pending.lock().await;
            guard.get(key).cloned()
        };
        if let Some(entry) = entry {
            if entry.cancelled.load(Ordering::Acquire) {
                handle.abort();
            } else {
                *entry.abort_handle.lock().await = Some(handle);
                if entry.cancelled.load(Ordering::Acquire) {
                    if let Some(abort) = entry.abort_handle.lock().await.take() {
                        abort.abort();
                    }
                }
            }
        }
    }

    pub(super) async fn cancel_request(&self, key: &RequestIdKey) {
        let removed = {
            let mut guard = self.pending.lock().await;
            guard.remove(key)
        };
        if let Some(entry) = removed {
            entry.cancelled.store(true, Ordering::Release);
            if let Some(abort) = entry.abort_handle.lock().await.take() {
                abort.abort();
            }
            if let Some(tx) = entry.done_tx.lock().await.take() {
                let _ = tx.send(());
            }
        }
    }

    pub(super) async fn remove_if_matching(&self, key: &RequestIdKey, cancelled_flag: &Arc<AtomicBool>) {
        let mut guard = self.pending.lock().await;
        if guard
            .get(key)
            .is_some_and(|e| Arc::ptr_eq(&e.cancelled, cancelled_flag))
        {
            guard.remove(key);
        }
    }

    pub(super) async fn try_claim_by_id(&self, key: &RequestIdKey) -> Option<(bool, Arc<RequestEntry>)> {
        let entry = {
            let guard = self.pending.lock().await;
            guard.get(key).cloned()
        }?;
        if entry.cancelled.load(Ordering::Acquire) {
            return None;
        }
        if entry
            .responded
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return Some((entry.is_initialize, entry));
        }
        None
    }

    pub(super) async fn notify_done(&self, entry: &RequestEntry) {
        if let Some(tx) = entry.done_tx.lock().await.take() {
            let _ = tx.send(());
        }
    }

    pub(super) async fn fail_all_pending<W: AsyncWrite + Unpin>(
        &self,
        stdout: &StdoutWriter<W>,
        message: &str,
    ) {
        let entries: Vec<(RequestIdKey, Arc<RequestEntry>)> = {
            let mut guard = self.pending.lock().await;
            guard.drain().collect()
        };
        for (_key, entry) in entries {
            if entry.cancelled.load(Ordering::Acquire) {
                continue;
            }
            if entry
                .responded
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let err_val = jsonrpc_error(entry.id_value.clone(), -32000, message);
                let _ = stdout.write_json(&err_val).await;
            }
            if let Some(tx) = entry.done_tx.lock().await.take() {
                let _ = tx.send(());
            }
        }
    }

    pub(super) async fn abort_all(&self) {
        let entries: Vec<Arc<RequestEntry>> = {
            let mut guard = self.pending.lock().await;
            guard.drain().map(|(_, v)| v).collect()
        };
        for entry in entries {
            entry.cancelled.store(true, Ordering::Release);
            if let Some(abort) = entry.abort_handle.lock().await.take() {
                abort.abort();
            }
            if let Some(tx) = entry.done_tx.lock().await.take() {
                let _ = tx.send(());
            }
        }
    }
}
