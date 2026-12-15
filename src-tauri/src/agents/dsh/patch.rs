//! Fenced patch-block management and lenient YAML parsing for `cordis.patch.yml`.

use std::fs;
use std::path::{Path, PathBuf};
use yaml_edit::{Document, Mapping, Sequence};

use crate::agents::config_io::atomic_replace;
use crate::util::write_atomic;

pub(crate) const BACKUP_KEY_PATCH: &str = "dsh";

pub(crate) const MODELS_START: &str = "# providerdock:models:start";
pub(crate) const MODELS_END: &str = "# providerdock:models:end";
pub(crate) const MCP_START: &str = "# providerdock:mcp:start";
pub(crate) const MCP_END: &str = "# providerdock:mcp:end";

pub(crate) fn serialize_insert_block(rows: Vec<Mapping>) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let rows_seq = Sequence::new();
    for row in rows {
        rows_seq.push(row);
    }
    let insert_entry = Mapping::new();
    insert_entry.set("insert", rows_seq);

    let doc_seq = Sequence::new();
    doc_seq.push(insert_entry);
    let raw = doc_seq.to_string();
    let stripped = raw.strip_prefix("---\n").unwrap_or(&raw);
    quote_yaml_off_keys(stripped.trim_end())
}

/// YAML 1.1 解析器会把裸键 `off:` 当成布尔 `false`，因此把 `reasoningEfforts` 下的 `off:` 显式加引号。
fn quote_yaml_off_keys(yaml: &str) -> String {
    let mut out = Vec::new();
    let mut efforts_indent: Option<usize> = None;
    for line in yaml.lines() {
        let indent = line.len() - line.trim_start().len();
        let trimmed = line.trim();
        if let Some(base) = efforts_indent {
            if !trimmed.is_empty() && !trimmed.starts_with('#') && indent <= base {
                efforts_indent = None;
            }
        }
        if let Some(base) = efforts_indent {
            if indent > base && trimmed.starts_with("off:") {
                let rest = &trimmed["off:".len()..];
                out.push(format!("{}'off':{}", &line[..indent], rest));
                continue;
            }
        }
        if trimmed == "reasoningEfforts:" || trimmed.ends_with(" reasoningEfforts:") {
            efforts_indent = Some(indent);
        }
        out.push(line.to_string());
    }
    out.join("\n")
}

pub(crate) fn strip_managed_block(existing: &str, start_marker: &str, end_marker: &str) -> String {
    let mut kept = Vec::new();
    let mut skipping = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed == start_marker {
            skipping = true;
            continue;
        }
        if skipping {
            if trimmed == end_marker {
                skipping = false;
            }
            continue;
        }
        kept.push(line);
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    while kept.first().is_some_and(|l| l.trim().is_empty()) {
        kept.remove(0);
    }
    if kept.is_empty() {
        String::new()
    } else {
        format!("{}\n", kept.join("\n"))
    }
}

fn drop_empty_yaml_sequence_placeholder(text: &str) -> String {
    let non_comment: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    if non_comment == ["[]"] {
        let kept: Vec<&str> = text.lines().filter(|l| l.trim() != "[]").collect();
        let joined = kept.join("\n").trim_end().to_string();
        if joined.is_empty() {
            String::new()
        } else {
            format!("{}\n", joined)
        }
    } else {
        text.to_string()
    }
}

pub(crate) fn upsert_managed_block(
    existing: &str,
    start_marker: &str,
    end_marker: &str,
    block_yaml: &str,
) -> String {
    let cleaned = strip_managed_block(existing, start_marker, end_marker);
    if block_yaml.trim().is_empty() {
        return cleaned;
    }
    let foreign = drop_empty_yaml_sequence_placeholder(&cleaned);
    let mut out = String::new();
    if !foreign.is_empty() {
        out.push_str(&foreign);
        if !out.ends_with("\n\n") {
            out.push('\n');
        }
    }
    out.push_str(start_marker);
    out.push('\n');
    out.push_str(block_yaml.trim_end());
    out.push('\n');
    out.push_str(end_marker);
    out.push('\n');
    out
}

/// 解析 cordis.patch.yml 前，仅在遇到 `!!js` 标签报错时把行内 `!!js ...` 表达式替换为空字符串占位，
/// 以便继续扫描同一文件里的 MCP 服务器配置。
pub(crate) fn parse_patch_yaml_lenient(raw: &str) -> Option<Document> {
    if raw.trim().is_empty() {
        return None;
    }
    if let Ok(doc) = raw.parse::<Document>() {
        return Some(doc);
    }
    if !raw.contains("!!js") {
        return None;
    }
    let sanitized: Vec<String> = raw
        .lines()
        .map(|line| {
            if let Some(idx) = line.find("!!js") {
                let prefix = &line[..idx];
                if !prefix.contains('#') {
                    return format!("{}\"\"", prefix);
                }
            }
            line.to_string()
        })
        .collect();
    sanitized.join("\n").parse::<Document>().ok()
}

pub(crate) fn backup_path_in(backup_root: &Path, key: &str, name: &str) -> PathBuf {
    backup_root.join(key).join(format!("{}.orig", name))
}

pub(crate) fn ensure_backup_named(backup_root: &Path, key: &str, name: &str, real: &Path) {
    if !real.is_file() {
        return;
    }
    let bak = backup_path_in(backup_root, key, name);
    if bak.exists() {
        return;
    }
    if let Some(parent) = bak.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let _ = fs::copy(real, &bak);
}

pub(crate) fn restore_backup_plain(
    backup_root: &Path,
    key: &str,
    name: &str,
    real: &Path,
) -> Result<bool, String> {
    let bak = backup_path_in(backup_root, key, name);
    if !bak.is_file() {
        return Ok(false);
    }
    let bytes = fs::read(&bak).map_err(|e| format!("无法读取备份：{} ({})", bak.display(), e))?;
    write_atomic(real, &bytes)
        .map_err(|e| format!("还原提交失败：{} ({})", real.display(), e))?;
    Ok(true)
}

pub(crate) fn write_patch_text(path: &Path, content: &str) -> Result<(), String> {
    // DSH 启动器要求已存在的 cordis.patch.yml 必须是顶层 YAML 数组，空文件会直接导致启动崩溃。
    let normalized = if content.trim().is_empty() {
        "[]\n"
    } else {
        content
    };
    atomic_replace(path, normalized)
}

pub(crate) fn ensure_trailing_newline(mut s: String) -> String {
    if !s.is_empty() && !s.ends_with('\n') {
        s.push('\n');
    }
    s
}
