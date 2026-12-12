pub mod background_probe;
pub mod http;
pub mod pipeline;
pub mod remote_image;
pub mod router;
pub mod session_lock;

use crate::modelsdev::ModelsDev;
use crate::state::AppState;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};

struct RunningServer {
    shutdown: tokio::sync::watch::Sender<bool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

pub struct Gateway {
    pub running: AtomicBool,
    pub port: AtomicU16,
    pub http_client: reqwest::Client,
    server: Mutex<Option<RunningServer>>,
}

impl Gateway {
    pub fn new() -> Arc<Self> {
        let http_client = reqwest::Client::builder()
            .pool_max_idle_per_host(16)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Arc::new(Self {
            running: AtomicBool::new(false),
            port: AtomicU16::new(0),
            http_client,
            server: Mutex::new(None),
        })
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn start(self: &Arc<Self>, port: u16, app: AppState, models_dev: Arc<ModelsDev>) -> bool {
        let mut slot = match self.server.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        if slot.is_some() && self.is_running() {
            return true;
        }
        // Clean up any stale finished handle before starting a new instance.
        if let Some(mut old) = slot.take() {
            let _ = old.shutdown.send(true);
            if let Some(h) = old.handle.take() {
                let _ = h.join();
            }
        }

        let (tx, rx) = tokio::sync::watch::channel(false);
        self.running.store(true, Ordering::SeqCst);
        self.port.store(port, Ordering::SeqCst);
        crate::logger::info(
            "providerdock.gateway",
            &format!("Gateway starting on 127.0.0.1:{}", port),
        );
        let gw = self.clone();
        let handle = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("gateway runtime");
            rt.block_on(async move {
                run_server(port, gw, app, models_dev, rx).await;
            });
        });
        *slot = Some(RunningServer {
            shutdown: tx,
            handle: Some(handle),
        });
        true
    }

    pub fn stop(&self) {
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
) {
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        Err(e) => {
            crate::logger::warn(
                "providerdock.gateway",
                &format!("Gateway failed to listen on {}: {}", port, e),
            );
            gw.running.store(false, Ordering::SeqCst);
            return;
        }
    };

    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        let accept = tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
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
        let app = app.clone();
        let md = models_dev.clone();
        let client = gw.http_client.clone();
        tokio::spawn(async move {
            if let Some(req) = http::read_http_request(&mut socket).await {
                pipeline::handle_request(socket, req, app, md, client).await;
            }
        });
    }
}
