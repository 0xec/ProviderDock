//! Config file IO: backups, atomic writes, JSONC parsing, and small JSON helpers.

use crate::paths::{backups_dir, expand_home};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

pub use crate::util::write_atomic;

pub fn backup_file_path(agent_id: &str, real: &Path) -> PathBuf {
    let name = real
        .file_name()
        .map(|f| f.to_string_lossy().to_string())
        .unwrap_or_default();
    backups_dir().join(agent_id).join(format!("{}.orig", name))
}

pub fn ensure_backup(agent_id: &str, real: &Path) {
    if !real.exists() {
        return;
    }
    let bak = backup_file_path(agent_id, real);
    if bak.exists() {
        return;
    }
    if let Some(parent) = bak.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::copy(real, &bak);
}

pub fn atomic_write(agent_id: &str, path_template: &str, content: &str) -> Result<(), String> {
    let real = expand_home(path_template);
    ensure_backup(agent_id, &real);
    write_atomic(&real, content.as_bytes())
        .map_err(|e| format!("原子写入失败：{} ({})", real.display(), e))
}

pub fn atomic_replace(path: &Path, content: &str) -> Result<(), String> {
    write_atomic(path, content.as_bytes())
        .map_err(|e| format!("原子写入失败：{} ({})", path.display(), e))
}

pub fn restore_backup(agent_id: &str, path_template: &str) -> Result<(), String> {
    let real = expand_home(path_template);
    let bak = backup_file_path(agent_id, &real);
    if !bak.exists() {
        return Ok(());
    }
    let bytes = fs::read(&bak).map_err(|e| format!("无法读取备份：{} ({})", bak.display(), e))?;
    write_atomic(&real, &bytes).map_err(|e| format!("还原提交失败：{} ({})", real.display(), e))
}

pub fn restore_backup_if_exists(agent_id: &str, path_template: &str) -> Result<(), String> {
    let real = expand_home(path_template);
    if !backup_file_path(agent_id, &real).exists() {
        return Ok(());
    }
    restore_backup(agent_id, path_template)
}

/// 清理指定备份键目录下保存的历史 `.orig` 备份与 `.mcp_owned.json` 清单。
pub fn clear_agent_backups_in(backup_root: &Path, backup_keys: &[&str]) {
    for key in backup_keys {
        let trimmed = key.trim();
        if trimmed.is_empty()
            || trimmed.contains('/')
            || trimmed.contains('\\')
            || trimmed.contains("..")
        {
            continue;
        }
        let dir = backup_root.join(trimmed);
        if dir.is_dir() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

/// 若文件存在则删除；不存在时忽略 `NotFound`。
pub fn remove_file_if_exists(path: &Path) -> Result<(), String> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("删除文件失败：{} ({})", path.display(), e)),
    }
}

pub fn read_jsonc(path: &Path) -> Value {
    read_jsonc_strict(path).unwrap_or(json!({}))
}

/// Strictly parse a JSON/JSONC file for read-modify-write paths.
/// Returns `Ok(json!({}))` ONLY when the file does not exist or is whitespace-empty;
/// returns `Err` on I/O or syntax errors so callers never overwrite a user's config with `{}`.
pub fn read_jsonc_strict(path: &Path) -> Result<Value, String> {
    if !path.exists() {
        return Ok(json!({}));
    }
    let text = fs::read_to_string(path)
        .map_err(|e| format!("无法读取配置文件 {}：{}", path.display(), e))?;
    let stripped = strip_jsonc(&text);
    if stripped.trim().is_empty() {
        return Ok(json!({}));
    }
    let val = serde_json::from_str::<Value>(&stripped).map_err(|e| {
        format!(
            "配置文件 {} JSON 语法解析失败（已中止写入以防清空原配置）：{}",
            path.display(),
            e
        )
    })?;
    if !val.is_object() {
        return Err(format!(
            "配置文件 {} 根节点不是 JSON 对象（已中止写入以防清空原配置）",
            path.display()
        ));
    }
    Ok(val)
}

pub fn strip_jsonc(raw: &str) -> String {
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut no_comments = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut in_str = false;
    let mut escaped = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            no_comments.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
        } else if c == '"' {
            in_str = true;
            no_comments.push(c);
            i += 1;
        } else if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            if i < chars.len() {
                no_comments.push('\n');
                i += 1;
            }
        } else if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < chars.len() && !(chars[i] == '*' && chars[i + 1] == '/') {
                if chars[i] == '\n' {
                    no_comments.push('\n');
                }
                i += 1;
            }
            if i + 1 < chars.len() {
                i += 2;
            } else {
                i = chars.len();
            }
        } else {
            no_comments.push(c);
            i += 1;
        }
    }

    // Second pass: strip trailing commas before `}` or `]` outside strings.
    let chars: Vec<char> = no_comments.chars().collect();
    let mut out = String::with_capacity(no_comments.len());
    let mut in_str = false;
    let mut escaped = false;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
        } else if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
        } else if c == ',' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            if j < chars.len() && (chars[j] == '}' || chars[j] == ']') {
                // Skip trailing comma.
                i += 1;
            } else {
                out.push(c);
                i += 1;
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

pub fn str_field(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}

pub fn json_pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_else(|_| "{}".to_string())
}
