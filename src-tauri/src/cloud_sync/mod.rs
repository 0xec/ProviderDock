//! 云同步核心运行时：快照导出/应用、单次回滚备份、S3/iCloud 调度与防抖自动上传。

pub mod crypto;
pub mod icloud;
pub mod s3;
pub mod skills_archive;

use crate::model::{AgentConfigPlan, SubscriptionAccount};
use crate::state::AppState;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{Mutex as AsyncMutex, Notify};

pub const DEFAULT_SYNC_INTERVAL_SECONDS: u64 = 1800;
pub const MIN_SYNC_INTERVAL_SECONDS: u64 = 30;
pub const DEFAULT_S3_ROOT_DIR: &str = "providerdock-sync";
pub const DEFAULT_PROFILE: &str = "default";
pub const META_FILENAME: &str = "meta.json";
pub const BACKUP_FILENAME: &str = "backup.json";

pub const SETTINGS_KEY_CONFIG: &str = "cloudSyncConfig";
pub const SETTINGS_KEY_STATUS: &str = "cloudSyncStatus";
pub const SETTINGS_KEY_DEVICE_ID: &str = "cloudSyncDeviceId";

/// 纳入云同步的设置白名单（排除本地窗口几何、开机自启、静默启动及云同步自身配置）。
pub const SYNCED_SETTING_KEYS: &[&str] = &[
    "quotaDisplayMode",
    "widgetBarWidthStyle",
    "widgetSubOrder",
    "widgetSubSelected",
    "gatewayAutoStart",
    "gatewayPort",
    "themeMode",
    "lightPreset",
    "darkPreset",
    "highContrast",
    "customAccent",
    "floatOpacity",
    "floatVisible",
    "floatAlwaysOnTop",
    "floatEffect",
    "winWidgetMode",
];

pub fn is_synced_setting_key(key: &str) -> bool {
    SYNCED_SETTING_KEYS.contains(&key)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct S3Config {
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub bucket: String,
    #[serde(default)]
    pub access_key_id: String,
    #[serde(default)]
    pub secret_access_key_enc: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default = "default_s3_root_dir")]
    pub root_dir: String,
}

impl Default for S3Config {
    fn default() -> Self {
        Self {
            region: String::new(),
            bucket: String::new(),
            access_key_id: String::new(),
            secret_access_key_enc: String::new(),
            endpoint: String::new(),
            root_dir: default_s3_root_dir(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CloudSyncConfig {
    #[serde(default = "default_provider")]
    pub provider: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub auto_sync: bool,
    #[serde(default = "default_sync_interval_seconds")]
    pub sync_interval_seconds: u64,
    #[serde(default = "default_profile")]
    pub profile: String,
    #[serde(default)]
    pub encryption_key_enc: String,
    #[serde(default)]
    pub s3: S3Config,
}

impl Default for CloudSyncConfig {
    fn default() -> Self {
        Self {
            provider: default_provider(),
            enabled: false,
            auto_sync: false,
            sync_interval_seconds: DEFAULT_SYNC_INTERVAL_SECONDS,
            profile: default_profile(),
            encryption_key_enc: String::new(),
            s3: S3Config::default(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CloudSyncStatus {
    #[serde(default)]
    pub last_sync_at: String,
    #[serde(default)]
    pub last_check_at: String,
    #[serde(default)]
    pub last_direction: String,
    #[serde(default)]
    pub last_error: String,
    #[serde(default)]
    pub last_synced_content_sha: String,
    #[serde(default)]
    pub last_remote_updated_at_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CloudSyncPayloadCounts {
    pub subscriptions: usize,
    pub agent_plans: usize,
    pub mcp_servers: usize,
    pub skills: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CloudSyncMeta {
    pub format_version: u32,
    pub app_version: String,
    pub profile: String,
    pub device_id: String,
    pub updated_at_ms: i64,
    pub content_sha256: String,
    pub encrypted: bool,
    pub counts: CloudSyncPayloadCounts,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudSyncPayload {
    pub format_version: u32,
    pub exported_at_ms: i64,
    pub device_id: String,
    #[serde(default)]
    pub subscriptions: Vec<SubscriptionAccount>,
    #[serde(default)]
    pub agent_plans: Vec<AgentConfigPlan>,
    #[serde(default)]
    pub mcp_servers: Vec<Value>,
    #[serde(default)]
    pub skills: Vec<Value>,
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
    #[serde(default)]
    pub skills_archive_gzip_base64: String,
    #[serde(default)]
    pub provider_plugins: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadOutcome {
    Applied {
        warnings: Vec<String>,
    },
    UpToDate,
    NoRemoteBackup,
}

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
        self.config_changed.notify_waiters();
    }

    pub fn is_syncing(&self) -> bool {
        self.syncing.load(Ordering::SeqCst)
    }
}

struct ApplyingRemoteGuard<'a>(&'a AtomicBool);
impl Drop for ApplyingRemoteGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

struct SyncingGuard<'a> {
    app: &'a AppState,
}
impl<'a> SyncingGuard<'a> {
    fn acquire(app: &'a AppState) -> Self {
        app.cloud_sync.syncing.store(true, Ordering::SeqCst);
        app.emit_cloud_sync_updated();
        Self { app }
    }
}
impl Drop for SyncingGuard<'_> {
    fn drop(&mut self) {
        self.app.cloud_sync.syncing.store(false, Ordering::SeqCst);
        self.app.emit_cloud_sync_updated();
    }
}

fn default_provider() -> String {
    "s3".to_string()
}
fn default_s3_root_dir() -> String {
    DEFAULT_S3_ROOT_DIR.to_string()
}
fn default_sync_interval_seconds() -> u64 {
    DEFAULT_SYNC_INTERVAL_SECONDS
}
fn default_profile() -> String {
    DEFAULT_PROFILE.to_string()
}

pub fn load_config(app: &AppState) -> CloudSyncConfig {
    let raw = app
        .db
        .lock()
        .ok()
        .map(|db| db.get_setting(SETTINGS_KEY_CONFIG, ""))
        .unwrap_or_default();
    if raw.trim().is_empty() {
        return CloudSyncConfig::default();
    }
    let mut cfg: CloudSyncConfig = serde_json::from_str(&raw).unwrap_or_default();
    if cfg.sync_interval_seconds < MIN_SYNC_INTERVAL_SECONDS {
        cfg.sync_interval_seconds = DEFAULT_SYNC_INTERVAL_SECONDS;
    }
    if cfg.profile.trim().is_empty() {
        cfg.profile = DEFAULT_PROFILE.to_string();
    }
    if cfg.s3.root_dir.trim().is_empty() {
        cfg.s3.root_dir = DEFAULT_S3_ROOT_DIR.to_string();
    }
    if cfg.provider != "icloud" && cfg.provider != "s3" {
        cfg.provider = "s3".to_string();
    }
    cfg
}

pub fn save_config(app: &AppState, cfg: &CloudSyncConfig) -> Result<(), String> {
    let raw = serde_json::to_string(cfg).map_err(|e| format!("序列化云同步配置失败: {}", e))?;
    let db = app
        .db
        .lock()
        .map_err(|_| "内部数据库锁异常".to_string())?;
    db.set_setting(SETTINGS_KEY_CONFIG, &raw)
        .map_err(|e| format!("保存云同步配置失败: {}", e))
}

pub fn load_status(app: &AppState) -> CloudSyncStatus {
    let raw = app
        .db
        .lock()
        .ok()
        .map(|db| db.get_setting(SETTINGS_KEY_STATUS, ""))
        .unwrap_or_default();
    if raw.trim().is_empty() {
        return CloudSyncStatus::default();
    }
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_status(app: &AppState, status: &CloudSyncStatus) {
    if let Ok(raw) = serde_json::to_string(status) {
        if let Ok(db) = app.db.lock() {
            let _ = db.set_setting(SETTINGS_KEY_STATUS, &raw);
        }
    }
}

pub fn ensure_device_id(app: &AppState) -> String {
    if let Ok(db) = app.db.lock() {
        let existing = db.get_setting(SETTINGS_KEY_DEVICE_ID, "");
        if !existing.trim().is_empty() {
            return existing;
        }
        let id = format!("dev-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let _ = db.set_setting(SETTINGS_KEY_DEVICE_ID, &id);
        return id;
    }
    format!("dev-{}", &uuid::Uuid::new_v4().simple().to_string()[..12])
}

fn now_display_time() -> String {
    chrono::Local::now().format("%Y/%m/%d %H:%M:%S").to_string()
}

fn normalize_agent_plan_for_sync(mut plan: AgentConfigPlan) -> AgentConfigPlan {
    // 各设备上的 Agent 本地启用开关不同步，导出与哈希计算时统一归零。
    plan.enabled = false;
    plan
}

fn normalize_subscription_for_sync(mut s: SubscriptionAccount) -> SubscriptionAccount {
    s.windows.clear();
    s.balance_text.clear();
    s.metrics.clear();
    s.quota_snapshot = None;
    s.last_quota_refresh_text.clear();
    s
}

fn normalize_skill_row_for_sync(mut row: Value) -> Value {
    if let Some(obj) = row.as_object_mut() {
        obj.insert("updateAvailable".to_string(), json!(false));
    }
    row
}

pub fn compute_payload_content_sha256(payload: &CloudSyncPayload) -> String {
    let normalized_plans: Vec<AgentConfigPlan> = payload
        .agent_plans
        .iter()
        .cloned()
        .map(normalize_agent_plan_for_sync)
        .collect();
    let canonical = json!({
        "formatVersion": payload.format_version,
        "subscriptions": payload.subscriptions,
        "agentPlans": normalized_plans,
        "mcpServers": payload.mcp_servers,
        "skills": payload.skills,
        "settings": payload.settings,
        "skillsArchiveGzipBase64": payload.skills_archive_gzip_base64,
        "providerPlugins": payload.provider_plugins,
    });
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    let mut h = Sha256::new();
    h.update(&bytes);
    h.finalize().iter().map(|b| format!("{:02x}", b)).collect()
}

fn validate_plugin_filename(name: &str) -> Result<&str, String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || !trimmed.ends_with(".json")
    {
        return Err(format!("非法的 Provider 插件文件名: {}", name));
    }
    Ok(trimmed)
}

const MAX_PLUGIN_JSON_BYTES: usize = 2 * 1024 * 1024;

fn pack_provider_plugins(dir: &Path) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    if !dir.is_dir() {
        return Ok(out);
    }
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| format!("读取 Provider 插件目录失败: {}", e))?
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if ft.is_symlink() || !ft.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(".json") {
            continue;
        }
        validate_plugin_filename(&name)?;
        let meta = entry
            .metadata()
            .map_err(|e| format!("读取插件文件元数据失败 {}: {}", name, e))?;
        if meta.len() as usize > MAX_PLUGIN_JSON_BYTES {
            return Err(format!("Provider 插件 {} 超过 2MB 限制", name));
        }
        let content = fs::read_to_string(entry.path())
            .map_err(|e| format!("读取 Provider 插件 {} 失败: {}", name, e))?;
        out.insert(name, content);
    }
    Ok(out)
}

fn restore_provider_plugins(
    dir: &Path,
    plugins: &BTreeMap<String, String>,
) -> Result<(), String> {
    for (name, content) in plugins {
        validate_plugin_filename(name)?;
        if content.len() > MAX_PLUGIN_JSON_BYTES {
            return Err(format!("Provider 插件 {} 超过 2MB 限制", name));
        }
    }
    if plugins.is_empty() && !dir.exists() {
        return Ok(());
    }
    fs::create_dir_all(dir).map_err(|e| format!("创建 Provider 插件目录失败: {}", e))?;
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_symlink() || !ft.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name.ends_with(".json") && !plugins.contains_key(&name) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    for (name, content) in plugins {
        let dst = dir.join(name);
        fs::write(&dst, content.as_bytes())
            .map_err(|e| format!("写入 Provider 插件 {} 失败: {}", name, e))?;
    }
    Ok(())
}

pub fn export_local_payload(
    app: &AppState,
    device_id: &str,
) -> Result<(CloudSyncPayload, String), String> {
    export_local_payload_with_dirs(
        app,
        device_id,
        &crate::paths::central_skills_dir(),
        &crate::paths::providers_plugin_dir(),
    )
}

pub(crate) fn export_local_payload_with_dirs(
    app: &AppState,
    device_id: &str,
    central_skills_dir: &Path,
    provider_plugins_dir: &Path,
) -> Result<(CloudSyncPayload, String), String> {
    let (subs_raw, plans_raw, mut mcp_servers, mut skills_raw, all_settings) = {
        let db = app
            .db
            .lock()
            .map_err(|_| "内部数据库锁异常".to_string())?;
        let subs = db
            .load_subscriptions()
            .map_err(|e| format!("导出订阅账号失败: {}", e))?;
        let plans = db
            .load_agent_plans()
            .map_err(|e| format!("导出 Agent 方案失败: {}", e))?;
        let mcps = db
            .load_mcp_servers()
            .map_err(|e| format!("导出 MCP 配置失败: {}", e))?;
        let skills = db
            .load_skills()
            .map_err(|e| format!("导出 Skills 注册表失败: {}", e))?;
        let settings = db
            .load_all_settings()
            .map_err(|e| format!("导出应用设置失败: {}", e))?;
        (subs, plans, mcps, skills, settings)
    };

    let subscriptions: Vec<SubscriptionAccount> = subs_raw
        .into_iter()
        .map(normalize_subscription_for_sync)
        .collect();
    let mut plans: Vec<AgentConfigPlan> = plans_raw
        .into_iter()
        .map(normalize_agent_plan_for_sync)
        .collect();
    plans.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
    mcp_servers.sort_by(|a, b| {
        a["id"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["id"].as_str().unwrap_or_default())
    });
    let mut skills: Vec<Value> = skills_raw
        .drain(..)
        .map(normalize_skill_row_for_sync)
        .collect();
    skills.sort_by(|a, b| {
        a["id"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["id"].as_str().unwrap_or_default())
    });

    let mut settings = BTreeMap::new();
    for &key in SYNCED_SETTING_KEYS {
        if let Some(val) = all_settings.get(key) {
            settings.insert(key.to_string(), val.clone());
        }
    }

    let skills_archive_gzip_base64 = skills_archive::pack_central_skills(central_skills_dir)?;
    let provider_plugins = pack_provider_plugins(provider_plugins_dir)?;

    let payload = CloudSyncPayload {
        format_version: 1,
        exported_at_ms: chrono::Utc::now().timestamp_millis(),
        device_id: device_id.to_string(),
        subscriptions,
        agent_plans: plans,
        mcp_servers,
        skills,
        settings,
        skills_archive_gzip_base64,
        provider_plugins,
    };
    let content_sha = compute_payload_content_sha256(&payload);
    Ok((payload, content_sha))
}

fn write_rollback_backup(rollback_path: &Path, payload: &CloudSyncPayload) -> Result<(), String> {
    if let Some(parent) = rollback_path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建本地回滚备份目录失败: {}", e))?;
    }
    let bytes = serde_json::to_vec_pretty(payload)
        .map_err(|e| format!("序列化本地回滚备份失败: {}", e))?;
    let tmp = rollback_path.with_file_name(format!(
        ".rollback-{}.tmp",
        uuid::Uuid::new_v4().simple()
    ));
    fs::write(&tmp, bytes).map_err(|e| format!("写入本地回滚临时文件失败: {}", e))?;
    #[cfg(windows)]
    if rollback_path.exists() {
        let _ = fs::remove_file(rollback_path);
    }
    if let Err(e) = fs::rename(&tmp, rollback_path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("保存本地回滚备份失败: {}", e));
    }
    Ok(())
}

pub fn apply_remote_payload(
    app: &AppState,
    payload: &CloudSyncPayload,
) -> Result<Vec<String>, String> {
    apply_remote_payload_with_dirs(
        app,
        payload,
        &crate::paths::central_skills_dir(),
        &crate::paths::providers_plugin_dir(),
        &crate::paths::cloud_sync_rollback_path(),
        true,
    )
}

pub(crate) fn apply_remote_payload_with_dirs(
    app: &AppState,
    payload: &CloudSyncPayload,
    central_skills_dir: &Path,
    provider_plugins_dir: &Path,
    rollback_path: &Path,
    sync_external_configs: bool,
) -> Result<Vec<String>, String> {
    if payload.format_version != 1 {
        return Err(format!("不支持的同步包版本: {}", payload.format_version));
    }

    app.cloud_sync.applying_remote.store(true, Ordering::SeqCst);
    let _guard = ApplyingRemoteGuard(&app.cloud_sync.applying_remote);

    let device_id = ensure_device_id(app);
    let (local_snapshot, _) = export_local_payload_with_dirs(
        app,
        &device_id,
        central_skills_dir,
        provider_plugins_dir,
    )?;
    write_rollback_backup(rollback_path, &local_snapshot)?;

    let old_port = crate::ops::common::gateway_port(app);
    let previous_claude_env = local_snapshot
        .agent_plans
        .iter()
        .find(|p| p.agent_id == "claude")
        .map(|p| p.env.clone())
        .unwrap_or_default();
    let mut prev_agents_with_mcp: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    for m in &local_snapshot.mcp_servers {
        if let Some(targets) = m.get("targets").and_then(|t| t.as_object()) {
            for (ag_id, val) in targets {
                if val.as_bool().unwrap_or(false) {
                    prev_agents_with_mcp.insert(ag_id.clone());
                }
            }
        }
    }

    {
        let db = app
            .db
            .lock()
            .map_err(|_| "内部数据库锁异常".to_string())?;
        db.apply_cloud_sync_snapshot(
            &payload.subscriptions,
            &payload.agent_plans,
            &payload.mcp_servers,
            &payload.skills,
            &payload.settings,
            SYNCED_SETTING_KEYS,
        )
        .map_err(|e| format!("写入本地数据库失败: {}", e))?;
    }

    let mut warnings = skills_archive::restore_central_skills(
        central_skills_dir,
        &payload.skills_archive_gzip_base64,
        &payload.skills,
        sync_external_configs,
    )?;
    restore_provider_plugins(provider_plugins_dir, &payload.provider_plugins)?;

    app.reload_from_db();

    if sync_external_configs {
        let new_port = crate::ops::common::gateway_port(app);
        app.gateway.port.store(new_port, Ordering::SeqCst);
        if app.gateway.is_running() && new_port != old_port {
            app.gateway.stop();
            app.gateway
                .start(new_port, app.clone(), app.models_dev.clone());
        }

        let registry = crate::agents::registry();
        for plan in app.plans() {
            let installed = registry
                .get(&plan.agent_id)
                .map(|a| a.is_installed())
                .unwrap_or(false);
            if !installed {
                continue;
            }
            if !plan.enabled {
                continue;
            }
            if plan.agent_id == "claude" {
                if let Err(e) =
                    crate::agents::claude_code::write_custom_env(&previous_claude_env, &plan.env)
                {
                    warnings.push(format!("刷新 claude ENV 失败: {}", e));
                }
            }
            if let Err(e) = crate::ops::common::setup_copy(app, &plan.agent_id, &plan) {
                warnings.push(format!("刷新 {} 配置失败: {}", plan.agent_id, e));
            }
            let mcp_res = if prev_agents_with_mcp.contains(&plan.agent_id) {
                crate::ops::mcp::sync_mcp_to_agent(app, &plan.agent_id)
            } else {
                crate::ops::mcp::sync_enabled_mcp_if_any(app, &plan.agent_id)
            };
            if let Err(e) = mcp_res {
                warnings.push(format!("刷新 {} MCP 失败: {}", plan.agent_id, e));
            }
        }
    }

    app.emit_subscriptions_updated();
    app.emit_theme_changed();
    app.emit_cloud_sync_updated();

    Ok(warnings)
}

pub enum StorageBackend {
    S3(Box<s3::S3Client>),
    Icloud(icloud::IcloudStorage),
}

impl StorageBackend {
    pub fn from_config(cfg: &CloudSyncConfig) -> Result<Self, String> {
        let profile = icloud::validate_profile_name(&cfg.profile)?;
        match cfg.provider.as_str() {
            "icloud" => Ok(Self::Icloud(icloud::IcloudStorage::from_system(&profile)?)),
            "s3" => {
                let sk = crate::crypto::decrypt(&cfg.s3.secret_access_key_enc);
                let resolved = s3::ResolvedS3Config {
                    region: cfg.s3.region.clone(),
                    bucket: cfg.s3.bucket.clone(),
                    access_key_id: cfg.s3.access_key_id.clone(),
                    secret_access_key: sk,
                    endpoint: cfg.s3.endpoint.clone(),
                    root_dir: if cfg.s3.root_dir.trim().is_empty() {
                        DEFAULT_S3_ROOT_DIR.to_string()
                    } else {
                        cfg.s3.root_dir.clone()
                    },
                    profile,
                };
                Ok(Self::S3(Box::new(s3::S3Client::new(resolved)?)))
            }
            other => Err(format!("不支持的同步方式: {}", other)),
        }
    }

    pub async fn test_connection(&self) -> Result<(), String> {
        match self {
            Self::S3(client) => client.test_connection().await,
            Self::Icloud(storage) => storage.ensure_dir(),
        }
    }

    pub async fn read_file(&self, filename: &str) -> Result<Option<Vec<u8>>, String> {
        match self {
            Self::S3(client) => client.get_object(filename).await,
            Self::Icloud(storage) => {
                let s = storage.clone();
                let name = filename.to_string();
                tokio::task::spawn_blocking(move || s.read_file(&name))
                    .await
                    .map_err(|e| format!("读取 iCloud 文件任务失败: {}", e))?
            }
        }
    }

    pub async fn write_file(&self, filename: &str, data: Vec<u8>) -> Result<(), String> {
        match self {
            Self::S3(client) => client.put_object(filename, data, "application/json").await,
            Self::Icloud(storage) => {
                let s = storage.clone();
                let name = filename.to_string();
                tokio::task::spawn_blocking(move || s.write_file_atomic(&name, &data))
                    .await
                    .map_err(|e| format!("写入 iCloud 文件任务失败: {}", e))?
            }
        }
    }
}

fn decrypted_passphrase(cfg: &CloudSyncConfig) -> Option<String> {
    if cfg.encryption_key_enc.trim().is_empty() {
        return None;
    }
    let dec = crate::crypto::decrypt(&cfg.encryption_key_enc);
    if dec.trim().is_empty() {
        None
    } else {
        Some(dec)
    }
}

pub async fn upload_now(app: &AppState, skip_if_unchanged: bool) -> Result<String, String> {
    let _lock = app.cloud_sync.op_lock.lock().await;
    let cfg = load_config(app);
    if !cfg.enabled {
        return Err(if cfg.provider == "icloud" {
            "请先开启「启用 iCloud 同步」并保存配置".into()
        } else {
            "请先开启「启用 S3 同步」并保存配置".into()
        });
    }

    let _sync_guard = SyncingGuard::acquire(app);
    let backend = StorageBackend::from_config(&cfg)?;
    let device_id = ensure_device_id(app);
    let (payload, content_sha) = export_local_payload(app, &device_id)?;

    let mut status = load_status(app);
    if skip_if_unchanged
        && !status.last_synced_content_sha.is_empty()
        && status.last_synced_content_sha == content_sha
    {
        return Ok("✓ 本地配置与上次同步一致，无需重复上传".into());
    }

    let passphrase = decrypted_passphrase(&cfg);
    let backup_bytes = match crypto::encode_envelope(&payload, passphrase.as_deref()) {
        Ok(b) => b,
        Err(e) => {
            status.last_error = e.clone();
            save_status(app, &status);
            return Err(e);
        }
    };

    let meta = CloudSyncMeta {
        format_version: 1,
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        profile: cfg.profile.clone(),
        device_id,
        updated_at_ms: payload.exported_at_ms,
        content_sha256: content_sha.clone(),
        encrypted: passphrase.is_some(),
        counts: CloudSyncPayloadCounts {
            subscriptions: payload.subscriptions.len(),
            agent_plans: payload.agent_plans.len(),
            mcp_servers: payload.mcp_servers.len(),
            skills: payload.skills.len(),
        },
    };
    let meta_bytes =
        serde_json::to_vec_pretty(&meta).map_err(|e| format!("序列化云端清单失败: {}", e))?;

    if let Err(e) = backend.write_file(BACKUP_FILENAME, backup_bytes).await {
        status.last_error = e.clone();
        save_status(app, &status);
        return Err(e);
    }
    if let Err(e) = backend.write_file(META_FILENAME, meta_bytes).await {
        status.last_error = e.clone();
        save_status(app, &status);
        return Err(e);
    }

    let now_str = now_display_time();
    status.last_sync_at = now_str.clone();
    status.last_check_at = now_str;
    status.last_direction = "upload".to_string();
    status.last_error.clear();
    status.last_synced_content_sha = content_sha;
    status.last_remote_updated_at_ms = meta.updated_at_ms;
    save_status(app, &status);

    Ok(format!(
        "✓ 已上传到云端（订阅 {} 个 · Agent {} 个 · MCP {} 个 · Skill {} 个）",
        meta.counts.subscriptions,
        meta.counts.agent_plans,
        meta.counts.mcp_servers,
        meta.counts.skills
    ))
}

pub async fn download_now(
    app: &AppState,
    only_if_newer: bool,
) -> Result<DownloadOutcome, String> {
    let _lock = app.cloud_sync.op_lock.lock().await;
    let cfg = load_config(app);
    if !cfg.enabled {
        return Err(if cfg.provider == "icloud" {
            "请先开启「启用 iCloud 同步」并保存配置".into()
        } else {
            "请先开启「启用 S3 同步」并保存配置".into()
        });
    }

    let _sync_guard = SyncingGuard::acquire(app);
    let backend = StorageBackend::from_config(&cfg)?;
    let mut status = load_status(app);
    let now_str = now_display_time();
    status.last_check_at = now_str.clone();

    let meta_opt = match backend.read_file(META_FILENAME).await {
        Ok(m) => m,
        Err(e) => {
            status.last_error = e.clone();
            save_status(app, &status);
            return Err(e);
        }
    };

    let meta: Option<CloudSyncMeta> = match meta_opt {
        Some(bytes) => match serde_json::from_slice::<CloudSyncMeta>(&bytes) {
            Ok(m) => Some(m),
            Err(e) => {
                let err = format!("解析云端清单 meta.json 失败: {}", e);
                status.last_error = err.clone();
                save_status(app, &status);
                return Err(err);
            }
        },
        None => None,
    };

    if only_if_newer {
        let Some(ref m) = meta else {
            status.last_error.clear();
            save_status(app, &status);
            return Ok(DownloadOutcome::NoRemoteBackup);
        };
        let same_sha =
            !status.last_synced_content_sha.is_empty() && m.content_sha256 == status.last_synced_content_sha;
        let not_newer_ts =
            status.last_remote_updated_at_ms > 0 && m.updated_at_ms <= status.last_remote_updated_at_ms;
        if same_sha || not_newer_ts {
            status.last_error.clear();
            save_status(app, &status);
            return Ok(DownloadOutcome::UpToDate);
        }
    }

    let backup_bytes = match backend.read_file(BACKUP_FILENAME).await {
        Ok(Some(b)) => b,
        Ok(None) => {
            let err = "云端暂无可用备份".to_string();
            if !only_if_newer {
                status.last_error = err.clone();
            }
            save_status(app, &status);
            return if only_if_newer {
                Ok(DownloadOutcome::NoRemoteBackup)
            } else {
                Err(err)
            };
        }
        Err(e) => {
            status.last_error = e.clone();
            save_status(app, &status);
            return Err(e);
        }
    };

    let passphrase = decrypted_passphrase(&cfg);
    let payload: CloudSyncPayload = match crypto::decode_envelope(&backup_bytes, passphrase.as_deref()) {
        Ok(p) => p,
        Err(e) => {
            status.last_error = e.clone();
            save_status(app, &status);
            return Err(e);
        }
    };

    let content_sha = meta
        .as_ref()
        .map(|m| m.content_sha256.clone())
        .unwrap_or_else(|| compute_payload_content_sha256(&payload));
    let remote_ts = meta
        .as_ref()
        .map(|m| m.updated_at_ms)
        .unwrap_or(payload.exported_at_ms);

    let warnings = match apply_remote_payload(app, &payload) {
        Ok(w) => w,
        Err(e) => {
            status.last_error = e.clone();
            save_status(app, &status);
            return Err(e);
        }
    };

    status.last_sync_at = now_display_time();
    status.last_check_at = status.last_sync_at.clone();
    status.last_direction = "download".to_string();
    status.last_error.clear();
    status.last_synced_content_sha = content_sha;
    status.last_remote_updated_at_ms = remote_ts;
    save_status(app, &status);

    Ok(DownloadOutcome::Applied { warnings })
}

/// 启动后台定时拉取与防抖自动上传循环。
pub fn spawn_background_loops(state: AppState) {
    let pull_state = state.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_secs(8)).await;
        let cfg = load_config(&pull_state);
        if cfg.enabled {
            if cfg.provider == "icloud" {
                if let Ok(s) = icloud::IcloudStorage::from_system(&cfg.profile) {
                    let _ = s.ensure_dir();
                }
            }
            if let Err(e) = download_now(&pull_state, true).await {
                crate::logger::warn("providerdock.sync", &format!("启动定时云同步检查失败: {}", e));
            }
        }
        loop {
            let cfg = load_config(&pull_state);
            if !cfg.enabled {
                pull_state.cloud_sync.config_changed.notified().await;
                continue;
            }
            let interval = cfg.sync_interval_seconds.max(MIN_SYNC_INTERVAL_SECONDS);
            tokio::select! {
                _ = tokio::time::sleep(std::time::Duration::from_secs(interval)) => {
                    match download_now(&pull_state, true).await {
                        Ok(DownloadOutcome::Applied { .. }) => {
                            crate::logger::info("providerdock.sync", "定时云同步已拉取并应用最新备份");
                        }
                        Ok(DownloadOutcome::UpToDate | DownloadOutcome::NoRemoteBackup) => {}
                        Err(e) => {
                            crate::logger::warn("providerdock.sync", &format!("定时云同步拉取失败: {}", e));
                        }
                    }
                }
                _ = pull_state.cloud_sync.config_changed.notified() => {}
            }
        }
    });

    let upload_state = state;
    tauri::async_runtime::spawn(async move {
        loop {
            upload_state.cloud_sync.auto_upload_notify.notified().await;
            // 3 秒防抖：合并连续的配置修改。
            loop {
                tokio::select! {
                    _ = tokio::time::sleep(std::time::Duration::from_secs(3)) => break,
                    _ = upload_state.cloud_sync.auto_upload_notify.notified() => continue,
                }
            }
            let cfg = load_config(&upload_state);
            if !cfg.enabled || !cfg.auto_sync {
                continue;
            }
            if let Err(e) = upload_now(&upload_state, true).await {
                crate::logger::warn("providerdock.sync", &format!("自动上传云同步失败: {}", e));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AgentBinding, ModelSpec, QuotaMode, QuotaWindow};

    fn make_test_app() -> AppState {
        let sub_model = {
            let mut m = ModelSpec::new("deepseek-chat", 64, 8, &["text"], &[]);
            m.display_name = "DeepSeek V3".into();
            m
        };
        let sub = SubscriptionAccount {
            id: "sub_1".into(),
            provider_id: "deepseek".into(),
            name: "DeepSeek 主力".into(),
            protocol: "OpenAI Chat".into(),
            endpoint: "https://api.deepseek.com/v1".into(),
            quota_endpoint: String::new(),
            api_key: "sk-secret-value-123".into(),
            team_id: String::new(),
            project_id: String::new(),
            quota_mode: QuotaMode::Balance,
            windows: vec![QuotaWindow::new("5h", 80, "1h")],
            balance_text: "¥100".into(),
            metrics: vec![],
            quota_snapshot: None,
            last_quota_refresh_text: "12-12 01:00".into(),
            refresh_interval_minutes: 15,
            show_in_floating: true,
            models: vec![sub_model],
        };
        let plan = AgentConfigPlan {
            agent_id: "claude".into(),
            enabled: true,
            route_mode: "proxy".into(),
            gateway_port: 18080,
            bindings: vec![AgentBinding {
                sub_id: "sub_1".into(),
                model_id: "deepseek-chat".into(),
            }],
            default_binding: AgentBinding {
                sub_id: "sub_1".into(),
                model_id: "deepseek-chat".into(),
            },
            env: BTreeMap::from([("FOO".to_string(), "bar".to_string())]),
        };

        let src_app = crate::state::AppInner::new_in_memory(vec![sub.clone()], vec![plan.clone()]);
        {
            let db = src_app.db.lock().unwrap();
            db.save_subscription(&sub).unwrap();
            db.save_agent_plan(&plan).unwrap();
            db.save_mcp_server(&json!({
                "id": "mcp-1",
                "name": "Context7",
                "transport": "npx -y @upstash/context7-mcp",
                "desc": "docs",
                "targets": {"claude": true},
                "headers": {"Authorization": "Bearer mcp-tok"},
                "env": {"CTX_KEY": "val"}
            }))
            .unwrap();
            db.save_skill(&json!({
                "id": "demo-skill",
                "name": "Demo Skill",
                "source": "local",
                "desc": "demo",
                "targets": {"claude": true},
                "updateAvailable": true
            }))
            .unwrap();
            db.set_setting("themeMode", "light").unwrap();
            db.set_setting("gatewayPort", "19090").unwrap();
            // Non-synced local setting must remain untouched on target device
            db.set_setting("cloudSyncConfig", "{\"provider\":\"icloud\"}")
                .unwrap();
            db.set_setting("launchAtLogin", "true").unwrap();
        }
        src_app
    }

    #[test]
    fn export_and_apply_roundtrip_preserves_local_settings_and_single_rollback() {
        let base = std::env::temp_dir().join(format!("pd_sync_rt_{}", uuid::Uuid::new_v4()));
        let src_skills = base.join("src_skills");
        let dst_skills = base.join("dst_skills");
        let src_plugins = base.join("src_plugins");
        let dst_plugins = base.join("dst_plugins");
        let rollback_path = base.join("backups/cloud-sync-rollback.json");
        let icloud_base = base.join("icloud");

        fs::create_dir_all(src_skills.join("demo-skill")).unwrap();
        fs::write(src_skills.join("demo-skill/SKILL.md"), "---\nname: Demo\n---\n").unwrap();
        fs::create_dir_all(&src_plugins).unwrap();
        fs::write(
            src_plugins.join("my-custom.json"),
            r#"{"id":"my-custom","displayName":"My Custom"}"#,
        )
        .unwrap();

        let src_app = make_test_app();
        let (payload, sha1) =
            export_local_payload_with_dirs(&src_app, "dev-a", &src_skills, &src_plugins).unwrap();
        let (_, sha2) =
            export_local_payload_with_dirs(&src_app, "dev-a", &src_skills, &src_plugins).unwrap();
        assert_eq!(sha1, sha2, "content hash must be deterministic");
        assert!(
            payload.agent_plans.iter().all(|p| !p.enabled),
            "exported agent plans must not carry local enabled flags"
        );
        // 切换本地 Agent 启用开关后，云端导出内容哈希保持不变（不触发重复上传）。
        {
            let mut toggled = src_app.find_plan("claude").unwrap();
            toggled.enabled = false;
            src_app.db.lock().unwrap().save_agent_plan(&toggled).unwrap();
        }
        let (_, sha_after_toggle) =
            export_local_payload_with_dirs(&src_app, "dev-a", &src_skills, &src_plugins).unwrap();
        assert_eq!(sha1, sha_after_toggle, "toggling local agent enabled state must not change sync hash");
        assert!(payload.subscriptions[0].windows.is_empty());
        assert!(payload.subscriptions[0].balance_text.is_empty());
        assert_eq!(payload.subscriptions[0].api_key, "sk-secret-value-123");
        assert_eq!(payload.subscriptions[0].models[0].display_name, "DeepSeek V3");
        assert_eq!(
            payload.provider_plugins.get("my-custom.json").map(String::as_str),
            Some(r#"{"id":"my-custom","displayName":"My Custom"}"#)
        );
        assert!(!payload.settings.contains_key("cloudSyncConfig"));
        assert!(!payload.settings.contains_key("launchAtLogin"));
        assert_eq!(payload.settings.get("themeMode").map(String::as_str), Some("light"));

        // Encrypt to simulated iCloud storage and read back
        let store = icloud::IcloudStorage::from_base_dir(icloud_base, "default").unwrap();
        let enc_bytes = crypto::encode_envelope(&payload, Some("pass-123")).unwrap();
        store.write_file_atomic(BACKUP_FILENAME, &enc_bytes).unwrap();
        let loaded_bytes = store.read_file(BACKUP_FILENAME).unwrap().unwrap();
        let decoded: CloudSyncPayload =
            crypto::decode_envelope(&loaded_bytes, Some("pass-123")).unwrap();

        // Target device has its own cloudSyncConfig, launchAtLogin, agent enabled states, and stale plugin
        let dst_app = crate::state::AppInner::new_in_memory(vec![], vec![]);
        {
            let db = dst_app.db.lock().unwrap();
            db.set_setting("cloudSyncConfig", "{\"provider\":\"s3\"}").unwrap();
            db.set_setting("launchAtLogin", "false").unwrap();
            let mut omp_local = AgentConfigPlan {
                agent_id: "omp".into(),
                enabled: true,
                route_mode: "direct".into(),
                gateway_port: 18080,
                bindings: vec![],
                default_binding: AgentBinding::default(),
                env: BTreeMap::new(),
            };
            db.save_agent_plan(&omp_local).unwrap();
            omp_local.agent_id = "claude".into();
            omp_local.enabled = false;
            db.save_agent_plan(&omp_local).unwrap();
        }
        dst_app.reload_from_db();
        fs::create_dir_all(&dst_plugins).unwrap();
        fs::write(dst_plugins.join("stale.json"), "{}").unwrap();

        // Apply twice to confirm only a single rollback file is kept and overwritten
        apply_remote_payload_with_dirs(
            &dst_app,
            &decoded,
            &dst_skills,
            &dst_plugins,
            &rollback_path,
            false,
        )
        .unwrap();
        assert!(rollback_path.is_file());
        apply_remote_payload_with_dirs(
            &dst_app,
            &decoded,
            &dst_skills,
            &dst_plugins,
            &rollback_path,
            false,
        )
        .unwrap();

        let backup_files: Vec<_> = fs::read_dir(rollback_path.parent().unwrap())
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(backup_files.len(), 1);

        // Verify restored state in target app: subscriptions, agents, mcp, skills, plugins, settings
        let subs = dst_app.subs();
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].api_key, "sk-secret-value-123");
        assert_eq!(subs[0].models[0].display_name, "DeepSeek V3");
        let claude_plan = dst_app.find_plan("claude").unwrap();
        assert!(!claude_plan.enabled, "claude local disabled state must be preserved");
        assert_eq!(claude_plan.env.get("FOO").map(String::as_str), Some("bar"));
        let omp_plan = dst_app.find_plan("omp").unwrap();
        assert!(omp_plan.enabled, "omp local enabled state must be preserved");
        let db = dst_app.db.lock().unwrap();
        let mcps = db.load_mcp_servers().unwrap();
        assert_eq!(mcps.len(), 1);
        assert_eq!(mcps[0]["headers"]["Authorization"], "Bearer mcp-tok");
        assert_eq!(mcps[0]["env"]["CTX_KEY"], "val");
        let skills = db.load_skills().unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0]["id"], "demo-skill");
        assert_eq!(db.get_setting("themeMode", ""), "light");
        assert_eq!(db.get_setting("gatewayPort", ""), "19090");
        assert_eq!(db.get_setting("cloudSyncConfig", ""), "{\"provider\":\"s3\"}");
        assert_eq!(db.get_setting("launchAtLogin", ""), "false");
        assert!(dst_skills.join("demo-skill/SKILL.md").is_file());
        assert!(dst_plugins.join("my-custom.json").is_file());
        assert!(!dst_plugins.join("stale.json").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn harness_agent_order_and_mcp_sync_roundtrip() {
        let base = std::env::temp_dir().join(format!("pd_harness_rt_{}", uuid::Uuid::new_v4()));
        let src_skills = base.join("src_skills");
        let dst_skills = base.join("dst_skills");
        let src_plugins = base.join("src_plugins");
        let dst_plugins = base.join("dst_plugins");
        let rollback_path = base.join("backups/cloud-sync-rollback.json");

        // 订阅池故意让 sub_b 排在 sub_a 前面，验证 sort_order 严格保留
        let sub_b = SubscriptionAccount {
            id: "sub_b".into(),
            provider_id: "openai".into(),
            name: "B 账号".into(),
            protocol: "OpenAI Responses".into(),
            endpoint: "https://api.openai.com/v1".into(),
            api_key: "sk-b-key".into(),
            quota_mode: QuotaMode::None,
            models: vec![ModelSpec::new("gpt-5", 200, 32, &["text", "image"], &["high"])],
            ..Default::default()
        };
        let sub_a = SubscriptionAccount {
            id: "sub_a".into(),
            provider_id: "anthropic".into(),
            name: "A 账号".into(),
            protocol: "Anthropic".into(),
            endpoint: "https://api.anthropic.com".into(),
            api_key: "sk-a-key".into(),
            quota_mode: QuotaMode::Window,
            models: vec![
                ModelSpec::new("claude-sonnet-4", 200, 16, &["text"], &["medium"]),
                ModelSpec::new("claude-opus-4", 200, 32, &["text"], &["high"]),
            ],
            ..Default::default()
        };

        let codex_bindings = vec![
            AgentBinding {
                sub_id: "sub_b".into(),
                model_id: "gpt-5".into(),
            },
            AgentBinding {
                sub_id: "sub_a".into(),
                model_id: "claude-sonnet-4".into(),
            },
            AgentBinding {
                sub_id: "sub_a".into(),
                model_id: "claude-opus-4".into(),
            },
        ];
        let codex_plan = AgentConfigPlan {
            agent_id: "codex".into(),
            enabled: true,
            route_mode: "direct".into(),
            gateway_port: 18080,
            bindings: codex_bindings.clone(),
            default_binding: AgentBinding {
                sub_id: "sub_a".into(),
                model_id: "claude-sonnet-4".into(),
            },
            env: BTreeMap::new(),
        };
        let claude_plan = AgentConfigPlan {
            agent_id: "claude".into(),
            enabled: false,
            route_mode: "proxy".into(),
            gateway_port: 18080,
            bindings: vec![AgentBinding {
                sub_id: "sub_a".into(),
                model_id: "claude-opus-4".into(),
            }],
            default_binding: AgentBinding {
                sub_id: "sub_a".into(),
                model_id: "claude-opus-4".into(),
            },
            env: BTreeMap::from([("ANTHROPIC_SMALL_FAST_MODEL".into(), "claude-haiku".into())]),
        };

        let src_app = crate::state::AppInner::new_in_memory(
            vec![sub_b.clone(), sub_a.clone()],
            vec![codex_plan.clone(), claude_plan.clone()],
        );
        {
            let db = src_app.db.lock().unwrap();
            db.save_subscription(&sub_b).unwrap();
            db.save_subscription(&sub_a).unwrap();
            db.save_agent_plan(&codex_plan).unwrap();
            db.save_agent_plan(&claude_plan).unwrap();
            db.save_mcp_server(&json!({
                "id": "mcp-1",
                "name": "Context7",
                "transport": "npx -y @upstash/context7-mcp",
                "desc": "docs",
                "targets": {"codex": true, "claude": false},
                "headers": {},
                "env": {"DEBUG": "1"}
            }))
            .unwrap();
            db.save_mcp_server(&json!({
                "id": "mcp-2",
                "name": "RemoteMCP",
                "transport": "https://mcp.example.com/sse",
                "desc": "remote",
                "targets": {"codex": true, "claude": true},
                "headers": {"X-Token": "abc"},
                "env": {}
            }))
            .unwrap();
        }

        let (payload, _) =
            export_local_payload_with_dirs(&src_app, "dev-src", &src_skills, &src_plugins).unwrap();
        assert!(payload.agent_plans.iter().all(|p| !p.enabled));
        let raw = crypto::encode_envelope(&payload, Some("harness-pass")).unwrap();
        let mut decoded: CloudSyncPayload = crypto::decode_envelope(&raw, Some("harness-pass")).unwrap();
        // 即使遇到旧版备份（其中携带 enabled = true），应用到本机时也必须保留本机开关状态。
        for p in &mut decoded.agent_plans {
            if p.agent_id == "codex" {
                p.enabled = true;
            } else if p.agent_id == "claude" {
                p.enabled = false;
            }
        }

        let dst_app = crate::state::AppInner::new_in_memory(vec![], vec![]);
        {
            let db = dst_app.db.lock().unwrap();
            db.save_agent_plan(&AgentConfigPlan {
                agent_id: "codex".into(),
                enabled: false,
                route_mode: "proxy".into(),
                gateway_port: 18080,
                bindings: vec![],
                default_binding: AgentBinding::default(),
                env: BTreeMap::new(),
            })
            .unwrap();
            db.save_agent_plan(&AgentConfigPlan {
                agent_id: "claude".into(),
                enabled: true,
                route_mode: "proxy".into(),
                gateway_port: 18080,
                bindings: vec![],
                default_binding: AgentBinding::default(),
                env: BTreeMap::new(),
            })
            .unwrap();
        }
        dst_app.reload_from_db();
        apply_remote_payload_with_dirs(
            &dst_app,
            &decoded,
            &dst_skills,
            &dst_plugins,
            &rollback_path,
            false,
        )
        .unwrap();

        let subs = dst_app.subs();
        assert_eq!(
            subs.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            vec!["sub_b", "sub_a"]
        );
        let restored_codex = dst_app.find_plan("codex").unwrap();
        assert!(!restored_codex.enabled, "codex local disabled state must not be overwritten");
        assert_eq!(restored_codex.route_mode, "direct");
        assert_eq!(restored_codex.bindings, codex_bindings);
        assert_eq!(
            restored_codex.default_binding,
            AgentBinding {
                sub_id: "sub_a".into(),
                model_id: "claude-sonnet-4".into(),
            }
        );

        let restored_claude = dst_app.find_plan("claude").unwrap();
        assert!(restored_claude.enabled, "claude local enabled state must not be overwritten");
        assert_eq!(restored_claude.route_mode, "proxy");
        assert_eq!(
            restored_claude.env.get("ANTHROPIC_SMALL_FAST_MODEL").map(String::as_str),
            Some("claude-haiku")
        );

        let db = dst_app.db.lock().unwrap();
        let mcps = db.load_mcp_servers().unwrap();
        assert_eq!(mcps.len(), 2);
        let m1 = mcps.iter().find(|m| m["id"] == "mcp-1").unwrap();
        let m2 = mcps.iter().find(|m| m["id"] == "mcp-2").unwrap();
        assert_eq!(m1["targets"]["codex"], true);
        assert_eq!(m1["targets"]["claude"], false);
        assert_eq!(m2["targets"]["codex"], true);
        assert_eq!(m2["targets"]["claude"], true);
        assert_eq!(m2["headers"]["X-Token"], "abc");

        let _ = fs::remove_dir_all(&base);
    }
}
