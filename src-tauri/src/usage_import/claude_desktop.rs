//! Claude Desktop 本地用量只读解析器（仅读取 Cowork / Local Agent Mode 会话目录）。

use crate::usage_import::claude_code::scan_claude_projects_roots;
use crate::usage_import::{CursorStore, DedupMode, ScanBatch, UsageSource};
use std::fs;
use std::path::{Path, PathBuf};

const AGENT_ID: &str = "claude-desktop";

/// Claude Desktop 本地用量数据源。
#[derive(Clone, Debug, Default)]
pub struct ClaudeDesktopUsageSource {
    /// 测试或自定义场景注入的 `Claude` / `Claude-3p` 根目录列表。
    pub base_dirs_override: Option<Vec<PathBuf>>,
}

impl ClaudeDesktopUsageSource {
    #[allow(dead_code)]
    pub fn with_base_dirs(base_dirs: Vec<PathBuf>) -> Self {
        Self {
            base_dirs_override: Some(base_dirs),
        }
    }
}

impl UsageSource for ClaudeDesktopUsageSource {
    fn agent_id(&self) -> &'static str {
        AGENT_ID
    }

    fn dedup_mode(&self) -> DedupMode {
        DedupMode::TimeWindowWithTokens {
            before_ms: 15_000,
            after_ms: 15_000,
        }
    }

    fn scan(
        &self,
        cursors: &dyn CursorStore,
        since_ts_ms: i64,
        settle_before_ts_ms: i64,
    ) -> ScanBatch {
        let base_dirs = match self.base_dirs_override {
            Some(ref dirs) => dirs.clone(),
            None => discover_claude_desktop_base_dirs(),
        };
        let project_roots = discover_cowork_project_roots(&base_dirs);
        if project_roots.is_empty() {
            return ScanBatch::default();
        }
        scan_claude_projects_roots(
            AGENT_ID,
            &project_roots,
            cursors,
            since_ts_ms,
            settle_before_ts_ms,
        )
    }
}

fn push_unique_path(out: &mut Vec<PathBuf>, path: PathBuf) {
    if !out.iter().any(|p| p == &path) {
        out.push(path);
    }
}

#[cfg(windows)]
fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn discover_claude_desktop_base_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    #[cfg(target_os = "macos")]
    {
        let base = crate::paths::expand_home("~/Library/Application Support");
        push_unique_path(&mut out, base.join("Claude"));
        push_unique_path(&mut out, base.join("Claude-3p"));
    }
    #[cfg(windows)]
    {
        if let Some(roaming) = env_path("APPDATA").or_else(dirs::config_dir) {
            push_unique_path(&mut out, roaming.join("Claude"));
            push_unique_path(&mut out, roaming.join("Claude-3p"));
        }
        if let Some(local) = env_path("LOCALAPPDATA").or_else(dirs::data_local_dir) {
            push_unique_path(&mut out, local.join("Claude-3p"));
            push_unique_path(&mut out, local.join("Claude"));
        }
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(dirs::config_dir)
            .unwrap_or_else(|| crate::paths::expand_home("~/.config"));
        push_unique_path(&mut out, base.join("Claude"));
        push_unique_path(&mut out, base.join("Claude-3p"));
    }
    out
}

/// 在 `Claude` / `Claude-3p` 根目录的 `local-agent-mode-sessions` 下收集所有 `**/.claude/projects` 目录。
pub(crate) fn discover_cowork_project_roots(base_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for base in base_dirs {
        let sessions_root = base.join("local-agent-mode-sessions");
        if !sessions_root.is_dir() {
            continue;
        }
        collect_claude_projects_dirs(&sessions_root, &mut out);
    }
    out.sort();
    out.dedup();
    out
}

fn collect_claude_projects_dirs(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let path = entry.path();
            let is_projects = path.file_name().and_then(|n| n.to_str()) == Some("projects")
                && path
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    == Some(".claude");
            if is_projects {
                out.push(path);
            } else {
                stack.push(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage_import::MemoryCursorStore;
    use serde_json::json;

    fn temp_test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "providerdock-claude-desktop-test-{}-{}-{}",
            name,
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn cowork_directory_discovery_and_usage_scan() {
        let dir = temp_test_dir("cowork");
        let base_1p = dir.join("Claude");
        let base_3p = dir.join("Claude-3p");

        // 1. 普通非 local-agent-mode-sessions 目录不应被当作 Cowork 会话
        let ignored_dir = base_1p.join("other-dir/.claude/projects/slug1");
        fs::create_dir_all(&ignored_dir).unwrap();
        fs::write(ignored_dir.join("ignored.jsonl"), "{}\n").unwrap();

        // 2. Cowork / Local Agent Mode 会话目录
        let cowork_proj = base_1p
            .join("local-agent-mode-sessions/ws-1/sess-abc/.claude/projects");
        let cowork_slug = cowork_proj.join("workspace-slug");
        fs::create_dir_all(&cowork_slug).unwrap();

        let cowork_3p_proj = base_3p
            .join("local-agent-mode-sessions/ws-2/sess-def/.claude/projects");
        let cowork_3p_slug = cowork_3p_proj.join("workspace-3p");
        fs::create_dir_all(&cowork_3p_slug).unwrap();

        let found_roots = discover_cowork_project_roots(&[base_1p.clone(), base_3p.clone()]);
        assert_eq!(found_roots.len(), 2);
        assert!(found_roots.contains(&cowork_proj));
        assert!(found_roots.contains(&cowork_3p_proj));

        let ts = (chrono::Utc::now() - chrono::Duration::seconds(30)).to_rfc3339();
        let line1 = json!({
            "type": "assistant",
            "timestamp": ts,
            "requestId": "req_cw_1",
            "message": {
                "id": "msg_cw_1",
                "model": "claude-opus-4-6",
                "usage": {
                    "input_tokens": 300,
                    "cache_read_input_tokens": 1200,
                    "cache_creation_input_tokens": 100,
                    "output_tokens": 90
                }
            }
        });
        fs::write(cowork_slug.join("conv.jsonl"), format!("{}\n", line1)).unwrap();

        let line2 = json!({
            "type": "assistant",
            "timestamp": ts,
            "requestId": "req_cw_2",
            "message": {
                "id": "msg_cw_2",
                "model": "claude-sonnet-4-6",
                "usage": {
                    "input_tokens": 150,
                    "output_tokens": 60
                }
            }
        });
        fs::write(cowork_3p_slug.join("conv3p.jsonl"), format!("{}\n", line2)).unwrap();

        let source = ClaudeDesktopUsageSource::with_base_dirs(vec![base_1p, base_3p]);
        let cursors = MemoryCursorStore::default();
        let now_ms = chrono::Local::now().timestamp_millis();
        let batch = source.scan(&cursors, now_ms - 86_400_000, now_ms + 60_000);

        assert!(batch.warnings.is_empty());
        assert_eq!(batch.records.len(), 2);
        assert!(batch.records.iter().all(|r| r.agent_id == "claude-desktop"));
        assert!(batch
            .records
            .iter()
            .all(|r| r.provider_hint.as_deref() == Some("anthropic")));
        assert!(batch
            .records
            .iter()
            .any(|r| r.ext_id == "claude-desktop:msg_cw_1:req_cw_1" && r.usage.output_tokens == 90));
        assert!(batch
            .records
            .iter()
            .any(|r| r.ext_id == "claude-desktop:msg_cw_2:req_cw_2" && r.usage.output_tokens == 60));

        let _ = fs::remove_dir_all(&dir);
    }
}
