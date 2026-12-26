//! Cloud sync configuration, persisted status, and the settings whitelist.

use crate::state::AppState;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const DEFAULT_SYNC_INTERVAL_SECONDS: u64 = 1800;
pub const MIN_SYNC_INTERVAL_SECONDS: u64 = 30;
pub const DEFAULT_S3_ROOT_DIR: &str = "providerdock-sync";
pub const DEFAULT_PROFILE: &str = "default";
pub const META_FILENAME: &str = "meta.json";
pub const BACKUP_FILENAME: &str = "backup.json";

pub const SETTINGS_KEY_CONFIG: &str = "cloudSyncConfig";
pub const SETTINGS_KEY_STATUS: &str = "cloudSyncStatus";
pub const SETTINGS_KEY_PROVIDER_STATUSES: &str = "cloudSyncProviderStatuses";
pub const SETTINGS_KEY_DEVICE_ID: &str = "cloudSyncDeviceId";

/// 纳入云同步的设置白名单（排除本地窗口几何、开机自启、静默启动及云同步自身配置）。
pub const SYNCED_SETTING_KEYS: &[&str] = &[
    "quotaDisplayMode",
    "trayShowTokenSpeed",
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
    "uiAnimations",
    "floatOpacity",
    "floatVisible",
    "floatAlwaysOnTop",
    "floatEffect",
    "winWidgetMode",
    "language",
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
pub struct ProviderCommonConfig {
    #[serde(default)]
    pub auto_sync: bool,
    #[serde(default = "default_sync_interval_seconds")]
    pub sync_interval_seconds: u64,
    #[serde(default = "default_profile")]
    pub profile: String,
    #[serde(default)]
    pub encryption_key_enc: String,
}

impl Default for ProviderCommonConfig {
    fn default() -> Self {
        Self {
            auto_sync: false,
            sync_interval_seconds: DEFAULT_SYNC_INTERVAL_SECONDS,
            profile: default_profile(),
            encryption_key_enc: String::new(),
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
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderCommonConfig>,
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
            providers: BTreeMap::new(),
        }
    }
}

impl CloudSyncConfig {
    pub fn provider_common(&self, provider: &str) -> ProviderCommonConfig {
        if let Some(existing) = self.providers.get(provider) {
            existing.clone()
        } else if provider == self.provider {
            ProviderCommonConfig {
                auto_sync: self.auto_sync,
                sync_interval_seconds: self.sync_interval_seconds,
                profile: self.profile.clone(),
                encryption_key_enc: self.encryption_key_enc.clone(),
            }
        } else {
            ProviderCommonConfig::default()
        }
    }

    pub fn set_provider_common(&mut self, provider: &str, common: ProviderCommonConfig) {
        self.providers.insert(provider.to_string(), common.clone());
        if provider == self.provider {
            self.auto_sync = common.auto_sync;
            self.sync_interval_seconds = common.sync_interval_seconds;
            self.profile = common.profile;
            self.encryption_key_enc = common.encryption_key_enc;
        }
    }

    pub fn select_active_provider(&mut self, provider: &str, enabled: bool) {
        self.provider = provider.to_string();
        self.enabled = enabled;
        let common = self.provider_common(provider);
        self.auto_sync = common.auto_sync;
        self.sync_interval_seconds = common.sync_interval_seconds;
        self.profile = common.profile;
        self.encryption_key_enc = common.encryption_key_enc;
    }

    pub fn config_for_provider(&self, provider: &str) -> CloudSyncConfig {
        let common = self.provider_common(provider);
        CloudSyncConfig {
            provider: provider.to_string(),
            enabled: self.enabled && self.provider == provider,
            auto_sync: common.auto_sync,
            sync_interval_seconds: common.sync_interval_seconds,
            profile: common.profile,
            encryption_key_enc: common.encryption_key_enc,
            s3: self.s3.clone(),
            providers: self.providers.clone(),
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
    if !cfg.providers.contains_key(&cfg.provider) {
        let legacy = ProviderCommonConfig {
            auto_sync: cfg.auto_sync,
            sync_interval_seconds: cfg.sync_interval_seconds,
            profile: cfg.profile.clone(),
            encryption_key_enc: cfg.encryption_key_enc.clone(),
        };
        cfg.providers.insert(cfg.provider.clone(), legacy);
    }
    for common in cfg.providers.values_mut() {
        if common.sync_interval_seconds < MIN_SYNC_INTERVAL_SECONDS {
            common.sync_interval_seconds = DEFAULT_SYNC_INTERVAL_SECONDS;
        }
        if common.profile.trim().is_empty() {
            common.profile = DEFAULT_PROFILE.to_string();
        }
    }
    let active_common = cfg.provider_common(&cfg.provider);
    cfg.auto_sync = active_common.auto_sync;
    cfg.sync_interval_seconds = active_common.sync_interval_seconds;
    cfg.profile = active_common.profile;
    cfg.encryption_key_enc = active_common.encryption_key_enc;
    cfg
}

pub fn save_config(app: &AppState, cfg: &CloudSyncConfig) -> Result<(), String> {
    let raw = serde_json::to_string(cfg).map_err(|e| format!("序列化云同步配置失败: {}", e))?;
    let db = app.db.lock().map_err(|_| "内部数据库锁异常".to_string())?;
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

fn status_has_data(status: &CloudSyncStatus) -> bool {
    !status.last_sync_at.is_empty()
        || !status.last_check_at.is_empty()
        || !status.last_direction.is_empty()
        || !status.last_error.is_empty()
        || !status.last_synced_content_sha.is_empty()
        || status.last_remote_updated_at_ms != 0
}

pub fn load_provider_statuses(app: &AppState) -> BTreeMap<String, CloudSyncStatus> {
    let raw = app
        .db
        .lock()
        .ok()
        .map(|db| db.get_setting(SETTINGS_KEY_PROVIDER_STATUSES, ""))
        .unwrap_or_default();
    let mut map: BTreeMap<String, CloudSyncStatus> = if raw.trim().is_empty() {
        BTreeMap::new()
    } else {
        serde_json::from_str(&raw).unwrap_or_default()
    };
    if map.is_empty() {
        let legacy = load_status(app);
        if status_has_data(&legacy) {
            let active_provider = load_config(app).provider;
            map.insert(active_provider, legacy);
        }
    }
    map
}

pub fn load_provider_status(app: &AppState, provider: &str) -> CloudSyncStatus {
    load_provider_statuses(app)
        .remove(provider)
        .unwrap_or_default()
}

pub fn save_provider_status(app: &AppState, provider: &str, status: &CloudSyncStatus) {
    let mut map = load_provider_statuses(app);
    map.insert(provider.to_string(), status.clone());
    if let Ok(raw) = serde_json::to_string(&map) {
        if let Ok(db) = app.db.lock() {
            let _ = db.set_setting(SETTINGS_KEY_PROVIDER_STATUSES, &raw);
        }
    }
    if provider == load_config(app).provider {
        save_status(app, status);
    }
}

pub fn clear_provider_status(app: &AppState, provider: &str) {
    let mut map = load_provider_statuses(app);
    map.remove(provider);
    if let Ok(raw) = serde_json::to_string(&map) {
        if let Ok(db) = app.db.lock() {
            let _ = db.set_setting(SETTINGS_KEY_PROVIDER_STATUSES, &raw);
        }
    }
    if provider == load_config(app).provider {
        save_status(app, &CloudSyncStatus::default());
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

pub(super) fn now_display_time() -> String {
    chrono::Local::now().format("%Y/%m/%d %H:%M:%S").to_string()
}

pub(super) fn decrypted_passphrase(cfg: &CloudSyncConfig) -> Result<Option<String>, String> {
    if cfg.encryption_key_enc.trim().is_empty() {
        return Ok(None);
    }
    let dec = crate::crypto::decrypt_checked(&cfg.encryption_key_enc).map_err(|e| {
        format!(
            "云同步加密口令解密失败（{}），已中止同步以防明文泄露，请重新输入并保存加密口令",
            e
        )
    })?;
    if dec.trim().is_empty() {
        Err("云同步加密口令解密失败，已中止同步以防明文泄露，请重新输入并保存加密口令".into())
    } else {
        Ok(Some(dec))
    }
}
