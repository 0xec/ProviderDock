//! Skill metadata: on-disk meta files, SKILL.md frontmatter, ids, and versions.

use crate::paths::central_skills_dir;
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};

fn meta_path(dir: &Path) -> PathBuf {
    dir.join(".providerdock-meta.json")
}

fn legacy_meta_path(dir: &Path) -> PathBuf {
    dir.join(".ai-sub-switch-meta.json")
}

pub(super) fn read_meta(dir: &Path) -> Value {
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

pub(super) fn write_meta(dir: &Path, v: &Value) {
    if let Ok(s) = serde_json::to_string_pretty(v) {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(meta_path(dir), s);
        let _ = std::fs::remove_file(legacy_meta_path(dir));
    }
}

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

pub(super) fn validate_rel_subpath(subpath: &str) -> Result<(), String> {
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

pub(super) fn sanitize_repo_slug(source: &str) -> Result<String, String> {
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

pub(super) fn parse_frontmatter(skill_dir: &Path) -> (String, String) {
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
