//! Install, update-check, and update skills from Git repositories.

use super::fs_ops::replace_dir_safely;
use super::git::{find_skill_subpath, resolve_remote_head, run_git};
use super::meta::{
    read_meta, sanitize_repo_slug, validate_rel_subpath, validate_skill_id, write_meta,
};
use crate::paths::central_skills_dir;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub fn install_skills(items: &[Value]) -> (i32, Vec<String>) {
    let central = central_skills_dir();
    let mut installed = 0;
    let mut errors = vec![];
    let repos_root = central.join(".repos");
    let _ = std::fs::create_dir_all(&repos_root);

    for item in items {
        let source = item
            .get("source")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let mut skill_id = item
            .get("skillId")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if skill_id.is_empty() {
            skill_id = item
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
        }
        if source.is_empty() || skill_id.is_empty() {
            continue;
        }
        if let Err(e) = validate_skill_id(&skill_id) {
            errors.push(e);
            continue;
        }
        let repo_slug = match sanitize_repo_slug(&source) {
            Ok(s) => s,
            Err(e) => {
                errors.push(format!("{}: {}", skill_id, e));
                continue;
            }
        };
        let repo_dir = repos_root.join(&repo_slug);
        let repo_url = if source.starts_with("http://") || source.starts_with("https://") {
            source.clone()
        } else {
            format!("https://github.com/{}.git", source)
        };
        if !repo_dir.join(".git").exists() {
            if repo_dir.exists() {
                let _ = std::fs::remove_dir_all(&repo_dir);
            }
            let (ok, _out, err) = run_git(
                &[
                    "clone",
                    "--depth",
                    "1",
                    &repo_url,
                    &repo_dir.to_string_lossy(),
                ],
                90,
            );
            if !ok {
                errors.push(format!(
                    "{}: {}",
                    skill_id,
                    if err.is_empty() {
                        "git clone 失败".into()
                    } else {
                        err
                    }
                ));
                continue;
            }
        } else {
            let _ = run_git(
                &["-C", &repo_dir.to_string_lossy(), "pull", "--ff-only"],
                45,
            );
        }
        let subpath = find_skill_subpath(&repo_dir, &skill_id);
        if subpath.is_empty() {
            errors.push(format!("{}: 仓库中未找到 SKILL.md", skill_id));
            continue;
        }
        if let Err(e) = validate_rel_subpath(&subpath) {
            errors.push(format!("{}: {}", skill_id, e));
            continue;
        }
        let src_dir = if subpath == "." {
            repo_dir.clone()
        } else {
            repo_dir.join(&subpath)
        };
        let dst_dir = central.join(&skill_id);
        if let Err(e) = replace_dir_safely(&src_dir, &dst_dir) {
            errors.push(format!("{}: {}", skill_id, e));
            continue;
        }
        let (_, commit_sha, _) = run_git(
            &["-C", &repo_dir.to_string_lossy(), "rev-parse", "HEAD"],
            10,
        );
        write_meta(
            &dst_dir,
            &json!({
                "source": source,
                "skillId": skill_id,
                "repoDir": repo_dir.to_string_lossy(),
                "subpath": subpath,
                "commitSha": commit_sha,
            }),
        );
        installed += 1;
    }
    (installed, errors)
}

pub fn check_updates(skills: &[Value]) -> (Vec<String>, String) {
    let central = central_skills_dir();
    let mut updatable = vec![];
    let mut last_error = String::new();
    let mut fetched: Vec<PathBuf> = vec![];

    for s in skills {
        let raw_id = s.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let skill_id = match validate_skill_id(raw_id) {
            Ok(id) => id,
            Err(e) => {
                crate::logger::warn(
                    "providerdock.skills",
                    &format!("跳过非法 skill id 检查更新：{}", e),
                );
                continue;
            }
        };
        let skill_dir = central.join(skill_id);
        let mut repo_dir = PathBuf::new();
        let mut current_sha = String::new();

        if skill_dir.join(".git").exists() {
            repo_dir = skill_dir.clone();
            let (_, sha, _) = run_git(
                &["-C", &repo_dir.to_string_lossy(), "rev-parse", "HEAD"],
                10,
            );
            current_sha = sha;
        } else {
            let meta = read_meta(&skill_dir);
            let meta_repo = meta
                .get("repoDir")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if !meta_repo.is_empty() && Path::new(&meta_repo).join(".git").exists() {
                repo_dir = PathBuf::from(meta_repo);
                current_sha = meta
                    .get("commitSha")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if current_sha.is_empty() {
                    let (_, sha, _) = run_git(
                        &["-C", &repo_dir.to_string_lossy(), "rev-parse", "HEAD"],
                        10,
                    );
                    current_sha = sha;
                }
            }
        }
        if repo_dir.as_os_str().is_empty() {
            continue;
        }
        if !fetched.contains(&repo_dir) {
            let (ok, _o, err) =
                run_git(&["-C", &repo_dir.to_string_lossy(), "fetch", "origin"], 30);
            if !ok {
                last_error = err;
                continue;
            }
            fetched.push(repo_dir.clone());
        }
        let remote_sha = resolve_remote_head(&repo_dir);
        if !remote_sha.is_empty() && !current_sha.is_empty() && remote_sha != current_sha {
            updatable.push(skill_id.to_string());
        }
    }
    (updatable, last_error)
}

pub fn update_skills(skill_ids: &[String]) -> (i32, Vec<String>) {
    let central = central_skills_dir();
    let mut updated = 0;
    let mut errors = vec![];
    for skill_id in skill_ids {
        let valid_id = match validate_skill_id(skill_id) {
            Ok(id) => id,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        let skill_dir = central.join(valid_id);
        if skill_dir.join(".git").exists() {
            let (ok, _o, err) = run_git(
                &["-C", &skill_dir.to_string_lossy(), "pull", "--ff-only"],
                45,
            );
            if ok {
                updated += 1;
            } else {
                errors.push(format!("{}: {}", valid_id, err));
            }
            continue;
        }
        let meta = read_meta(&skill_dir);
        let repo_dir = meta
            .get("repoDir")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let subpath = meta
            .get("subpath")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if repo_dir.is_empty() || !Path::new(&repo_dir).join(".git").exists() {
            errors.push(format!("{}: 找不到关联的 Git 仓库", valid_id));
            continue;
        }
        if let Err(e) = validate_rel_subpath(&subpath) {
            errors.push(format!("{}: {}", valid_id, e));
            continue;
        }
        let (ok, _o, err) = run_git(&["-C", &repo_dir, "pull", "--ff-only"], 45);
        if !ok {
            errors.push(format!("{}: {}", valid_id, err));
            continue;
        }
        let src_dir = if subpath.is_empty() || subpath == "." {
            PathBuf::from(&repo_dir)
        } else {
            PathBuf::from(&repo_dir).join(&subpath)
        };
        if !src_dir.exists() {
            errors.push(format!("{}: 仓库中已不存在对应子目录", valid_id));
            continue;
        }
        if let Err(e) = replace_dir_safely(&src_dir, &skill_dir) {
            errors.push(format!("{}: {}", valid_id, e));
            continue;
        }
        let (_, sha, _) = run_git(&["-C", &repo_dir, "rev-parse", "HEAD"], 10);
        let mut next = meta;
        next["commitSha"] = json!(sha);
        write_meta(&skill_dir, &next);
        updated += 1;
    }
    (updated, errors)
}
