//! Skill metadata: on-disk meta files, SKILL.md frontmatter, ids, and versions.

use crate::paths::central_skills_dir;
use serde_json::{json, Value};
use std::path::{Component, Path, PathBuf};

fn meta_path(dir: &Path) -> PathBuf {
    dir.join(".providerdock-meta.json")
}

pub(super) fn read_meta(dir: &Path) -> Value {
    std::fs::read_to_string(meta_path(dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}))
}

pub(super) fn write_meta(dir: &Path, v: &Value) {
    if let Ok(s) = serde_json::to_string_pretty(v) {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(meta_path(dir), s);
    }
}

use sha2::{Digest, Sha256};

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

pub fn validate_skill_id(skill_id: &str) -> Result<&str, String> {
    let trimmed = skill_id.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('.')
        || trimmed.ends_with('.')
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || trimmed
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Err(format!("非法的 Skill ID: {}", skill_id));
    }
    let stem = trimmed.split('.').next().unwrap_or(trimmed).to_ascii_uppercase();
    if WINDOWS_RESERVED_NAMES.contains(&stem.as_str()) {
        return Err(format!("非法的 Skill ID（系统保留名）: {}", skill_id));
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
    let normalized = source.trim();
    let slug: String = normalized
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
    let mut hasher = Sha256::new();
    hasher.update(normalized.as_bytes());
    let digest = hasher.finalize();
    let suffix: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    Ok(format!("{slug}_{suffix}"))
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
