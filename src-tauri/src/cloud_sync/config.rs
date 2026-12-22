//! Cloud sync configuration, persisted status, and the settings whitelist.

use crate::state::AppState;
use serde::{Deserialize, Serialize};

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
