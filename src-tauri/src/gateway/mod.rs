pub mod http;
pub mod pipeline;
pub mod router;

use crate::modelsdev::ModelsDev;
use crate::state::AppState;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Arc;

pub struct Gateway {
    pub running: AtomicBool,
    pub port: AtomicU16,
    pub http_client: reqwest::Client,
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
        })
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    pub fn start(self: &Arc<Self>, port: u16, app: AppState, models_dev: Arc<ModelsDev>) -> bool {
        if self.is_running() {
            return true;
        }
        self.running.store(true, Ordering::SeqCst);
        self.port.store(port, Ordering::SeqCst);
        crate::logger::info(
            "aisub.gateway",
            &format!("Gateway starting on 127.0.0.1:{}", port),
        );
        let gw = self.clone();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("gateway runtime");
            rt.block_on(async move {
                run_server(port, gw, app, models_dev).await;
            });
        });
        true
    }

    pub fn stop(&self) {
        if !self.is_running() {
            return;
        }
        self.running.store(false, Ordering::SeqCst);
        crate::logger::info("aisub.gateway", "Gateway stopping");
    }
}

async fn run_server(port: u16, gw: Arc<Gateway>, app: AppState, models_dev: Arc<ModelsDev>) {
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        Err(e) => {
            crate::logger::warn(
                "aisub.gateway",
                &format!("Gateway failed to listen on {}: {}", port, e),
            );
            gw.running.store(false, Ordering::SeqCst);
            return;
        }
    };

    loop {
        if !gw.is_running() {
            break;
        }
        let accept =
            tokio::time::timeout(std::time::Duration::from_millis(400), listener.accept()).await;
        let (mut socket, _addr) = match accept {
            Ok(Ok(v)) => v,
            _ => continue,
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
