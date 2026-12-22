//! 云同步业务操作层：配置校验/脱敏读取、连接测试、手动上传/下载与 iCloud 目录打开。

use crate::cloud_sync::{
    self, icloud::IcloudStorage, CloudSyncConfig, CloudSyncStatus, DownloadOutcome, S3Config,
    StorageBackend, DEFAULT_PROFILE, DEFAULT_S3_ROOT_DIR, MIN_SYNC_INTERVAL_SECONDS,
    SETTINGS_KEY_CONFIG, SETTINGS_KEY_STATUS,
};
use crate::state::AppState;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Clone, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct S3ConfigInput {
    #[serde(default)]
    pub region: String,
    #[serde(default)]
    pub bucket: String,
    #[serde(default)]
    pub access_key_id: String,
    #[serde(default)]
    pub secret_access_key: String,
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub root_dir: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudSyncConfigInput {
    pub provider: String,
    pub enabled: bool,
    pub auto_sync: bool,
    pub sync_interval_seconds: i64,
    #[serde(default)]
    pub profile: String,
    #[serde(default)]
    pub encryption_key: String,
    #[serde(default)]
    pub clear_encryption_key: bool,
    #[serde(default)]
    pub s3: S3ConfigInput,
}

fn resolve_candidate_config(
    app: &AppState,
    existing: &CloudSyncConfig,
    input: &CloudSyncConfigInput,
) -> Result<CloudSyncConfig, String> {
    if input.sync_interval_seconds < MIN_SYNC_INTERVAL_SECONDS as i64 {
        return Err(crate::i18n::app_tf(
            app,
            "cloudSync.intervalTooSmall",
            &[("min", &MIN_SYNC_INTERVAL_SECONDS.to_string())],
        ));
    }
    let provider = match input.provider.trim() {
        "icloud" => "icloud".to_string(),
        "s3" => "s3".to_string(),
        other => {
            return Err(crate::i18n::app_tf(
                app,
                "cloudSync.unsupportedProvider",
                &[("provider", other)],
            ))
        }
    };
    let profile = cloud_sync::icloud::validate_profile_name(&input.profile)?;

    let secret_access_key_enc = if !input.s3.secret_access_key.trim().is_empty() {
        crate::crypto::encrypt_checked(input.s3.secret_access_key.trim())?
    } else {
        existing.s3.secret_access_key_enc.clone()
    };

    let encryption_key_enc = if input.clear_encryption_key {
        String::new()
    } else if !input.encryption_key.trim().is_empty() {
        crate::crypto::encrypt_checked(input.encryption_key.trim())?
    } else {
        existing.encryption_key_enc.clone()
    };

    let root_dir = {
        let r = input.s3.root_dir.trim().trim_matches('/');
        if r.is_empty() {
            DEFAULT_S3_ROOT_DIR.to_string()
        } else {
            r.to_string()
        }
    };

    Ok(CloudSyncConfig {
        provider,
        enabled: input.enabled,
        auto_sync: input.auto_sync,
        sync_interval_seconds: input.sync_interval_seconds as u64,
        profile,
        encryption_key_enc,
        s3: S3Config {
            region: input.s3.region.trim().to_string(),
            bucket: input.s3.bucket.trim().to_string(),
            access_key_id: input.s3.access_key_id.trim().to_string(),
            secret_access_key_enc,
            endpoint: input.s3.endpoint.trim().to_string(),
            root_dir,
        },
    })
}

pub fn get_cloud_sync_state(app: &AppState) -> Value {
    let cfg = cloud_sync::load_config(app);
    let status = cloud_sync::load_status(app);
    let icloud_base = crate::paths::icloud_service_dir();
    let icloud_available = icloud_base.is_some();
    let profile = if cfg.profile.trim().is_empty() {
        DEFAULT_PROFILE.to_string()
    } else {
        cfg.profile.clone()
    };
    let icloud_profile_dir = icloud_base
        .as_ref()
        .map(|b| crate::paths::display_path(&b.join(&profile)))
        .unwrap_or_default();

    json!({
        "config": {
            "provider": cfg.provider,
            "enabled": cfg.enabled,
            "autoSync": cfg.auto_sync,
            "syncIntervalSeconds": cfg.sync_interval_seconds,
            "profile": profile,
            "hasEncryptionKey": !cfg.encryption_key_enc.trim().is_empty(),
            "s3": {
                "region": cfg.s3.region,
                "bucket": cfg.s3.bucket,
                "accessKeyId": cfg.s3.access_key_id,
                "hasSecretAccessKey": !cfg.s3.secret_access_key_enc.trim().is_empty(),
                "endpoint": cfg.s3.endpoint,
                "rootDir": cfg.s3.root_dir,
            }
        },
        "status": {
            "lastSyncAt": status.last_sync_at,
            "lastCheckAt": status.last_check_at,
            "lastDirection": status.last_direction,
            "lastError": status.last_error,
        },
        "syncing": app.cloud_sync.is_syncing(),
        "icloudAvailable": icloud_available,
        "icloudServiceDir": icloud_base.map(|p| crate::paths::display_path(&p)).unwrap_or_default(),
        "icloudProfileDir": icloud_profile_dir,
        "rollbackPath": crate::paths::display_path(&crate::paths::cloud_sync_rollback_path()),
    })
}

pub fn save_cloud_sync_config(app: &AppState, input: CloudSyncConfigInput) -> Result<String, String> {
    let existing = cloud_sync::load_config(app);
    let candidate = resolve_candidate_config(app, &existing, &input)?;

    if candidate.enabled {
        // 启用时强制校验后端凭据或本地 iCloud 目录可初始化
        match candidate.provider.as_str() {
            "icloud" => {
                let storage = IcloudStorage::from_system(&candidate.profile)?;
                storage.ensure_dir()?;
            }
            "s3" => {
                let _ = StorageBackend::from_config(&candidate)?;
            }
            _ => {}
        }
    } else if candidate.provider == "icloud" {
        if let Ok(storage) = IcloudStorage::from_system(&candidate.profile) {
            let _ = storage.ensure_dir();
        }
    }

    let target_or_crypto_changed = existing.provider != candidate.provider
        || existing.profile != candidate.profile
        || existing.encryption_key_enc != candidate.encryption_key_enc
        || existing.s3.bucket != candidate.s3.bucket
        || existing.s3.endpoint != candidate.s3.endpoint
        || existing.s3.region != candidate.s3.region
        || existing.s3.root_dir != candidate.s3.root_dir;

    cloud_sync::save_config(app, &candidate)?;
    if target_or_crypto_changed {
        let mut status = cloud_sync::load_status(app);
        status.last_synced_content_sha.clear();
        status.last_remote_updated_at_ms = 0;
        cloud_sync::save_status(app, &status);
    }
    app.cloud_sync.notify_config_changed();
    app.emit_cloud_sync_updated();

    // Never auto-upload immediately after binding a new sync target/crypto config;
    // the user should explicitly pull or push first to avoid wiping an existing remote backup.
    if !target_or_crypto_changed && candidate.enabled && candidate.auto_sync {
        app.notify_sync_dirty();
    }

    Ok(crate::i18n::app_t(app, "cloudSync.savedOk"))
}

pub fn clear_cloud_sync_config(app: &AppState) -> Result<String, String> {
    {
        let db = app
            .db
            .lock()
            .map_err(|_| crate::i18n::app_t(app, "common.dbLockError"))?;
        let _ = db.delete_setting(SETTINGS_KEY_CONFIG);
        let _ = db.delete_setting(SETTINGS_KEY_STATUS);
    }
    cloud_sync::save_status(app, &CloudSyncStatus::default());
    app.cloud_sync.notify_config_changed();
    app.emit_cloud_sync_updated();
    Ok(crate::i18n::app_t(app, "cloudSync.clearedOk"))
}

pub async fn test_cloud_sync_connection(
    app: &AppState,
    input: CloudSyncConfigInput,
) -> Result<String, String> {
    let existing = cloud_sync::load_config(app);
    let candidate = resolve_candidate_config(app, &existing, &input)?;
    let backend = StorageBackend::from_config(&candidate)?;
    backend.test_connection().await?;
    Ok(match &backend {
        StorageBackend::Icloud(s) => crate::i18n::app_tf(
            app,
            "cloudSync.icloudReady",
            &[("path", &crate::paths::display_path(s.profile_dir()))],
        ),
        StorageBackend::S3(_) => crate::i18n::app_tf(
            app,
            "cloudSync.s3Connected",
            &[("bucket", &candidate.s3.bucket)],
        ),
    })
}

pub async fn upload_cloud_sync(app: &AppState) -> Result<String, String> {
    let msg = cloud_sync::upload_now(app, false).await?;
    app.emit_cloud_sync_updated();
    Ok(msg)
}

pub async fn download_cloud_sync(app: &AppState) -> Result<String, String> {
    let outcome = cloud_sync::download_now(app, false).await?;
    match outcome {
        DownloadOutcome::Applied { warnings } => {
            if warnings.is_empty() {
                Ok(crate::i18n::app_t(app, "cloudSync.downloadedOk"))
            } else {
                let joined = warnings.join("；");
                Ok(crate::i18n::app_tf(
                    app,
                    "cloudSync.downloadedWarnings",
                    &[("warnings", &joined)],
                ))
            }
        }
        DownloadOutcome::UpToDate => Ok(crate::i18n::app_t(app, "cloudSync.upToDate")),
        DownloadOutcome::NoRemoteBackup => Err(crate::i18n::app_t(app, "cloudSync.noRemoteBackup")),
    }
}

pub fn open_icloud_sync_dir(app: &AppState) -> Result<String, String> {
    let cfg = cloud_sync::load_config(app);
    let storage = IcloudStorage::from_system(&cfg.profile)?;
    storage.ensure_dir()?;
    crate::window::open_path(&storage.profile_dir().to_string_lossy());
    Ok(String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_input(interval: i64) -> CloudSyncConfigInput {
        CloudSyncConfigInput {
            provider: "s3".into(),
            enabled: false,
            auto_sync: false,
            sync_interval_seconds: interval,
            profile: "default".into(),
            encryption_key: String::new(),
            clear_encryption_key: false,
            s3: S3ConfigInput {
                region: "ap-chengdu".into(),
                bucket: "test-bucket".into(),
                access_key_id: "AKID".into(),
                secret_access_key: "SECRET".into(),
                endpoint: String::new(),
                root_dir: "providerdock-sync".into(),
            },
        }
    }

    #[test]
    fn validates_sync_interval_minimum_30_seconds() {
        let app = crate::state::AppInner::new_in_memory(vec![], vec![]);
        let err = save_cloud_sync_config(&app, base_input(29)).unwrap_err();
        assert!(err.contains("30"));
        assert!(save_cloud_sync_config(&app, base_input(30)).is_ok());

        let loaded = cloud_sync::load_config(&app);
        assert_eq!(loaded.sync_interval_seconds, 30);
    }

    #[test]
    fn preserves_secret_and_clears_encryption_key_when_requested() {
        let app = crate::state::AppInner::new_in_memory(vec![], vec![]);
        let mut first = base_input(1800);
        first.encryption_key = "enc-pass".into();
        save_cloud_sync_config(&app, first).unwrap();

        let state1 = get_cloud_sync_state(&app);
        assert_eq!(state1["config"]["hasEncryptionKey"], true);
        assert_eq!(state1["config"]["s3"]["hasSecretAccessKey"], true);
        assert!(state1["config"]["s3"].get("secretAccessKey").is_none());

        // Blank secrets preserve existing values
        let mut second = base_input(60);
        second.s3.secret_access_key.clear();
        second.encryption_key.clear();
        save_cloud_sync_config(&app, second).unwrap();
        let cfg2 = cloud_sync::load_config(&app);
        assert_eq!(crate::crypto::decrypt_checked(&cfg2.s3.secret_access_key_enc).unwrap(), "SECRET");
        assert_eq!(crate::crypto::decrypt_checked(&cfg2.encryption_key_enc).unwrap(), "enc-pass");

        // Explicit clearEncryptionKey clears passphrase back to plaintext mode
        let mut third = base_input(60);
        third.s3.secret_access_key.clear();
        third.clear_encryption_key = true;
        save_cloud_sync_config(&app, third).unwrap();
        let cfg3 = cloud_sync::load_config(&app);
        assert!(cfg3.encryption_key_enc.is_empty());
        assert_eq!(crate::crypto::decrypt_checked(&cfg3.s3.secret_access_key_enc).unwrap(), "SECRET");
    }
}
