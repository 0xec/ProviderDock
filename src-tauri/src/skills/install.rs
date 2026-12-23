//! Install, update-check, and update skills from Git repositories.

use super::fs_ops::replace_dir_safely;
use super::git::{find_skill_subpath, has_no_symlink_components, resolve_remote_head, run_git};
use super::meta::{
    read_meta, sanitize_repo_slug, validate_rel_subpath, validate_skill_id, write_meta,
};
use crate::paths::central_skills_dir;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn validate_clone_url(source: &str) -> Result<String, String> {
    let trimmed = source.trim();
    if trimmed.starts_with("https://")
        || trimmed.starts_with("http://")
        || trimmed.starts_with("git://")
    {
        let parsed = reqwest::Url::parse(trimmed)
            .map_err(|e| format!("非法的仓库 URL: {}", e))?;
        if !matches!(parsed.scheme(), "http" | "https" | "git")
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return Err("仓库地址仅支持不含凭据的 http(s):// 或 git:// URL".into());
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| "仓库 URL 缺少主机名".to_string())?;
        // LAN/internal git servers (self-hosted GitLab/Gitea) are legitimate
        // clone sources, so hosts are deliberately NOT checked against private
        // IP ranges here; plain `http://` is allowed for local-network hosts
        // while public repositories must use https, and `git://` is permitted
        // for read-only git daemon endpoints. The git subprocess hardening in
        // `run_git` (protocol allowlist, no credentials in the URL, disabled
        // hooks/system config/redirects, output caps, process-group kill)
        // remains the security boundary for cloned content.
        if parsed.scheme() == "http" && !crate::net_guard::is_local_network_host(host) {
            return Err("内网或本地仓库允许 http://，公网仓库必须使用 https://".into());
        }
        return Ok(parsed.to_string());
    }
    if trimmed.contains("://") {
        return Err("仅支持 http(s)://、git:// 或 owner/repo 格式的仓库来源".into());
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.len() != 2
        || parts.iter().any(|p| {
            p.is_empty()
                || p.starts_with('-')
                || p.starts_with('.')
                || !p
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        })
    {
        return Err(format!("非法的仓库来源: {}", source));
    }
    Ok(format!("https://github.com/{}/{}.git", parts[0], parts[1]))
}

pub(super) fn validate_repo_dir_in_repos_root(meta_repo: &str) -> Option<PathBuf> {
    if meta_repo.is_empty() {
        return None;
    }
    let repos_root = std::fs::canonicalize(central_skills_dir().join(".repos")).ok()?;
    let candidate = PathBuf::from(meta_repo);
    let sym = candidate.symlink_metadata().ok()?;
    if sym.file_type().is_symlink() || !sym.file_type().is_dir() {
        return None;
    }
    let canon = std::fs::canonicalize(&candidate).ok()?;
    if canon.parent() != Some(repos_root.as_path()) {
        return None;
    }
    if !canon.join(".git").is_dir() {
        return None;
    }
    Some(canon)
}

fn verify_safe_skill_src(repo_dir: &Path, subpath: &str) -> Result<PathBuf, String> {
    validate_rel_subpath(subpath)?;
    let src_dir = if subpath.is_empty() || subpath == "." {
        repo_dir.to_path_buf()
    } else {
        repo_dir.join(subpath)
    };
    if !has_no_symlink_components(repo_dir, &src_dir) {
        return Err("检测到符号链接路径，已拒绝复制以防越界".into());
    }
    let canon_repo = std::fs::canonicalize(repo_dir)
        .map_err(|e| format!("无法解析仓库路径: {}", e))?;
    let canon_src = std::fs::canonicalize(&src_dir)
        .map_err(|e| format!("无法解析 Skill 源路径: {}", e))?;
    if !canon_src.starts_with(&canon_repo) {
        return Err("Skill 源路径超出仓库根目录，已拒绝复制".into());
    }
    Ok(canon_src)
}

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
        let repo_url = match validate_clone_url(&source) {
            Ok(u) => u,
            Err(e) => {
                errors.push(format!("{}: {}", skill_id, e));
                continue;
            }
        };
        let repo_slug = match sanitize_repo_slug(&repo_url) {
            Ok(s) => s,
            Err(e) => {
                errors.push(format!("{}: {}", skill_id, e));
                continue;
            }
        };
        let repo_dir = repos_root.join(&repo_slug);
        let reuse_repo = if repo_dir.join(".git").exists() {
            let (ok, origin, _) = run_git(
                &["-C", &repo_dir.to_string_lossy(), "remote", "get-url", "origin"],
                10,
            );
            ok && origin.trim() == repo_url
        } else {
            false
        };
        if !reuse_repo {
            if repo_dir.symlink_metadata().is_ok() {
                let _ = std::fs::remove_dir_all(&repo_dir);
            }
            let (ok, _out, err) = run_git(
                &[
                    "clone",
                    "--depth",
                    "1",
                    "--",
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
        let src_dir = match verify_safe_skill_src(&repo_dir, &subpath) {
            Ok(p) => p,
            Err(e) => {
                errors.push(format!("{}: {}", skill_id, e));
                continue;
            }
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
        let meta = read_meta(&skill_dir);
        let meta_repo = meta
            .get("repoDir")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let Some(repo_dir) = validate_repo_dir_in_repos_root(meta_repo) else {
            continue;
        };
        let mut current_sha = meta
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

pub fn update_skills(skill_ids: &[String]) -> (Vec<String>, Vec<(String, String)>) {
    let central = central_skills_dir();
    let mut succeeded = vec![];
    let mut failed = vec![];
    for skill_id in skill_ids {
        let valid_id = match validate_skill_id(skill_id) {
            Ok(id) => id,
            Err(e) => {
                failed.push((skill_id.clone(), e));
                continue;
            }
        };
        let skill_dir = central.join(valid_id);
        let meta = read_meta(&skill_dir);
        let meta_repo = meta
            .get("repoDir")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let subpath = meta
            .get("subpath")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let Some(repo_dir) = validate_repo_dir_in_repos_root(meta_repo) else {
            failed.push((
                valid_id.to_string(),
                "找不到受信任的关联 Git 仓库".to_string(),
            ));
            continue;
        };
        if let Err(e) = validate_rel_subpath(&subpath) {
            failed.push((valid_id.to_string(), e));
            continue;
        }
        let (ok, _o, err) = run_git(&["-C", &repo_dir.to_string_lossy(), "pull", "--ff-only"], 45);
        if !ok {
            failed.push((valid_id.to_string(), err));
            continue;
        }
        let src_dir = match verify_safe_skill_src(&repo_dir, &subpath) {
            Ok(p) => p,
            Err(e) => {
                failed.push((valid_id.to_string(), e));
                continue;
            }
        };
        if let Err(e) = replace_dir_safely(&src_dir, &skill_dir) {
            failed.push((valid_id.to_string(), e));
            continue;
        }
        let (_, sha, _) = run_git(&["-C", &repo_dir.to_string_lossy(), "rev-parse", "HEAD"], 10);
        let mut next = meta;
        next["repoDir"] = json!(repo_dir.to_string_lossy());
        next["commitSha"] = json!(sha);
        write_meta(&skill_dir, &next);
        succeeded.push(valid_id.to_string());
    }
    (succeeded, failed)
}

#[cfg(test)]
mod tests {
    use super::validate_clone_url;

    #[test]
    fn validate_clone_url_supports_https_local_http_git_and_shorthand() {
        assert!(validate_clone_url("https://github.com/mattpocock/skills.git").is_ok());
        assert!(validate_clone_url("http://127.0.0.1:3000/org/skills.git").is_ok());
        assert!(validate_clone_url("http://example.com/org/skills.git").is_err());
        assert!(validate_clone_url("git://github.com/mattpocock/skills.git").is_ok());
        assert!(validate_clone_url("git://user:pass@github.com/org/repo.git").is_err());
        assert!(validate_clone_url("file:///tmp/repo").is_err());
        assert_eq!(
            validate_clone_url("mattpocock/skills").unwrap(),
            "https://github.com/mattpocock/skills.git"
        );
    }
}
