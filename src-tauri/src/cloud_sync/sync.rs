//! Upload/download orchestration, including the syncing guard and status updates.

use super::apply::apply_remote_payload;
use super::backend::StorageBackend;
use super::config::{
    decrypted_passphrase, ensure_device_id, load_config, load_status, now_display_time,
    save_status, BACKUP_FILENAME, META_FILENAME,
};
use super::crypto;
use super::payload::{
    compute_payload_content_sha256, export_local_payload, CloudSyncMeta, CloudSyncPayload,
    CloudSyncPayloadCounts,
};
use crate::state::AppState;
use std::sync::atomic::Ordering;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadOutcome {
    Applied { warnings: Vec<String> },
    UpToDate,
    NoRemoteBackup,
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

    let passphrase = match decrypted_passphrase(&cfg) {
        Ok(p) => p,
        Err(e) => {
            status.last_error = e.clone();
            save_status(app, &status);
            return Err(e);
        }
    };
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

pub async fn download_now(app: &AppState, only_if_newer: bool) -> Result<DownloadOutcome, String> {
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
        let local_device_id = ensure_device_id(app);
        let same_sha = !status.last_synced_content_sha.is_empty()
            && m.content_sha256 == status.last_synced_content_sha;
        let same_device_not_newer = !m.device_id.is_empty()
            && m.device_id == local_device_id
            && status.last_remote_updated_at_ms > 0
            && m.updated_at_ms <= status.last_remote_updated_at_ms;
        if same_sha || same_device_not_newer {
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

    let passphrase = match decrypted_passphrase(&cfg) {
        Ok(p) => p,
        Err(e) => {
            status.last_error = e.clone();
            save_status(app, &status);
            return Err(e);
        }
    };
    let payload: CloudSyncPayload =
        match crypto::decode_envelope(&backup_bytes, passphrase.as_deref()) {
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
