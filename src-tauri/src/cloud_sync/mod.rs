//! 云同步核心：模块入口、运行时状态与公开 API 重导出。
//!
//! 配置在 `config`，载荷构建在 `payload`，远端应用在 `apply`，存储后端分派在
//! `backend`，上传/下载编排在 `sync`，后台循环在 `background`。

pub mod apply;
pub mod backend;
pub mod background;
pub mod config;
pub mod crypto;
pub mod icloud;
pub mod payload;
pub mod plugins;
pub mod s3;
pub mod skills_archive;
pub mod sync;

#[cfg(test)]
mod tests;

pub use backend::StorageBackend;
pub use background::spawn_background_loops;
pub use config::{
    is_synced_setting_key, load_config, load_status, save_config, save_status, CloudSyncConfig,
    CloudSyncStatus, S3Config, DEFAULT_PROFILE, DEFAULT_S3_ROOT_DIR, MIN_SYNC_INTERVAL_SECONDS,
    SETTINGS_KEY_CONFIG, SETTINGS_KEY_STATUS,
};
pub use sync::{download_now, upload_now, DownloadOutcome};

use std::sync::atomic::{AtomicBool, Ordering};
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
        self.config_changed.notify_waiters();
    }

    pub fn is_syncing(&self) -> bool {
        self.syncing.load(Ordering::SeqCst)
    }
}
