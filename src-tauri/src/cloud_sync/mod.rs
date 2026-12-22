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
pub mod s3;
pub mod skills_archive;
pub mod sync;

#[cfg(test)]
mod tests;

pub use backend::StorageBackend;
pub use background::spawn_background_loops;
pub use config::{
    clear_provider_status, is_synced_setting_key, load_config, load_provider_status,
    load_provider_statuses, save_config, save_provider_status, save_status, CloudSyncConfig,
    CloudSyncStatus, ProviderCommonConfig, S3Config, DEFAULT_PROFILE, DEFAULT_S3_ROOT_DIR,
    DEFAULT_SYNC_INTERVAL_SECONDS, MIN_SYNC_INTERVAL_SECONDS, SETTINGS_KEY_CONFIG,
    SETTINGS_KEY_PROVIDER_STATUSES, SETTINGS_KEY_STATUS,
};
pub use sync::{download_now, upload_now, DownloadOutcome};
