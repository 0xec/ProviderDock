pub mod background_probe;
pub mod http;
pub mod pipeline;
pub mod remote_image;
pub mod router;

use crate::modelsdev::ModelsDev;
use crate::state::AppState;
use rand::RngCore;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_CONCURRENT_CONNECTIONS: usize = 256;
static GATEWAY_TOKEN_CACHE: Mutex<Option<(String, bool)>> = Mutex::new(None);

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Load or atomically create `~/.providerdock/.gateway.token` (`0o600` on Unix).
/// Returns `(token, was_newly_created)`.
pub fn ensure_gateway_auth_token() -> (String, bool) {
    let Ok(mut guard) = GATEWAY_TOKEN_CACHE.lock() else {
        return (String::new(), false);
    };
    if let Some(ref cached) = *guard {
        if cached.0.len() >= 32 {
            return (cached.0.clone(), false);
        }
    }
    let dir = crate::paths::app_dir();
    let _ = crate::util::ensure_private_dir(&dir);
    let token_path = dir.join(".gateway.token");

    if let Ok(raw) = std::fs::read_to_string(&token_path) {
        let tok = raw.trim().to_string();
        if tok.len() >= 32 {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o600));
            }
            *guard = Some((tok.clone(), false));
            return (tok, false);
        }
    }

    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let generated = hex_encode(&bytes);

    // Write atomically so a crash/disk-full never leaves a 0-byte or truncated token file.
    let write_res = crate::util::write_atomic_private(&token_path, generated.as_bytes());
    let (token, created) = match write_res {
        Ok(()) => (generated, true),
        Err(_) => {
            // Best-effort re-read only if valid (>= 32 bytes); otherwise fail closed with generated token.
            let existing = std::fs::read_to_string(&token_path)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|t| t.len() >= 32);
            match existing {
                Some(tok) => (tok, false),
                None => (generated, true),
            }
        }
    };
    *guard = Some((token.clone(), created));
    (token, created)
}

/// Token embedded into generated agent configs for authenticating to the local gateway.
pub fn agent_gateway_token() -> String {
    #[cfg(test)]
    {
        "local-gateway-token".to_string()
    }
    #[cfg(not(test))]
    {
        ensure_gateway_auth_token().0
    }
}

/// Constant-time byte equality check for bearer token verification.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

struct RunningServer {
    shutdown: tokio::sync::watch::Sender<bool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

pub struct Gateway {
    pub running: AtomicBool,
    pub port: AtomicU16,
    pub http_client: reqwest::Client,
    expected_auth_token: Mutex<Option<String>>,
    lifecycle: Mutex<()>,
    server: Mutex<Option<RunningServer>>,
}

impl Gateway {
    pub fn new() -> Arc<Self> {
        let http_client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(300))
            .redirect(reqwest::redirect::Policy::none())
            .pool_max_idle_per_host(16)
            .build()
            .unwrap_or_else(|_| {
                reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .unwrap_or_default()
            });
        #[cfg(test)]
        let initial_token = None;
        #[cfg(not(test))]
        let initial_token = Some(ensure_gateway_auth_token().0);
        Arc::new(Self {
            running: AtomicBool::new(false),
            port: AtomicU16::new(0),
            http_client,
            expected_auth_token: Mutex::new(initial_token),
            lifecycle: Mutex::new(()),
            server: Mutex::new(None),
        })
    }

    pub fn expected_auth_token(&self) -> Option<String> {
        self.expected_auth_token.lock().ok().and_then(|g| g.clone())
    }

    #[cfg(test)]
    pub fn set_expected_auth_token(&self, token: Option<String>) {
        if let Ok(mut g) = self.expected_auth_token.lock() {
            *g = token;
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn start(self: &Arc<Self>, port: u16, app: AppState, models_dev: Arc<ModelsDev>) -> bool {
        let _lifecycle = match self.lifecycle.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        let stale = {
            let mut slot = match self.server.lock() {
                Ok(g) => g,
                Err(_) => return false,
            };
            if slot.is_some() && self.is_running() {
                return true;
            }
            slot.take()
        };
        // Join any stale thread outside `self.server` mutex.
        if let Some(mut old) = stale {
            let _ = old.shutdown.send(true);
            if let Some(h) = old.handle.take() {
                let _ = h.join();
            }
        }

        let (tx, rx) = tokio::sync::watch::channel(false);
        let (bind_tx, bind_rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
        self.port.store(port, Ordering::SeqCst);
        crate::logger::info(
            "providerdock.gateway",
            &format!("Gateway starting on 127.0.0.1:{}", port),
        );
        let gw = self.clone();
        let spawn_res = std::thread::Builder::new()
            .name("providerdock-gateway".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        let _ = bind_tx.send(Err(format!("failed to build runtime: {e}")));
                        gw.running.store(false, Ordering::SeqCst);
                        return;
                    }
                };
                rt.block_on(async move {
                    run_server(port, gw, app, models_dev, rx, bind_tx).await;
                });
            });

        let handle = match spawn_res {
            Ok(h) => h,
            Err(e) => {
                crate::logger::warn(
                    "providerdock.gateway",
                    &format!("Gateway failed to spawn thread: {e}"),
                );
                self.running.store(false, Ordering::SeqCst);
                return false;
            }
        };

        match bind_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(())) => {
                self.running.store(true, Ordering::SeqCst);
                if let Ok(mut slot) = self.server.lock() {
                    *slot = Some(RunningServer {
                        shutdown: tx,
                        handle: Some(handle),
                    });
                }
                true
            }
            Ok(Err(e)) => {
                crate::logger::warn("providerdock.gateway", &e);
                self.running.store(false, Ordering::SeqCst);
                let _ = handle.join();
                false
            }
            Err(_) => {
                crate::logger::warn("providerdock.gateway", "Gateway bind timed out");
                let _ = tx.send(true);
                self.running.store(false, Ordering::SeqCst);
                let _ = handle.join();
                false
            }
        }
    }

    pub fn stop(&self) {
        let _lifecycle = self.lifecycle.lock().ok();
        let old = self.server.lock().ok().and_then(|mut s| s.take());
        self.running.store(false, Ordering::SeqCst);
        if let Some(mut srv) = old {
            crate::logger::info("providerdock.gateway", "Gateway stopping");
            let _ = srv.shutdown.send(true);
            if let Some(handle) = srv.handle.take() {
                let _ = handle.join();
            }
        }
    }
}

async fn run_server(
    port: u16,
    gw: Arc<Gateway>,
    app: AppState,
    models_dev: Arc<ModelsDev>,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
    bind_tx: std::sync::mpsc::SyncSender<Result<(), String>>,
) {
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => {
            let _ = bind_tx.send(Ok(()));
            l
        }
        Err(e) => {
            let _ = bind_tx.send(Err(format!("Gateway failed to listen on {}: {}", port, e)));
            gw.running.store(false, Ordering::SeqCst);
            return;
        }
    };

    let sem = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_CONNECTIONS));

    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        let accept = tokio::select! {
            res = shutdown_rx.changed() => {
                if res.is_err() || *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            res = listener.accept() => res,
        };
        let (mut socket, _addr) = match accept {
            Ok(v) => v,
            Err(_) => continue,
        };
        let Ok(permit) = sem.clone().try_acquire_owned() else {
            continue;
        };
        let app = app.clone();
        let md = models_dev.clone();
        let client = gw.http_client.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let Some(head) = http::read_head(&mut socket).await else {
                return;
            };
            // Reject/answer from headers alone before reading the (up to 64 MiB) body.
            match pipeline::preflight(&head, &app) {
                pipeline::Preflight::Continue => {}
                pipeline::Preflight::Respond { status, body } => {
                    http::write_simple(&mut socket, status, body.as_bytes(), "application/json")
                        .await;
                    return;
                }
            }
            let Some(body) = http::read_body(&mut socket, &head).await else {
                return;
            };
            pipeline::handle_request(socket, head.into_request(body), app, md, client).await;
        });
    }
}
