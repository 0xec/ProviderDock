//! Background pull and debounced auto-upload loops.

use super::config::{load_config, MIN_SYNC_INTERVAL_SECONDS};
use super::icloud;
use super::sync::{download_now, upload_now, DownloadOutcome};
use crate::state::AppState;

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
                crate::logger::warn(
                    "providerdock.sync",
                    &format!("启动定时云同步检查失败: {}", e),
                );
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
