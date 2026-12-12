use crate::agents;
use crate::paths::{central_skills_dir, expand_home};
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

fn meta_path(dir: &Path) -> PathBuf {
    dir.join(".providerdock-meta.json")
}

fn legacy_meta_path(dir: &Path) -> PathBuf {
    dir.join(".ai-sub-switch-meta.json")
}

fn read_meta(dir: &Path) -> Value {
    for path in [meta_path(dir), legacy_meta_path(dir)] {
        if let Some(v) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
        {
            return v;
        }
    }
    json!({})
}

fn write_meta(dir: &Path, v: &Value) {
    if let Ok(s) = serde_json::to_string_pretty(v) {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(meta_path(dir), s);
        let _ = std::fs::remove_file(legacy_meta_path(dir));
    }
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn validate_skill_id(skill_id: &str) -> Result<&str, String> {
    let trimmed = skill_id.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        return Err(format!("非法的 Skill ID: {}", skill_id));
    }
    let mut comps = Path::new(trimmed).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(trimmed),
        _ => Err(format!("非法的 Skill ID: {}", skill_id)),
    }
}

fn validate_rel_subpath(subpath: &str) -> Result<(), String> {
    if subpath.is_empty() || subpath == "." {
        return Ok(());
    }
    if subpath.contains('\0') || Path::new(subpath).is_absolute() {
        return Err(format!("非法的子路径: {}", subpath));
    }
    for comp in Path::new(subpath).components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            _ => return Err(format!("非法的子路径: {}", subpath)),
        }
    }
    Ok(())
}

fn sanitize_repo_slug(source: &str) -> Result<String, String> {
    let slug: String = source
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let slug = slug.trim_matches('.').to_string();
    if slug.is_empty() || slug == "." || slug == ".." || slug.contains("..") {
        return Err(format!("非法的仓库来源: {}", source));
    }
    Ok(slug)
}

fn remove_symlink(path: &Path) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        std::fs::remove_dir(path).or_else(|_| std::fs::remove_file(path))
    }
    #[cfg(not(windows))]
    {
        std::fs::remove_file(path)
    }
}

// Junctions may echo the target in a different but equivalent form (case,
// short paths, `\\?\` prefix), so compare on canonical paths rather than
// exact string equality.
fn link_points_to(path: &Path, expected: &Path) -> bool {
    let raw = match std::fs::read_link(path) {
        Ok(t) => t,
        Err(_) => return false,
    };
    let raw = if raw.is_relative() {
        path.parent()
            .map(|p| p.join(&raw))
            .unwrap_or(raw)
    } else {
        raw
    };
    if raw == expected {
        return true;
    }
    match (std::fs::canonicalize(&raw), std::fs::canonicalize(expected)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn replace_dir_safely(src_dir: &Path, dst_dir: &Path) -> Result<(), String> {
    let parent = dst_dir
        .parent()
        .ok_or_else(|| format!("无效目标目录: {}", dst_dir.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("无法创建目录 {}: {}", parent.display(), e))?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let base_name = dst_dir
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "skill".to_string());
    let stage_dir = parent.join(format!(".stage_{}_{}_{}", base_name, pid, seq));
    let backup_dir = parent.join(format!(".bak_{}_{}_{}", base_name, pid, seq));

    let _ = std::fs::remove_dir_all(&stage_dir);
    if !copy_dir_recursive(src_dir, &stage_dir) {
        let _ = std::fs::remove_dir_all(&stage_dir);
        return Err("复制文件失败".into());
    }
    if stage_dir.join(".git").exists() {
        let _ = std::fs::remove_dir_all(stage_dir.join(".git"));
    }

    let had_existing = dst_dir.exists();
    if had_existing {
        let _ = std::fs::remove_dir_all(&backup_dir);
        if let Err(e) = std::fs::rename(dst_dir, &backup_dir) {
            let _ = std::fs::remove_dir_all(&stage_dir);
            return Err(format!("替换目录失败: {}", e));
        }
    }
    if let Err(e) = std::fs::rename(&stage_dir, dst_dir) {
        let _ = std::fs::remove_dir_all(&stage_dir);
        if had_existing && backup_dir.exists() {
            let _ = std::fs::rename(&backup_dir, dst_dir);
        }
        return Err(format!("替换目录失败: {}", e));
    }
    if had_existing && backup_dir.exists() {
        let _ = std::fs::remove_dir_all(&backup_dir);
    }
    Ok(())
}

fn run_git(args: &[&str], timeout_secs: u64) -> (bool, String, String) {
    use std::io::Read;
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

    // Drain stdout and stderr concurrently to avoid pipe-buffer deadlock.
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stdout_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = stdout_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = stderr_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });

    let start = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Ok(st),
            Ok(None) => {
                if start.elapsed().as_secs() >= timeout_secs {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return (false, String::new(), "git command timed out".into());
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) => break Err(e),
        }
    };
    let stdout_bytes = stdout_handle.join().unwrap_or_default();
    let stderr_bytes = stderr_handle.join().unwrap_or_default();
    match status {
        Ok(st) => (
            st.success(),
            String::from_utf8_lossy(&stdout_bytes).trim().to_string(),
            String::from_utf8_lossy(&stderr_bytes).trim().to_string(),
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
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if ft.is_symlink() {
            // Do not traverse symlinks recursively to avoid symlink cycles.
            continue;
        }
        if ft.is_dir() {
            if !copy_dir_recursive(&from, &to) {
                return false;
            }
        } else if ft.is_file() && std::fs::copy(&from, &to).is_err() {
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
    let Ok(skill_id) = validate_skill_id(skill_id) else {
        return String::new();
    };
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
            let ft = match e.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let p = e.path();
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
                    if !central_path.exists() && !copy_dir_recursive(&target, &central_path) {
                        let _ = std::fs::remove_dir_all(&central_path);
                        continue;
                    }
                    if remove_symlink(&entry_path).is_ok() {
                        if link_dir(&central_path, &entry_path).is_ok() {
                            migrated += 1;
                        } else {
                            let _ = link_dir(&target, &entry_path);
                        }
                    }
                }
                continue;
            }
            if !central_path.exists() {
                if std::fs::rename(&entry_path, &central_path).is_ok() {
                    if link_dir(&central_path, &entry_path).is_ok() {
                        migrated += 1;
                    } else {
                        // Roll back move if symlink creation fails (e.g. Windows without dev mode)
                        let _ = std::fs::rename(&central_path, &entry_path);
                    }
                } else if copy_dir_recursive(&entry_path, &central_path) {
                    let backup_local = entry_path.with_extension("migrating_bak");
                    if std::fs::rename(&entry_path, &backup_local).is_ok() {
                        if link_dir(&central_path, &entry_path).is_ok() {
                            let _ = std::fs::remove_dir_all(&backup_local);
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

#[cfg(windows)]
fn link_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    match std::os::windows::fs::symlink_dir(src, dst) {
        Ok(()) => Ok(()),
        // Creating a symlink needs Developer Mode or elevation; a directory
        // junction works for standard users with no special privilege.
        Err(e) => match create_dir_junction(src, dst) {
            Ok(()) => Ok(()),
            Err(jerr) => Err(std::io::Error::new(
                e.kind(),
                format!("symlink: {}; junction: {}", e, jerr),
            )),
        },
    }
}

/// Create a directory junction without elevation, via the NTFS reparse-point
/// API (DeviceIoControl + FSCTL_SET_REPARSE_POINT) wrapped by the `junction`
/// crate instead of shelling out to `cmd`/`mklink`. The junction path must
/// not exist yet (callers remove any stale link beforehand) and the target
/// must exist; works on NTFS volumes only.
#[cfg(windows)]
fn create_dir_junction(target: &Path, junction: &Path) -> std::io::Result<()> {
    if let Some(parent) = junction.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    junction::create(target, junction)
}

#[cfg(not(windows))]
fn link_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(src, dst)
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
        link_dir(&central_path, &link_path).map_err(|e| {
            format!("创建符号链接失败: {}（{}）", link_path.display(), e)
        })?;
        return Ok(());
    }

    if link_path
        .symlink_metadata()
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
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

pub fn skill_agents() -> Vec<Value> {
    agents_with_skills()
        .into_iter()
        .map(|(id, name, dir)| json!({"id": id, "name": name, "skillsDir": dir}))
        .collect()
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn create_dir_junction_links_target() {
        let root = std::env::temp_dir().join(format!(
            "providerdock-junction-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        let target = root.join("target");
        let junction = root.join("junction");
        std::fs::create_dir_all(&target).unwrap();

        create_dir_junction(&target, &junction).unwrap();
        assert!(junction::exists(&junction).unwrap());
        assert_eq!(
            std::fs::canonicalize(junction::get_target(&junction).unwrap()).unwrap(),
            std::fs::canonicalize(&target).unwrap()
        );

        // 通过 junction 写入的文件应落在目标目录里
        std::fs::write(junction.join("probe.txt"), b"probe").unwrap();
        assert!(target.join("probe.txt").exists());

        // 删除 junction 本身不影响目标目录
        std::fs::remove_dir(&junction).unwrap();
        assert!(target.join("probe.txt").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}