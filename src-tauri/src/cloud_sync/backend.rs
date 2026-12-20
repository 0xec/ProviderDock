//! Storage backend dispatch for S3 and iCloud.

use super::config::{CloudSyncConfig, DEFAULT_S3_ROOT_DIR};
use super::{icloud, s3};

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
                let sk = crate::crypto::decrypt_checked(&cfg.s3.secret_access_key_enc)?;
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
