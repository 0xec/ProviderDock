//! Per-profile `agent-default-model` sync & restore for `$DSH_HOME/profiles/*/cordis.patch.yml`.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use yaml_edit::{Document, Mapping, Sequence};

use super::patch::{
    ensure_backup_named, ensure_trailing_newline, restore_backup_plain, write_patch_text,
};

pub(crate) const BACKUP_KEY_PROFILES: &str = "dsh_profiles";

fn sync_profile_default_patch(
    patch_path: &Path,
    backup_root: &Path,
    profile_name: &str,
    default_provider: &str,
    default_model: &str,
) -> Result<(), String> {
    let existing = if patch_path.is_file() {
        fs::read_to_string(patch_path)
            .map_err(|e| format!("无法读取 {}：{}", patch_path.display(), e))?
    } else {
        String::new()
    };

    if existing.contains("!!js") {
        // 含 !!js 自定义表达式时不改写，避免破坏用户的动态 Cordis 配置。
        return Ok(());
    }

    let (doc_opt, seq) = if existing.trim().is_empty() {
        (None, Sequence::new())
    } else {
        let Ok(doc) = existing.parse::<Document>() else {
            return Ok(());
        };
        if let Some(seq) = doc.as_sequence() {
            (Some(doc), seq)
        } else if doc.as_scalar().is_some_and(|s| s.is_null()) {
            (None, Sequence::new())
        } else {
            return Ok(());
        }
    };

    let cfg = Mapping::new();
    cfg.set("provider", default_provider);
    cfg.set("model", default_model);

    let mut updated_existing = false;
    for item in seq.values() {
        if let Some(map) = item.as_mapping() {
            let is_default_row = map
                .get("id")
                .and_then(|v| v.as_scalar().map(|s| s.as_string()))
                .is_some_and(|s| s == "agent-default-model");
            if is_default_row {
                if let Some(existing_cfg) = map.get_mapping("config") {
                    existing_cfg.set("provider", default_provider);
                    existing_cfg.set("model", default_model);
                } else {
                    map.set("config", cfg.clone());
                }
                updated_existing = true;
                break;
            }
        }
    }
    if !updated_existing {
        let row = Mapping::new();
        row.set("id", "agent-default-model");
        row.set("config", cfg);
        seq.push(row);
    }

    ensure_backup_named(
        backup_root,
        BACKUP_KEY_PROFILES,
        &format!("{}.cordis.patch.yml", profile_name),
        patch_path,
    );
    let rendered = match doc_opt {
        Some(doc) => doc.to_string(),
        None => seq.to_string(),
    };
    write_patch_text(patch_path, &ensure_trailing_newline(rendered))
}

pub(crate) fn sync_existing_profiles_default_model(
    home: &Path,
    backup_root: &Path,
    default_provider: &str,
    default_model: &str,
) -> Result<(), String> {
    let profiles_dir = home.join("profiles");
    if !profiles_dir.is_dir() {
        return Ok(());
    }
    let Ok(rd) = fs::read_dir(&profiles_dir) else {
        return Ok(());
    };
    let mut dirs: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            if p.is_dir() {
                let name = e.file_name().to_string_lossy().to_string();
                Some((name, p))
            } else {
                None
            }
        })
        .collect();
    dirs.sort_by(|a, b| a.0.cmp(&b.0));

    for (name, dir) in dirs {
        let patch_path = dir.join("cordis.patch.yml");
        let pkg_path = dir.join("package.json");
        if patch_path.is_file() || pkg_path.is_file() {
            sync_profile_default_patch(
                &patch_path,
                backup_root,
                &name,
                default_provider,
                default_model,
            )?;
        }
    }
    Ok(())
}

pub(crate) fn strip_managed_default_model_in_profile(patch_path: &Path) -> Result<(), String> {
    if !patch_path.is_file() {
        return Ok(());
    }
    let existing = fs::read_to_string(patch_path)
        .map_err(|e| format!("无法读取 {}：{}", patch_path.display(), e))?;
    if existing.trim().is_empty() || existing.contains("!!js") {
        return Ok(());
    }
    let Ok(doc) = existing.parse::<Document>() else {
        return Ok(());
    };
    let Some(seq) = doc.as_sequence() else {
        return Ok(());
    };

    let mut indices_to_remove = Vec::new();
    for (idx, item) in seq.values().enumerate() {
        let Some(map) = item.as_mapping() else {
            continue;
        };
        let is_default_row = map
            .get("id")
            .and_then(|v| v.as_scalar().map(|s| s.as_string()))
            .is_some_and(|s| s == "agent-default-model");
        if !is_default_row {
            continue;
        }
        let is_managed = map
            .get_mapping("config")
            .and_then(|c| c.get("provider"))
            .and_then(|p| p.as_scalar().map(|s| s.as_string()))
            .is_some_and(|p| p.starts_with("providerdock"));
        if is_managed {
            indices_to_remove.push(idx);
        }
    }
    if indices_to_remove.is_empty() {
        return Ok(());
    }
    for idx in indices_to_remove.into_iter().rev() {
        seq.remove(idx);
    }

    let out = if seq.is_empty() {
        String::new()
    } else {
        ensure_trailing_newline(doc.to_string())
    };
    write_patch_text(patch_path, &out)
}

pub(crate) fn restore_profiles_at(home: &Path, backup_root: &Path) -> Result<(), String> {
    let mut restored_profiles = HashSet::new();
    let prof_bak_dir = backup_root.join(BACKUP_KEY_PROFILES);
    if prof_bak_dir.is_dir() {
        if let Ok(rd) = fs::read_dir(&prof_bak_dir) {
            for entry in rd.flatten() {
                let fname = entry.file_name().to_string_lossy().to_string();
                if let Some(profile_name) = fname.strip_suffix(".cordis.patch.yml.orig") {
                    if profile_name.is_empty()
                        || profile_name == "."
                        || profile_name == ".."
                        || profile_name.contains('/')
                        || profile_name.contains('\\')
                        || profile_name.contains('\0')
                        || !matches!(
                            Path::new(profile_name).components().collect::<Vec<_>>().as_slice(),
                            [std::path::Component::Normal(_)]
                        )
                    {
                        continue;
                    }
                    let target = home
                        .join("profiles")
                        .join(profile_name)
                        .join("cordis.patch.yml");
                    if restore_backup_plain(
                        backup_root,
                        BACKUP_KEY_PROFILES,
                        &format!("{}.cordis.patch.yml", profile_name),
                        &target,
                    )? {
                        restored_profiles.insert(profile_name.to_string());
                    }
                }
            }
        }
    }
    let profiles_dir = home.join("profiles");
    if profiles_dir.is_dir() {
        if let Ok(rd) = fs::read_dir(&profiles_dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if !p.is_dir() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                if !restored_profiles.contains(&name) {
                    strip_managed_default_model_in_profile(&p.join("cordis.patch.yml"))?;
                }
            }
        }
    }
    Ok(())
}
