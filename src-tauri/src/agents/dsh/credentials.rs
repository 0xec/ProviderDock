//! Comment-preserving `.credentials.yaml` management and `0o600` atomic IO for DSH.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use yaml_edit::{Document, Mapping};

use super::patch::{backup_path_in, ensure_trailing_newline};
use crate::agents::config_io::remove_file_if_exists;

pub(crate) const BACKUP_KEY_CREDS: &str = "dsh_creds";
pub(crate) const GATEWAY_API_KEY_ENV: &str = "PROVIDERDOCK_GATEWAY_API_KEY";
pub(crate) const MANAGED_CRED_PREFIX: &str = "PROVIDERDOCK_";

fn is_valid_posix_credential_ref(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(crate) fn write_atomic_owner_only(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        #[cfg(unix)]
        let existed = parent.exists();
        fs::create_dir_all(parent)
            .map_err(|e| format!("创建目录失败：{} ({})", parent.display(), e))?;
        #[cfg(unix)]
        if !existed {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }

    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let file_name = path
            .file_name()
            .map(|f| f.to_string_lossy().to_string())
            .unwrap_or_else(|| ".credentials.yaml".to_string());
        let tmp = path.with_file_name(format!(".{}.{}.tmp", file_name, std::process::id()));
        let _ = fs::remove_file(&tmp);
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("创建临时凭据文件失败：{} ({})", tmp.display(), e))?;
        file.write_all(bytes)
            .map_err(|e| format!("写入临时凭据文件失败：{} ({})", tmp.display(), e))?;
        drop(file);
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("设置凭据权限失败：{} ({})", tmp.display(), e))?;
        fs::rename(&tmp, path)
            .map_err(|e| format!("替换凭据文件失败：{} ({})", path.display(), e))?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("设置凭据权限失败：{} ({})", path.display(), e))?;
        Ok(())
    }

    #[cfg(not(unix))]
    {
        crate::util::write_atomic(path, bytes)
            .map_err(|e| format!("原子写入失败：{} ({})", path.display(), e))
    }
}

pub(crate) fn restore_credentials_backup(backup_root: &Path, creds_path: &Path) -> Result<bool, String> {
    let bak = backup_path_in(backup_root, BACKUP_KEY_CREDS, ".credentials.yaml");
    if !bak.is_file() {
        return Ok(false);
    }
    let bytes = fs::read(&bak).map_err(|e| format!("无法读取备份：{} ({})", bak.display(), e))?;
    write_atomic_owner_only(creds_path, &bytes)?;
    Ok(true)
}

/// 原地更新 `.credentials.yaml`：通过 `yaml-edit` 保留用户手写注释、`refs`、`records`
/// 与外来顶级键，支持旧版平铺格式自动迁移，并拒绝非法 YAML 以免误清凭据。
pub(crate) fn update_credentials_yaml(
    existing: &str,
    managed_refs: &BTreeMap<String, String>,
) -> Result<Option<String>, String> {
    let doc = if existing.trim().is_empty() {
        let d = Document::new_mapping();
        d.set("version", 1_i64);
        d
    } else {
        let parsed: Document = existing
            .parse()
            .map_err(|e| format!(".credentials.yaml YAML 解析失败：{}", e))?;
        let Some(root) = parsed.as_mapping() else {
            return Err(".credentials.yaml 根节点必须为 YAML 映射".to_string());
        };
        if !root.contains_key("version") {
            let migrated_refs = Mapping::new();
            for (k_node, v_node) in root.iter() {
                let Some(key_scalar) = k_node.as_scalar() else {
                    return Err(".credentials.yaml 包含非字符串凭据引用名".to_string());
                };
                let key_str = key_scalar.as_string();
                if !is_valid_posix_credential_ref(&key_str) {
                    return Err(format!(
                        ".credentials.yaml 包含非法凭据引用名：{}",
                        key_str
                    ));
                }
                let Some(val_scalar) = v_node.as_scalar() else {
                    return Err(format!(
                        ".credentials.yaml 中 {} 的值必须为非空字符串",
                        key_str
                    ));
                };
                let val_str = val_scalar.as_string();
                if val_str.is_empty() || val_scalar.is_null() {
                    return Err(format!(
                        ".credentials.yaml 中 {} 的值不能为空字符串",
                        key_str
                    ));
                }
                migrated_refs.set(key_str.as_str(), val_str.as_str());
            }
            let migrated = Document::new_mapping();
            migrated.set("version", 1_i64);
            if !migrated_refs.is_empty() {
                migrated.set("refs", migrated_refs);
            }
            migrated
        } else {
            let ver_ok = root
                .get("version")
                .and_then(|v| v.to_i64())
                .map(|v| v == 1)
                .unwrap_or(false);
            if !ver_ok {
                return Err(".credentials.yaml 仅支持 version: 1".to_string());
            }
            parsed
        }
    };

    let root = doc
        .as_mapping()
        .ok_or_else(|| ".credentials.yaml 根节点必须为 YAML 映射".to_string())?;

    let mut attach_refs_after = false;
    let refs_map = match root.get("refs") {
        None => {
            attach_refs_after = true;
            Mapping::new()
        }
        Some(node) if node.as_scalar().is_some_and(|s| s.is_null()) => {
            attach_refs_after = true;
            Mapping::new()
        }
        Some(node) => {
            let m = node
                .as_mapping()
                .cloned()
                .ok_or_else(|| ".credentials.yaml 的 refs 字段必须为 YAML 映射".to_string())?;
            if m.is_empty() && m.to_string().trim() == "{}" {
                attach_refs_after = true;
                Mapping::new()
            } else {
                m
            }
        }
    };

    let managed_existing: Vec<String> = refs_map
        .keys()
        .filter_map(|k| k.as_scalar().map(|s| s.as_string()))
        .filter(|s| s.starts_with(MANAGED_CRED_PREFIX))
        .collect();
    for k in managed_existing {
        refs_map.remove(k.as_str());
    }

    for (k, v) in managed_refs {
        if !v.is_empty() && is_valid_posix_credential_ref(k) {
            refs_map.set(k.as_str(), v.as_str());
        }
    }

    if refs_map.is_empty() {
        root.remove("refs");
    } else if attach_refs_after {
        root.set("refs", refs_map);
    }

    let has_content = root
        .keys()
        .filter_map(|k| k.as_scalar().map(|s| s.as_string()))
        .any(|k| k != "version");
    if !has_content {
        return Ok(None);
    }

    Ok(Some(ensure_trailing_newline(doc.to_string())))
}

pub(crate) fn strip_providerdock_credentials(creds_path: &Path) -> Result<(), String> {
    if !creds_path.is_file() {
        return Ok(());
    }
    let existing = fs::read_to_string(creds_path)
        .map_err(|e| format!("无法读取 {}：{}", creds_path.display(), e))?;
    match update_credentials_yaml(&existing, &BTreeMap::new())? {
        None => remove_file_if_exists(creds_path),
        Some(updated) => write_atomic_owner_only(creds_path, updated.as_bytes()),
    }
}
