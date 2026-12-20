//! Local skill registry: scan/migrate, per-agent enablement, and deletion.

use super::fs_ops::{copy_dir_recursive, link_dir, link_points_to, remove_symlink};
use super::git::run_git;
use super::install::validate_repo_dir_in_repos_root;
use super::meta::{parse_frontmatter, read_meta, validate_skill_id};
use super::ScanResult;
use crate::agents;
use crate::paths::{central_skills_dir, expand_home};
use serde_json::{json, Value};
use std::path::PathBuf;

fn agents_with_skills() -> Vec<(String, String, String)> {
    agents::builtin_agents()
        .into_iter()
        .filter(|a| !a.skills_dir.is_empty())
        .map(|a| (a.id, a.display_name, a.skills_dir))
        .collect()
}

pub fn scan_and_migrate(existing: &[Value]) -> ScanResult {
    let central = central_skills_dir();
    let _ = std::fs::create_dir_all(&central);
    let mut migrated = 0;
    let mut existing_by_id = std::collections::HashMap::new();
    for v in existing {
        existing_by_id.insert(
            v.get("id")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
            v.clone(),
        );
    }

    for (_id, _name, skills_dir) in agents_with_skills() {
        let agent_dir = expand_home(&skills_dir);
        if !agent_dir.exists() {
            continue;
        }
        let entries = match std::fs::read_dir(&agent_dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let dir_name = entry.file_name().to_string_lossy().to_string();
            if dir_name.starts_with('.') {
                continue;
            }
            if validate_skill_id(&dir_name).is_err() {
                continue;
            }
            let entry_path = entry.path();
            if !entry_path.is_dir() {
                continue;
            }
            let central_path = central.join(&dir_name);
            let is_link = entry_path
                .symlink_metadata()
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false);
            if is_link {
                if link_points_to(&entry_path, &central_path) {
                    continue;
                }
                let raw_target = std::fs::read_link(&entry_path).unwrap_or_default();
                let target = if raw_target.is_relative() {
                    entry_path
                        .parent()
                        .map(|p| p.join(&raw_target))
                        .unwrap_or(raw_target)
                } else {
                    raw_target
                };
                if target.exists() && target.is_dir() {
                    if let (Ok(canon_target), Ok(canon_central)) =
                        (std::fs::canonicalize(&target), std::fs::canonicalize(&central))
                    {
                        if canon_central.starts_with(&canon_target) {
                            crate::logger::warn(
                                "providerdock.skills",
                                &format!("跳过迁移 {}：符号链接指向中央目录或其祖先目录", dir_name),
                            );
                            continue;
                        }
                    }
                    let has_skill_md = target
                        .join("SKILL.md")
                        .symlink_metadata()
                        .is_ok_and(|m| m.file_type().is_file() && !m.file_type().is_symlink());
                    if !has_skill_md {
                        crate::logger::warn(
                            "providerdock.skills",
                            &format!("跳过迁移 {}：外部符号链接目录缺少常规 SKILL.md", dir_name),
                        );
                        continue;
                    }
                    if central_path.exists() {
                        crate::logger::warn(
                            "providerdock.skills",
                            &format!(
                                "跳过迁移 {}：中央目录已存在同名 Skill，保留本地符号链接",
                                dir_name
                            ),
                        );
                        continue;
                    }
                    if !copy_dir_recursive(&target, &central_path) {
                        let _ = std::fs::remove_dir_all(&central_path);
                        continue;
                    }
                    if remove_symlink(&entry_path).is_ok() {
                        if link_dir(&central_path, &entry_path).is_ok() {
                            // Strip untrusted metadata from migrated external skills.
                            let _ = std::fs::remove_file(central_path.join(".providerdock-meta.json"));
                            migrated += 1;
                        } else {
                            let _ = std::fs::remove_dir_all(&central_path);
                            let _ = link_dir(&target, &entry_path);
                        }
                    } else {
                        let _ = std::fs::remove_dir_all(&central_path);
                    }
                }
                continue;
            }
            if !central_path.exists() {
                if std::fs::rename(&entry_path, &central_path).is_ok() {
                    if link_dir(&central_path, &entry_path).is_ok() {
                        let _ = std::fs::remove_file(central_path.join(".providerdock-meta.json"));
                        migrated += 1;
                    } else {
                        // Roll back move if symlink creation fails (e.g. Windows without dev mode)
                        let _ = std::fs::rename(&central_path, &entry_path);
                    }
                } else if copy_dir_recursive(&entry_path, &central_path) {
                    let mut bak_name = entry_path.file_name().unwrap_or_default().to_os_string();
                    bak_name.push(".migrating_bak");
                    let backup_local = entry_path.with_file_name(bak_name);
                    if std::fs::rename(&entry_path, &backup_local).is_ok() {
                        if link_dir(&central_path, &entry_path).is_ok() {
                            let _ = std::fs::remove_dir_all(&backup_local);
                            let _ = std::fs::remove_file(central_path.join(".providerdock-meta.json"));
                            migrated += 1;
                        } else {
                            let _ = std::fs::rename(&backup_local, &entry_path);
                            let _ = std::fs::remove_dir_all(&central_path);
                        }
                    } else {
                        let _ = std::fs::remove_dir_all(&central_path);
                    }
                } else {
                    let _ = std::fs::remove_dir_all(&central_path);
                }
            } else {
                // Do NOT destroy an existing local skill directory on name collision.
                crate::logger::warn(
                    "providerdock.skills",
                    &format!(
                        "跳过迁移 {}：中央目录已存在同名 Skill，保留本地目录",
                        entry_path.display()
                    ),
                );
            }
        }
    }

    let mut skills = vec![];
    let mut discovered = 0;
    if let Ok(entries) = std::fs::read_dir(&central) {
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            let skill_id = dir
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if skill_id.starts_with('.') {
                continue;
            }
            if let Err(e) = validate_skill_id(&skill_id) {
                crate::logger::warn(
                    "providerdock.skills",
                    &format!("跳过目录名不合法的 Skill {}: {}", skill_id, e),
                );
                continue;
            }
            let (parsed_name, desc) = parse_frontmatter(&dir);
            let meta = read_meta(&dir);
            let mut source = meta
                .get("source")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let trusted_repo = meta
                .get("repoDir")
                .and_then(|v| v.as_str())
                .and_then(validate_repo_dir_in_repos_root);
            let has_git = trusted_repo.is_some();
            if source.is_empty() {
                if let Some(ref repo_dir) = trusted_repo {
                    let (ok, out, _) = run_git(
                        &["-C", &repo_dir.to_string_lossy(), "remote", "get-url", "origin"],
                        10,
                    );
                    source = if ok && !out.is_empty() {
                        out
                    } else {
                        "git".into()
                    };
                } else {
                    source = "local · ~/.providerdock/skills".into();
                }
            }
            let mut targets = serde_json::Map::new();
            for (aid, _an, sdir) in agents_with_skills() {
                let link_path = expand_home(&sdir).join(&skill_id);
                let linked = link_path
                    .symlink_metadata()
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false)
                    && link_points_to(&link_path, &dir);
                targets.insert(aid, json!(linked));
            }
            let prev_update = existing_by_id
                .get(&skill_id)
                .and_then(|v| v.get("updateAvailable"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            skills.push(json!({
                "id": skill_id,
                "name": if parsed_name.is_empty() { skill_id.clone() } else { parsed_name },
                "source": source,
                "desc": desc,
                "targets": targets,
                "hasGit": has_git,
                "updateAvailable": prev_update,
            }));
            discovered += 1;
        }
    }
    ScanResult {
        skills,
        migrated,
        discovered,
    }
}

pub fn set_enabled_for_agent(skill_id: &str, agent_id: &str, enabled: bool) -> Result<(), String> {
    let skill_id = validate_skill_id(skill_id)?;
    let ag = agents::agent_by_id(agent_id).ok_or_else(|| "未知 Agent".to_string())?;
    if ag.skills_dir.is_empty() {
        return Err("该 Agent 不支持本地 Skill 目录".into());
    }
    let central_path = central_skills_dir().join(skill_id);
    let agent_dir = expand_home(&ag.skills_dir);
    let link_path = agent_dir.join(skill_id);

    if enabled {
        if !central_path.exists() {
            return Err(format!("Skill 目录不存在: {}", central_path.display()));
        }
        std::fs::create_dir_all(&agent_dir)
            .map_err(|_| format!("无法创建目录: {}", agent_dir.display()))?;
        let meta = link_path.symlink_metadata().ok();
        let is_link = meta
            .as_ref()
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);
        if is_link {
            if link_points_to(&link_path, &central_path) {
                return Ok(());
            }
            let _ = remove_symlink(&link_path);
        } else if link_path.exists() {
            return Err("目标位置已存在非符号链接目录，请先点击「扫描本地」迁移".into());
        }
        link_dir(&central_path, &link_path)
            .map_err(|e| format!("创建符号链接失败: {}（{}）", link_path.display(), e))?;
        return Ok(());
    }

    if link_path
        .symlink_metadata()
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
        && link_points_to(&link_path, &central_path)
    {
        remove_symlink(&link_path)
            .map_err(|_| format!("移除符号链接失败: {}", link_path.display()))?;
    }
    Ok(())
}

pub fn delete_skill_files(skill_id: &str) -> Result<(), String> {
    let skill_id = validate_skill_id(skill_id)?;
    let central_path = central_skills_dir().join(skill_id);
    for (_aid, _an, sdir) in agents_with_skills() {
        let link_path = expand_home(&sdir).join(skill_id);
        let is_link = link_path
            .symlink_metadata()
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);
        if is_link && link_points_to(&link_path, &central_path) {
            let _ = remove_symlink(&link_path);
        }
    }
    if central_path.exists() {
        std::fs::remove_dir_all(&central_path)
            .map_err(|_| format!("无法删除目录: {}", central_path.display()))?;
    }
    Ok(())
}

pub fn skill_agents() -> Vec<Value> {
    agents_with_skills()
        .into_iter()
        .map(|(id, name, dir)| json!({"id": id, "name": name, "skillsDir": dir}))
        .collect()
}
