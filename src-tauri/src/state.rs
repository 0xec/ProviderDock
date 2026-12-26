use crate::gateway::Gateway;
use crate::model::*;
use crate::modelsdev::ModelsDev;
use crate::providers::{self, Provider};
use crate::storage::Db;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use tauri::Emitter;
use tokio::sync::{Mutex as AsyncMutex, Notify};

pub struct CloudSyncRuntime {
    pub op_lock: AsyncMutex<()>,
    pub config_changed: Notify,
    pub auto_upload_notify: Notify,
    pub applying_remote: AtomicBool,
    pub syncing: AtomicBool,
}

impl Default for CloudSyncRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl CloudSyncRuntime {
    pub fn new() -> Self {
        Self {
            op_lock: AsyncMutex::new(()),
            config_changed: Notify::new(),
            auto_upload_notify: Notify::new(),
            applying_remote: AtomicBool::new(false),
            syncing: AtomicBool::new(false),
        }
    }

    pub fn notify_dirty(&self) {
        if !self.applying_remote.load(Ordering::SeqCst) {
            self.auto_upload_notify.notify_one();
        }
    }

    pub fn notify_config_changed(&self) {
        self.config_changed.notify_one();
    }

    pub fn is_syncing(&self) -> bool {
        self.syncing.load(Ordering::SeqCst)
    }
}

type SubscriptionsUpdatedHook = Arc<dyn Fn(&AppInner) + Send + Sync>;

struct RouterState {
    pub subs: Vec<SubscriptionAccount>,
    pub plans: Vec<AgentConfigPlan>,
}

pub struct AppInner {
    pub db: Mutex<Db>,
    pub gateway: Arc<Gateway>,
    pub models_dev: Arc<ModelsDev>,
    router: RwLock<RouterState>,
    pub fetched_models: Mutex<HashMap<String, Vec<ModelSpec>>>,
    pub app_handle: OnceLock<tauri::AppHandle>,
    pub cloud_sync: Arc<CloudSyncRuntime>,
    pub token_speed: crate::token_speed::TokenSpeedTracker,
    available_update: Mutex<Option<UpdateInfo>>,
    on_subscriptions_updated: OnceLock<SubscriptionsUpdatedHook>,
    runtime_system_locale: RwLock<Option<crate::i18n::Locale>>,
}

pub type AppState = Arc<AppInner>;

impl AppInner {
    pub fn new() -> AppState {
        let db = Db::open().expect("failed to open database");
        Self::from_db(db)
    }

    fn from_db(db: Db) -> AppState {
        let subs = db.load_subscriptions().unwrap_or_default();
        let mut plans = db.load_agent_plans().unwrap_or_default();

        // Ensure every registered Agent has a plan row (even when upgrading an existing DB).
        for ag in crate::agents::registry().all() {
            let ag_id = ag.id();
            if !plans.iter().any(|p| p.agent_id == ag_id) {
                let plan = AgentConfigPlan {
                    agent_id: ag_id.to_string(),
                    enabled: false,
                    route_mode: "proxy".into(),
                    gateway_port: 18080,
                    bindings: vec![],
                    default_binding: AgentBinding::default(),
                    lock_auxiliary_model: false,
                    env: Default::default(),
                    thinking_fallback_direction: Default::default(),
                };
                let _ = db.save_agent_plan(&plan);
                plans.push(plan);
            }
        }

        let configured_api_key = {
            let raw = db.get_setting("gatewayApiKey", "");
            let trimmed = raw.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        };
        let configured_allow_lan = db.get_setting("gatewayAllowLan", "false") == "true";
        let db = Mutex::new(db);
        let models_dev = Arc::new(ModelsDev::new());
        let gateway = Gateway::new();
        gateway.set_expected_auth_token(configured_api_key.clone());
        gateway.set_allow_lan(configured_allow_lan);
        crate::gateway_auth::set_active_gateway_token(configured_api_key);
        Arc::new(Self {
            db,
            gateway,
            models_dev,
            router: RwLock::new(RouterState { subs, plans }),
            fetched_models: Mutex::new(HashMap::new()),
            app_handle: OnceLock::new(),
            cloud_sync: Arc::new(CloudSyncRuntime::new()),
            token_speed: crate::token_speed::TokenSpeedTracker::new(),
            available_update: Mutex::new(None),
            on_subscriptions_updated: OnceLock::new(),
            runtime_system_locale: RwLock::new(None),
        })
    }

    /// 测试用：打开指定文件库并走与正式启动相同的方案装载，用来模拟进程重启后的读回。
    #[cfg(test)]
    pub fn new_at_path(path: &std::path::Path) -> AppState {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = rusqlite::Connection::open(path).expect("failed to open test database");
        let db = Db::init_from_connection(conn).expect("failed to init test database");
        Self::from_db(db)
    }

    #[cfg(test)]
    pub fn new_in_memory(subs: Vec<SubscriptionAccount>, plans: Vec<AgentConfigPlan>) -> AppState {
        let db = Mutex::new(Db::open_in_memory().expect("in-memory db"));
        let models_dev = Arc::new(ModelsDev::new());
        let gateway = Gateway::new();
        Arc::new(Self {
            db,
            gateway,
            models_dev,
            router: RwLock::new(RouterState { subs, plans }),
            fetched_models: Mutex::new(HashMap::new()),
            app_handle: OnceLock::new(),
            cloud_sync: Arc::new(CloudSyncRuntime::new()),
            token_speed: crate::token_speed::TokenSpeedTracker::new(),
            available_update: Mutex::new(None),
            on_subscriptions_updated: OnceLock::new(),
            runtime_system_locale: RwLock::new(None),
        })
    }

    pub fn set_available_update(&self, info: Option<UpdateInfo>) {
        if let Ok(mut g) = self.available_update.lock() {
            *g = info;
        }
    }

    pub fn available_update(&self) -> Option<UpdateInfo> {
        self.available_update.lock().ok().and_then(|g| g.clone())
    }

    pub fn set_on_subscriptions_updated(
        &self,
        hook: impl Fn(&AppInner) + Send + Sync + 'static,
    ) {
        let _ = self.on_subscriptions_updated.set(Arc::new(hook));
    }

    pub fn set_app_handle(&self, handle: tauri::AppHandle) {
        let _ = self.app_handle.set(handle);
    }

    pub fn subs(&self) -> Vec<SubscriptionAccount> {
        self.router
            .read()
            .map(|r| r.subs.clone())
            .unwrap_or_default()
    }

    pub fn plans(&self) -> Vec<AgentConfigPlan> {
        self.router
            .read()
            .map(|r| r.plans.clone())
            .unwrap_or_default()
    }

    /// Consistent read of both routing collections under one lock.
    pub fn routing_snapshot(&self) -> (Vec<SubscriptionAccount>, Vec<AgentConfigPlan>) {
        self.router
            .read()
            .map(|r| (r.subs.clone(), r.plans.clone()))
            .unwrap_or_default()
    }

    /// Single mutation seam for routing state. Lock policy lives here; callers
    /// never reach into `router` directly. Returns `None` when the lock is poisoned.
    pub fn with_routing_mut<R>(
        &self,
        f: impl FnOnce(&mut Vec<SubscriptionAccount>, &mut Vec<AgentConfigPlan>) -> R,
    ) -> Option<R> {
        self.router.write().ok().map(|mut r| {
            let RouterState { subs, plans } = &mut *r;
            f(subs, plans)
        })
    }

    /// Mutate one subscription in place. Callers persist the returned record.
    pub fn edit_sub<R>(
        &self,
        id: &str,
        f: impl FnOnce(&mut SubscriptionAccount) -> R,
    ) -> Option<R> {
        self.with_routing_mut(|subs, _| {
            let sub = subs.iter_mut().find(|s| s.id == id)?;
            Some(f(sub))
        })
        .flatten()
    }

    pub fn find_sub(&self, id: &str) -> Option<SubscriptionAccount> {
        self.router
            .read()
            .ok()
            .and_then(|r| r.subs.iter().find(|s| s.id == id).cloned())
    }

    pub fn find_plan(&self, agent_id: &str) -> Option<AgentConfigPlan> {
        self.router
            .read()
            .ok()
            .and_then(|r| r.plans.iter().find(|p| p.agent_id == agent_id).cloned())
    }

    pub fn emit_usage_updated(&self, payload: Value) {
        if let Some(handle) = self.app_handle.get() {
            let _ = handle.emit("usage-updated", &payload);
        }
    }

    pub fn emit_subscriptions_updated(&self) {
        if let Some(handle) = self.app_handle.get() {
            let _ = handle.emit("subscriptions-updated", &json!({}));
        }
        if let Some(cb) = self.on_subscriptions_updated.get() {
            cb(self);
        }
    }

    pub fn set_runtime_system_locale(&self, locale: crate::i18n::Locale) {
        if let Ok(mut g) = self.runtime_system_locale.write() {
            *g = Some(locale);
        }
    }

    pub fn runtime_system_locale(&self) -> Option<crate::i18n::Locale> {
        self.runtime_system_locale.read().ok().and_then(|g| *g)
    }

    pub fn emit_theme_changed(&self) {
        if let Some(handle) = self.app_handle.get() {
            let _ = handle.emit("theme-changed", &json!({}));
        }
    }

    pub fn emit_language_changed(&self) {
        if let Some(handle) = self.app_handle.get() {
            let _ = handle.emit("language-changed", &json!({}));
        }
    }

    pub fn emit_cloud_sync_updated(&self) {
        if let Some(handle) = self.app_handle.get() {
            let _ = handle.emit("cloud-sync-updated", &json!({}));
        }
    }

    pub fn notify_sync_dirty(&self) {
        self.cloud_sync.notify_dirty();
    }

    /// 从数据库重新加载订阅与 Agent 方案到内存路由状态。
    pub fn reload_from_db(&self) {
        let (subs, mut plans) = match self.db.lock() {
            Ok(db) => (
                db.load_subscriptions().unwrap_or_default(),
                db.load_agent_plans().unwrap_or_default(),
            ),
            Err(_) => return,
        };
        for ag in crate::agents::registry().all() {
            let ag_id = ag.id();
            if !plans.iter().any(|p| p.agent_id == ag_id) {
                plans.push(AgentConfigPlan {
                    agent_id: ag_id.to_string(),
                    enabled: false,
                    route_mode: "proxy".into(),
                    gateway_port: 18080,
                    bindings: vec![],
                    default_binding: AgentBinding::default(),
                    lock_auxiliary_model: false,
                    env: Default::default(),
                    thinking_fallback_direction: Default::default(),
                });
            }
        }
        if let Ok(mut r) = self.router.write() {
            r.subs = subs;
            r.plans = plans;
        }
    }

    pub fn record_usage(&self, mut entry: Value) {
        let inserted_id = if let Ok(db) = self.db.lock() {
            db.insert_usage_log(&entry).ok()
        } else {
            None
        };
        // The live event only carries summary fields; request/response bodies stay
        // in SQLite and are fetched on demand, never broadcast to the webview.
        if let Some(obj) = entry.as_object_mut() {
            if let Some(id) = inserted_id {
                obj.insert("id".to_string(), json!(id));
            }
            obj.insert("requestBody".to_string(), json!(""));
            obj.insert("errorBody".to_string(), json!(""));
        }
        self.emit_usage_updated(entry);
    }

    pub fn provider_for(&self, provider_id: &str) -> Option<Arc<dyn Provider>> {
        providers::registry().get(provider_id)
    }

    pub fn icon_svg(&self, name: &str) -> Option<String> {
        let file = providers::registry()
            .icon_file_for(name)
            .or_else(|| crate::agents::registry().icon_file_for(name))?;
        crate::icons::load_icon(file)
    }
}

impl crate::gateway::GatewayHost for AppInner {
    fn routing_snapshot(&self) -> (Vec<SubscriptionAccount>, Vec<AgentConfigPlan>) {
        AppInner::routing_snapshot(self)
    }

    fn record_usage(&self, entry: Value) {
        AppInner::record_usage(self, entry);
    }

    fn record_stream_tokens(&self, tokens: f64, gap: std::time::Duration) {
        self.token_speed.record_stream_tokens(tokens, gap);
    }

    fn record_completed_tps(&self, tps: i64, duration_ms: i64) {
        self.token_speed.record_completed_rate(tps, duration_ms);
    }

    fn expected_auth_token(&self) -> Option<String> {
        self.gateway.expected_auth_token()
    }

    fn allow_lan(&self) -> bool {
        self.gateway.allow_lan()
    }
}
