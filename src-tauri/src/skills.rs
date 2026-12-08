use crate::agents;
use crate::paths::{central_skills_dir, expand_home};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

fn meta_path(dir: &Path) -> PathBuf {
    dir.join(".ai-sub-switch-meta.json")
}

fn read_meta(dir: &Path) -> Value {
    std::fs::read_to_string(meta_path(dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(json!({}))
}

fn write_meta(dir: &Path, v: &Value) {
    if let Ok(s) = serde_json::to_string_pretty(v) {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(meta_path(dir), s);
    }
}

fn run_git(args: &[&str], timeout_secs: u64) -> (bool, String, String) {
    let mut cmd = Command::new("git");
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = match cmd
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return (false, String::new(), e.to_string()),
    };
    let start = std::time::Instant::now();
    loop {
        if start.elapsed().as_secs() > timeout_secs {
            return (false, String::new(), "git command timed out".into());
        }
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(_) => break,
        }
    }
    match child.wait_with_output() {
        Ok(out) => (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).trim().to_string(),
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ),
        Err(e) => (false, String::new(), e.to_string()),
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> bool {
    if !src.exists() {
        return false;
    }
    if std::fs::create_dir_all(dst).is_err() {
        return false;
    }
    let entries = match std::fs::read_dir(src) {
        Ok(e) => e,
        Err(_) => return false,
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let from = entry.path();
        let to = dst.join(&name);
        if from.is_dir() {
            if !copy_dir_recursive(&from, &to) {
                return false;
            }
        } else if std::fs::copy(&from, &to).is_err() {
            return false;
        }
    }
    true
}

fn parse_frontmatter_all(skill_dir: &Path) -> (String, String, String) {
    let mut md = skill_dir.join("SKILL.md");
    if !md.exists() {
        md = skill_dir.join("skill.md");
    }
    let default_name = skill_dir
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let text = match std::fs::read_to_string(&md) {
        Ok(t) => t,
        Err(_) => return (default_name, String::new(), String::new()),
    };
    if !text.starts_with("---") {
        return (default_name, String::new(), String::new());
    }
    let end = match text[3..].find("\n---") {
        Some(i) => i + 3,
        None => return (default_name, String::new(), String::new()),
    };
    let fm = &text[3..end];
    let mut name = default_name.clone();
    let mut desc = String::new();
    let mut version = String::new();
    for line in fm.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("name:") {
            name = v.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
        } else if let Some(v) = line.strip_prefix("description:") {
            desc = v.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
        } else if version.is_empty() {
            if let Some(v) = line.strip_prefix("version:") {
                version = v.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
            }
        }
    }
    (name, desc, version)
}

fn parse_frontmatter(skill_dir: &Path) -> (String, String) {
    let (name, desc, _) = parse_frontmatter_all(skill_dir);
    (name, desc)
}

pub fn skill_version(skill_id: &str) -> String {
    let dir = central_skills_dir().join(skill_id);
    if !dir.exists() {
        return String::new();
    }
    let (_, _, fm_ver) = parse_frontmatter_all(&dir);
    if !fm_ver.is_empty() {
        return fm_ver;
    }
    let meta = read_meta(&dir);
    if let Some(sha) = meta.get("commitSha").and_then(|v| v.as_str()) {
        let s = sha.trim();
        if !s.is_empty() {
            return s.chars().take(7).collect();
        }
    }
    String::new()
}

fn find_skill_subpath(repo_dir: &Path, skill_id: &str) -> String {
    let candidates = [
        format!("skills/{}", skill_id),
        format!(".agents/skills/{}", skill_id),
        format!(".claude/skills/{}", skill_id),
        skill_id.to_string(),
        ".".to_string(),
    ];
    for rel in candidates.iter() {
        let dir = if rel == "." {
            repo_dir.to_path_buf()
        } else {
            repo_dir.join(rel)
        };
        if dir.join("SKILL.md").exists() || dir.join("skill.md").exists() {
            return rel.clone();
        }
    }
    // Search recursively.
    fn walk(dir: &Path, skill_id: &str) -> Option<PathBuf> {
        let entries = std::fs::read_dir(dir).ok()?;
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                if p.file_name().map(|n| n == ".git").unwrap_or(false) {
                    continue;
                }
                if p.file_name()
                    .map(|n| n.to_string_lossy() == skill_id)
                    .unwrap_or(false)
                    && (p.join("SKILL.md").exists() || p.join("skill.md").exists())
                {
                    return Some(p);
                }
                if let Some(f) = walk(&p, skill_id) {
                    return Some(f);
                }
            }
        }
        None
    }
    if let Some(found) = walk(repo_dir, skill_id) {
        if let Ok(rel) = found.strip_prefix(repo_dir) {
            return rel.to_string_lossy().replace('\\', "/");
        }
    }
    String::new()
}

fn resolve_remote_head(repo_dir: &Path) -> String {
    for args in [
        vec![
            "-C",
            &*repo_dir.to_string_lossy().to_string(),
            "rev-parse",
            "@{u}",
        ],
        vec![
            "-C",
            &*repo_dir.to_string_lossy().to_string(),
            "rev-parse",
            "origin/HEAD",
        ],
        vec![
            "-C",
            &*repo_dir.to_string_lossy().to_string(),
            "rev-parse",
            "origin/main",
        ],
        vec![
            "-C",
            &*repo_dir.to_string_lossy().to_string(),
            "rev-parse",
            "origin/master",
        ],
    ] {
        let (ok, out, _) = run_git(&args, 15);
        if ok && !out.is_empty() {
            return out;
        }
    }
    String::new()
}

pub struct ScanResult {
    pub skills: Vec<Value>,
    pub migrated: i32,
    pub discovered: i32,
}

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
                let target = std::fs::read_link(&entry_path).unwrap_or_default();
                if target == central_path {
                    continue;
                }
                if target.exists() && target.is_dir() {
                    if !central_path.exists() {
                        copy_dir_recursive(&target, &central_path);
                    }
                    let _ = std::fs::remove_file(&entry_path);
                    if link_dir(&central_path, &entry_path).is_ok() {
                        migrated += 1;
                    }
                }
                continue;
            }
            if !central_path.exists() {
                if std::fs::rename(&entry_path, &central_path).is_err() {
                    if copy_dir_recursive(&entry_path, &central_path) {
                        let _ = std::fs::remove_dir_all(&entry_path);
                    } else {
                        continue;
                    }
                }
            } else {
                let _ = std::fs::remove_dir_all(&entry_path);
            }
            if link_dir(&central_path, &entry_path).is_ok() {
                migrated += 1;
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
            let (parsed_name, desc) = parse_frontmatter(&dir);
            let meta = read_meta(&dir);
            let mut source = meta
                .get("source")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let has_git = dir.join(".git").exists()
                || meta
                    .get("repoDir")
                    .and_then(|v| v.as_str())
                    .map(|r| Path::new(r).join(".git").exists())
                    .unwrap_or(false);
            if source.is_empty() {
                if has_git {
                    let (ok, out, _) = run_git(
                        &["-C", &dir.to_string_lossy(), "remote", "get-url", "origin"],
                        10,
                    );
                    source = if ok && !out.is_empty() {
                        out
                    } else {
                        "git".into()
                    };
                } else {
                    source = "local · ~/.ai-sub-switch/skills".into();
                }
            }
            let mut targets = serde_json::Map::new();
            for (aid, _an, sdir) in agents_with_skills() {
                let link_path = expand_home(&sdir).join(&skill_id);
                let linked = link_path
                    .symlink_metadata()
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false)
                    && std::fs::read_link(&link_path)
                        .map(|t| t == dir)
                        .unwrap_or(false);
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

#[cfg(unix)]
fn link_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(src, dst)
}

#[cfg(windows)]
fn link_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(src, dst)
}

pub fn set_enabled_for_agent(skill_id: &str, agent_id: &str, enabled: bool) -> Result<(), String> {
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
            if std::fs::read_link(&link_path)
                .map(|t| t == central_path)
                .unwrap_or(false)
            {
                return Ok(());
            }
            let _ = std::fs::remove_file(&link_path);
        } else if link_path.exists() {
            return Err("目标位置已存在非符号链接目录，请先点击「扫描本地」迁移".into());
        }
        link_dir(&central_path, &link_path)
            .map_err(|_| format!("创建符号链接失败: {}", link_path.display()))?;
        return Ok(());
    }

    if link_path
        .symlink_metadata()
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
        std::fs::remove_file(&link_path)
            .map_err(|_| format!("移除符号链接失败: {}", link_path.display()))?;
    }
    Ok(())
}

pub fn delete_skill_files(skill_id: &str) -> Result<(), String> {
    let central_path = central_skills_dir().join(skill_id);
    for (_aid, _an, sdir) in agents_with_skills() {
        let link_path = expand_home(&sdir).join(skill_id);
        let is_link = link_path
            .symlink_metadata()
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);
        if is_link
            && std::fs::read_link(&link_path)
                .map(|t| t == central_path)
                .unwrap_or(false)
        {
            let _ = std::fs::remove_file(&link_path);
        }
    }
    if central_path.exists() {
        std::fs::remove_dir_all(&central_path)
            .map_err(|_| format!("无法删除目录: {}", central_path.display()))?;
    }
    Ok(())
}

pub async fn search_skills_sh(query: &str) -> Result<Vec<Value>, String> {
    let client = reqwest::Client::new();
    let resp = client
        .get("https://skills.sh/api/search")
        .query(&[("q", query.trim()), ("limit", "25")])
        .header("User-Agent", "providerdock/0.1")
        .timeout(std::time::Duration::from_secs(12))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let root: Value = serde_json::from_str(&text).map_err(|_| "返回不是有效 JSON".to_string())?;
    let mut out = vec![];
    if let Some(arr) = root.get("skills").and_then(|v| v.as_array()) {
        for o in arr {
            out.push(json!({
                "id": o.get("id").and_then(|v| v.as_str()).unwrap_or(""),
                "source": o.get("source").and_then(|v| v.as_str()).unwrap_or(""),
                "skillId": o.get("skillId").and_then(|v| v.as_str()).unwrap_or(""),
                "name": o.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                "installs": o.get("installs").and_then(|v| v.as_i64()).unwrap_or(0),
            }));
        }
    }
    Ok(out)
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
        let repo_slug = source.replace('/', "__").replace(':', "_");
        let repo_dir = repos_root.join(&repo_slug);
        let repo_url = if source.starts_with("http") {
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
        let src_dir = if subpath == "." {
            repo_dir.clone()
        } else {
            repo_dir.join(&subpath)
        };
        let dst_dir = central.join(&skill_id);
        if dst_dir.exists() {
            let _ = std::fs::remove_dir_all(&dst_dir);
        }
        if !copy_dir_recursive(&src_dir, &dst_dir) {
            errors.push(format!("{}: 复制文件失败", skill_id));
            continue;
        }
        if dst_dir.join(".git").exists() {
            let _ = std::fs::remove_dir_all(dst_dir.join(".git"));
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
        let skill_id = s.get("id").and_then(|v| v.as_str()).unwrap_or("");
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
        let skill_dir = central.join(skill_id);
        if skill_dir.join(".git").exists() {
            let (ok, _o, err) = run_git(
                &["-C", &skill_dir.to_string_lossy(), "pull", "--ff-only"],
                45,
            );
            if ok {
                updated += 1;
            } else {
                errors.push(format!("{}: {}", skill_id, err));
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
            continue;
        }
        let (ok, _o, err) = run_git(&["-C", &repo_dir, "pull", "--ff-only"], 45);
        if !ok {
            errors.push(format!("{}: {}", skill_id, err));
            continue;
        }
        let src_dir = if subpath.is_empty() || subpath == "." {
            PathBuf::from(&repo_dir)
        } else {
            PathBuf::from(&repo_dir).join(&subpath)
        };
        if src_dir.exists() {
            let _ = std::fs::remove_dir_all(&skill_dir);
            copy_dir_recursive(&src_dir, &skill_dir);
            if skill_dir.join(".git").exists() {
                let _ = std::fs::remove_dir_all(skill_dir.join(".git"));
            }
            let (_, sha, _) = run_git(&["-C", &repo_dir, "rev-parse", "HEAD"], 10);
            let mut next = meta;
            next["commitSha"] = json!(sha);
            write_meta(&skill_dir, &next);
            updated += 1;
        }
    }
    (updated, errors)
}

pub fn skill_agents() -> Vec<Value> {
    agents_with_skills()
        .into_iter()
        .map(|(id, name, dir)| json!({"id": id, "name": name, "skillsDir": dir}))
        .collect()
}
