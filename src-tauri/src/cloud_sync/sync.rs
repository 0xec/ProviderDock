//! Upload/download orchestration, including the syncing guard and status updates.

use super::apply::apply_remote_payload;
use super::backend::StorageBackend;
use super::config::{
    decrypted_passphrase, ensure_device_id, load_config, load_provider_status, now_display_time,
    save_provider_status, BACKUP_FILENAME, META_FILENAME,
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
    let export_app = app.clone();
    let export_dev = device_id.clone();
    let (payload, content_sha) =
        tokio::task::spawn_blocking(move || export_local_payload(&export_app, &export_dev))
            .await
            .map_err(|e| format!("导出任务异常: {}", e))??;

    let mut status = load_provider_status(app, &cfg.provider);
    if skip_if_unchanged
        && !status.last_synced_content_sha.is_empty()
        && status.last_synced_content_sha == content_sha
    {
        return Ok("✓ 本地配置与上次同步一致，无需重复上传".into());
    }

    // For automatic background uploads, check remote meta first so a newly linked
    // device or a device behind remote never silently overwrites newer cloud data.
    if skip_if_unchanged {
        match backend.read_file(META_FILENAME).await {
            Ok(Some(remote_meta_bytes)) => {
                match serde_json::from_slice::<CloudSyncMeta>(&remote_meta_bytes) {
                    Ok(remote_meta) => {
                        let unlinked = status.last_synced_content_sha.is_empty();
                        let remote_changed_by_other = !unlinked
                            && remote_meta.content_sha256 != status.last_synced_content_sha
                            && remote_meta.device_id != device_id;
                        if unlinked || remote_changed_by_other {
                            let msg = "检测到云端已有其他备份，已跳过自动上传以防覆盖；请手动点击「从云端下载」或「上传到云端」".to_string();
                            status.last_error = msg.clone();
                            save_provider_status(app, &cfg.provider, &status);
                            return Err(msg);
                        }
                    }
                    Err(e) => {
                        let msg = format!("自动上传前解析云端清单失败，已跳过上传以防覆盖: {}", e);
                        status.last_error = msg.clone();
                        save_provider_status(app, &cfg.provider, &status);
                        return Err(msg);
                    }
                }
            }
            Ok(None) => {}
            Err(e) => {
                let msg = format!("自动上传前检查云端清单失败，已跳过上传: {}", e);
                status.last_error = msg.clone();
                save_provider_status(app, &cfg.provider, &status);
                return Err(msg);
            }
        }
    }

    let passphrase = match decrypted_passphrase(&cfg) {
        Ok(p) => p,
        Err(e) => {
            status.last_error = e.clone();
            save_provider_status(app, &cfg.provider, &status);
            return Err(e);
        }
    };
    let is_encrypted = passphrase.is_some();
    let payload_for_encode = payload.clone();
    let backup_bytes = match tokio::task::spawn_blocking(move || {
        crypto::encode_envelope(&payload_for_encode, passphrase.as_deref())
    })
    .await
    .map_err(|e| format!("编码任务异常: {}", e))?
    {
        Ok(b) => b,
        Err(e) => {
            status.last_error = e.clone();
            save_provider_status(app, &cfg.provider, &status);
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
        encrypted: is_encrypted,
        counts: CloudSyncPayloadCounts {
            subscriptions: payload.subscriptions.len(),
            agent_plans: payload.agent_plans.len(),
            mcp_servers: payload.mcp_servers.len(),
            skills: payload.skills.len(),
        },
    };
    let meta_bytes =
        serde_json::to_vec_pretty(&meta).map_err(|e| format!("序列化云端清单失败: {}", e))?;

    // Keep the previously published backup so a failed meta.json publish can roll
    // back instead of leaving a backup that no longer matches the remote meta hash.
    let previous_backup = backend.read_file(BACKUP_FILENAME).await.ok().flatten();
    if let Err(e) = backend.write_file(BACKUP_FILENAME, backup_bytes).await {
        status.last_error = e.clone();
        save_provider_status(app, &cfg.provider, &status);
        return Err(e);
    }
    if let Err(e) = backend.write_file(META_FILENAME, meta_bytes).await {
        if let Some(prev) = previous_backup {
            if let Err(rb_err) = backend.write_file(BACKUP_FILENAME, prev).await {
                crate::logger::warn(
                    "providerdock.cloud_sync",
                    &format!("回滚云端备份失败: {}", rb_err),
                );
            }
        }
        status.last_error = e.clone();
        save_provider_status(app, &cfg.provider, &status);
        return Err(e);
    }

    let now_str = now_display_time();
    status.last_sync_at = now_str.clone();
    status.last_check_at = now_str;
    status.last_direction = "upload".to_string();
    status.last_error.clear();
    status.last_synced_content_sha = content_sha;
    status.last_remote_updated_at_ms = meta.updated_at_ms;
    save_provider_status(app, &cfg.provider, &status);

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
    let mut status = load_provider_status(app, &cfg.provider);
    let now_str = now_display_time();
    status.last_check_at = now_str.clone();

    let meta_opt = match backend.read_file(META_FILENAME).await {
        Ok(m) => m,
        Err(e) => {
            status.last_error = e.clone();
            save_provider_status(app, &cfg.provider, &status);
            return Err(e);
        }
    };

    let meta: Option<CloudSyncMeta> = match meta_opt {
        Some(bytes) => match serde_json::from_slice::<CloudSyncMeta>(&bytes) {
            Ok(m) => Some(m),
            Err(e) => {
                let err = format!("解析云端清单 meta.json 失败: {}", e);
                status.last_error = err.clone();
                save_provider_status(app, &cfg.provider, &status);
                return Err(err);
            }
        },
        None => None,
    };

    if only_if_newer {
        let Some(ref m) = meta else {
            status.last_error.clear();
            save_provider_status(app, &cfg.provider, &status);
            return Ok(DownloadOutcome::NoRemoteBackup);
        };
        // Only identical content is UpToDate. Peer clocks are untrusted: a remote
        // backup with a different content hash must not be skipped just because its
        // timestamp is older than one we observed before (clock skew).
        let same_sha = !status.last_synced_content_sha.is_empty()
            && m.content_sha256 == status.last_synced_content_sha;
        if same_sha {
            status.last_error.clear();
            save_provider_status(app, &cfg.provider, &status);
            return Ok(DownloadOutcome::UpToDate);
        }
        // Avoid silently clobbering unsynced local edits on automatic pull.
        if !status.last_synced_content_sha.is_empty() {
            let check_app = app.clone();
            let local_dev = ensure_device_id(app);
            let export_res = tokio::task::spawn_blocking(move || {
                export_local_payload(&check_app, &local_dev)
            })
            .await;
            match export_res {
                Ok(Ok((_, local_sha))) => {
                    if local_sha != status.last_synced_content_sha {
                        let msg = "本地存在未同步修改且云端有更新，已跳过自动拉取；请手动下载或上传以确认覆盖".to_string();
                        status.last_error = msg.clone();
                        save_provider_status(app, &cfg.provider, &status);
                        return Err(msg);
                    }
                }
                Ok(Err(e)) => {
                    let msg = format!("自动拉取前校验本地状态失败，已跳过覆盖: {}", e);
                    status.last_error = msg.clone();
                    save_provider_status(app, &cfg.provider, &status);
                    return Err(msg);
                }
                Err(e) => {
                    let msg = format!("自动拉取前校验任务异常，已跳过覆盖: {}", e);
                    status.last_error = msg.clone();
                    save_provider_status(app, &cfg.provider, &status);
                    return Err(msg);
                }
            }
        }
    }

    let Some(meta) = meta else {
        let err = "云端缺少 meta.json 清单，已拒绝应用未经校验的备份".to_string();
        status.last_error = err.clone();
        save_provider_status(app, &cfg.provider, &status);
        return Err(err);
    };

    let passphrase = match decrypted_passphrase(&cfg) {
        Ok(p) => p,
        Err(e) => {
            status.last_error = e.clone();
            save_provider_status(app, &cfg.provider, &status);
            return Err(e);
        }
    };

    if passphrase.is_some() && !meta.encrypted {
        let err =
            "云端清单标记为明文备份，但本地已配置「云数据加密密钥」，已拒绝降级下载".to_string();
        status.last_error = err.clone();
        save_provider_status(app, &cfg.provider, &status);
        return Err(err);
    }

    let backup_bytes = match backend.read_file(BACKUP_FILENAME).await {
        Ok(Some(b)) => b,
        Ok(None) => {
            let err = "云端暂无可用备份".to_string();
            if !only_if_newer {
                status.last_error = err.clone();
            }
            save_provider_status(app, &cfg.provider, &status);
            return if only_if_newer {
                Ok(DownloadOutcome::NoRemoteBackup)
            } else {
                Err(err)
            };
        }
        Err(e) => {
            status.last_error = e.clone();
            save_provider_status(app, &cfg.provider, &status);
            return Err(e);
        }
    };

    let payload: CloudSyncPayload = match tokio::task::spawn_blocking(move || {
        crypto::decode_envelope(&backup_bytes, passphrase.as_deref())
    })
    .await
    .map_err(|e| format!("解码任务异常: {}", e))?
    {
        Ok(p) => p,
        Err(e) => {
            status.last_error = e.clone();
            save_provider_status(app, &cfg.provider, &status);
            return Err(e);
        }
    };

    let computed_sha = compute_payload_content_sha256(&payload);
    if meta.content_sha256.is_empty() || meta.content_sha256 != computed_sha {
        let err = "云端备份内容校验哈希缺失或与 meta.json 不一致，已中止应用".to_string();
        status.last_error = err.clone();
        save_provider_status(app, &cfg.provider, &status);
        return Err(err);
    }
    let remote_ts = meta.updated_at_ms;

    let apply_app = app.clone();
    let payload_for_apply = payload;
    let warnings = match tokio::task::spawn_blocking(move || {
        apply_remote_payload(&apply_app, &payload_for_apply)
    })
    .await
    .map_err(|e| format!("应用任务异常: {}", e))?
    {
        Ok(w) => w,
        Err(e) => {
            status.last_error = e.clone();
            save_provider_status(app, &cfg.provider, &status);
            return Err(e);
        }
    };

    status.last_sync_at = now_display_time();
    status.last_check_at = status.last_sync_at.clone();
    status.last_direction = "download".to_string();
    status.last_error.clear();
    status.last_synced_content_sha = computed_sha;
    status.last_remote_updated_at_ms = remote_ts;
    save_provider_status(app, &cfg.provider, &status);

    Ok(DownloadOutcome::Applied { warnings })
}
