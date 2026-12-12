//! Claude Code 本地用量只读增量解析器（扫描 `projects/**/*.jsonl`，含子代理与流式去重）。

use crate::protocol::ir::Usage;
use crate::storage::ImportCursorRow;
use crate::usage_import::jsonl::{discover_files, parse_timestamp_ms, read_new_lines};
use crate::usage_import::{CursorStore, DedupMode, LocalUsageRecord, ScanBatch, UsageSource};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

const AGENT_ID: &str = "claude";

/// Claude Code 本地用量数据源。
#[derive(Clone, Debug, Default)]
pub struct ClaudeCodeUsageSource {
    /// 测试或自定义场景注入的 `projects` 根目录列表。
    pub projects_roots_override: Option<Vec<PathBuf>>,
}

impl ClaudeCodeUsageSource {
    #[allow(dead_code)]
    pub fn with_roots(roots: Vec<PathBuf>) -> Self {
        Self {
            projects_roots_override: Some(roots),
        }
    }
}

impl UsageSource for ClaudeCodeUsageSource {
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
        let roots = match self.projects_roots_override {
            Some(ref r) => r.clone(),
            None => discover_claude_projects_roots(),
        };
        scan_claude_projects_roots(AGENT_ID, &roots, cursors, since_ts_ms, settle_before_ts_ms)
    }
}

fn push_unique_path(out: &mut Vec<PathBuf>, path: PathBuf) {
    if !out.iter().any(|p| p == &path) {
        out.push(path);
    }
}

pub(crate) fn discover_claude_projects_roots() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(raw) = std::env::var("CLAUDE_CONFIG_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            for seg in trimmed.split(',') {
                let s = seg.trim();
                if s.is_empty() {
                    continue;
                }
                let base = crate::paths::expand_home(s);
                push_unique_path(&mut out, base.join("projects"));
            }
            if !out.is_empty() {
                return out;
            }
        }
    }
    push_unique_path(&mut out, crate::paths::expand_home("~/.claude/projects"));
    push_unique_path(&mut out, crate::paths::expand_home("~/.config/claude/projects"));
    out
}

fn json_i64(val: Option<&Value>) -> i64 {
    val.and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_u64().map(|u| u.min(i64::MAX as u64) as i64))
            .or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f.round() as i64))
    })
    .unwrap_or(0)
    .max(0)
}

fn parse_line_count(state_json: &str) -> usize {
    serde_json::from_str::<Value>(state_json)
        .ok()
        .and_then(|v| v.get("line_count").and_then(|x| x.as_u64()))
        .unwrap_or(0) as usize
}

/// 供 `ClaudeCodeUsageSource` 与 `ClaudeDesktopUsageSource` 复用的 Claude `projects` 目录增量扫描器。
pub(crate) fn scan_claude_projects_roots(
    agent_id: &str,
    roots: &[PathBuf],
    cursors: &dyn CursorStore,
    since_ts_ms: i64,
    settle_before_ts_ms: i64,
) -> ScanBatch {
    let mut batch = ScanBatch::default();
    let mut seen_files: HashSet<PathBuf> = HashSet::new();
    let mut ext_id_to_index: HashMap<String, usize> = HashMap::new();

    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let files = discover_files(root, &["jsonl"], Some(since_ts_ms));
        for file in files {
            if !seen_files.insert(file.path.clone()) {
                continue;
            }
            // 文件仍在写入或尚未落稳，本轮跳过等待下次扫描
            if file.mtime_ms > settle_before_ts_ms {
                continue;
            }

            let source_key = file.path.to_string_lossy().into_owned();
            let prev_cursor = cursors.load(agent_id, &source_key);
            if let Some(ref c) = prev_cursor {
                if c.mtime_ms == file.mtime_ms
                    && c.file_size == file.size
                    && c.byte_offset >= file.size
                {
                    continue;
                }
            }

            let prev_offset = prev_cursor.as_ref().map(|c| c.byte_offset).unwrap_or(0);
            let mut line_idx = prev_cursor
                .as_ref()
                .map(|c| parse_line_count(&c.state_json))
                .unwrap_or(0);

            let read_res = match read_new_lines(&file.path, prev_offset) {
                Ok(r) => r,
                Err(e) => {
                    batch.warnings.push(format!(
                        "读取 {} 会话文件失败 ({}): {}",
                        agent_id,
                        file.path.display(),
                        e
                    ));
                    continue;
                }
            };

            if read_res.truncated {
                line_idx = 0;
            }

            for line in &read_res.lines {
                line_idx += 1;
                let Ok(val) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                if val.get("type").and_then(|v| v.as_str()) != Some("assistant") {
                    continue;
                }
                let Some(message) = val.get("message").and_then(|v| v.as_object()) else {
                    continue;
                };
                let Some(usage_obj) = message.get("usage").and_then(|v| v.as_object()) else {
                    continue;
                };

                let model = message
                    .get("model")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if model.is_empty() || model == "<synthetic>" {
                    continue;
                }

                let ts_ms = val
                    .get("timestamp")
                    .and_then(parse_timestamp_ms)
                    .unwrap_or(read_res.mtime_ms);
                if ts_ms < since_ts_ms {
                    continue;
                }

                let input_tokens = json_i64(usage_obj.get("input_tokens"));
                let output_tokens = json_i64(usage_obj.get("output_tokens"));
                let cache_read_tokens = json_i64(usage_obj.get("cache_read_input_tokens"));
                let cache_creation_tokens = json_i64(usage_obj.get("cache_creation_input_tokens"));
                let upstream_cost = val
                    .get("costUSD")
                    .or_else(|| message.get("costUSD"))
                    .or_else(|| usage_obj.get("costUSD"))
                    .and_then(|v| v.as_f64())
                    .filter(|c| c.is_finite() && *c > 0.0)
                    .unwrap_or(0.0);

                if input_tokens == 0
                    && output_tokens == 0
                    && cache_read_tokens == 0
                    && cache_creation_tokens == 0
                    && upstream_cost <= 0.0
                {
                    continue;
                }

                let msg_id = message
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let req_id = val
                    .get("requestId")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());

                let ext_id = if let (Some(mid), Some(rid)) = (msg_id, req_id) {
                    format!("{}:{}:{}", agent_id, mid, rid)
                } else {
                    let fallback_id = val
                        .get("uuid")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| line_idx.to_string());
                    format!("{}:{}:{}", agent_id, source_key, fallback_id)
                };

                let rec = LocalUsageRecord {
                    ext_id: ext_id.clone(),
                    agent_id: agent_id.to_string(),
                    ts_ms,
                    model,
                    provider_hint: Some("anthropic".to_string()),
                    sub_name: None,
                    usage: Usage {
                        input_tokens,
                        output_tokens,
                        cache_read_tokens,
                        cache_creation_tokens,
                        input_includes_cache: false,
                        upstream_cost,
                    },
                    duration_ms: None,
                    ttft_ms: None,
                    status: 0,
                    error_body: String::new(),
                };

                // 同批次内对相同 ext_id 执行末写覆盖，保留最新 output_tokens 等增量统计
                if let Some(&idx) = ext_id_to_index.get(&ext_id) {
                    batch.records[idx] = rec;
                } else {
                    let idx = batch.records.len();
                    ext_id_to_index.insert(ext_id, idx);
                    batch.records.push(rec);
                }
            }

            cursors.save(&ImportCursorRow {
                agent_id: agent_id.to_string(),
                source_key,
                file_size: read_res.file_size,
                mtime_ms: read_res.mtime_ms,
                byte_offset: read_res.new_offset,
                state_json: json!({ "line_count": line_idx }).to_string(),
                updated_at: chrono::Local::now().timestamp_millis(),
            });
        }
    }

    batch
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage_import::MemoryCursorStore;
    use std::fs;
    use std::io::Write;

    fn temp_test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "providerdock-claude-code-test-{}-{}-{}",
            name,
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn streaming_upsert_dedup_subagents_and_synthetic_filter() {
        let dir = temp_test_dir("streaming");
        let sess_dir = dir.join("proj-a");
        let sub_dir = sess_dir.join("subagents");
        fs::create_dir_all(&sub_dir).unwrap();

        let main_jsonl = sess_dir.join("sess1.jsonl");
        let sub_jsonl = sub_dir.join("agent-1.jsonl");

        let now = chrono::Utc::now();
        let ts1 = (now - chrono::Duration::seconds(20)).to_rfc3339();
        let ts2 = (now - chrono::Duration::seconds(18)).to_rfc3339();
        let ts3 = (now - chrono::Duration::seconds(15)).to_rfc3339();

        // 主会话：包含流式两条相同 message.id + requestId、一条 <synthetic>、一条无 usage
        let lines = [
            json!({
                "type": "assistant",
                "timestamp": ts1,
                "requestId": "req_1",
                "message": {
                    "id": "msg_1",
                    "model": "claude-sonnet-4-5",
                    "usage": {
                        "input_tokens": 100,
                        "cache_read_input_tokens": 500,
                        "cache_creation_input_tokens": 50,
                        "output_tokens": 10
                    }
                }
            })
            .to_string(),
            json!({
                "type": "assistant",
                "timestamp": ts2,
                "requestId": "req_1",
                "costUSD": 0.042,
                "message": {
                    "id": "msg_1",
                    "model": "claude-sonnet-4-5",
                    "usage": {
                        "input_tokens": 100,
                        "cache_read_input_tokens": 500,
                        "cache_creation_input_tokens": 50,
                        "output_tokens": 180
                    }
                }
            })
            .to_string(),
            json!({
                "type": "assistant",
                "timestamp": ts2,
                "requestId": "req_syn",
                "message": {
                    "id": "msg_syn",
                    "model": "<synthetic>",
                    "usage": { "input_tokens": 10, "output_tokens": 5 }
                }
            })
            .to_string(),
            json!({
                "type": "user",
                "timestamp": ts1,
                "message": { "role": "user" }
            })
            .to_string(),
        ];
        fs::write(&main_jsonl, format!("{}\n", lines.join("\n"))).unwrap();

        // 子代理会话
        let sub_line = json!({
            "type": "assistant",
            "timestamp": ts3,
            "uuid": "uuid-sub-1",
            "message": {
                "model": "claude-haiku-4-5",
                "usage": {
                    "input_tokens": 200,
                    "output_tokens": 40
                }
            }
        });
        fs::write(&sub_jsonl, format!("{}\n", sub_line)).unwrap();

        let source = ClaudeCodeUsageSource::with_roots(vec![dir.clone()]);
        let cursors = MemoryCursorStore::default();
        let now_ms = chrono::Local::now().timestamp_millis();
        let since_ts = now_ms - 86_400_000;
        let settle_before = now_ms + 60_000;

        let b1 = source.scan(&cursors, since_ts, settle_before);
        assert!(b1.warnings.is_empty());
        assert_eq!(b1.records.len(), 2);

        let main_rec = b1
            .records
            .iter()
            .find(|r| r.ext_id == "claude:msg_1:req_1")
            .expect("应按 msg_id + requestId 生成 ext_id 并同批末写覆盖");
        assert_eq!(main_rec.agent_id, "claude");
        assert!(!main_rec.usage.input_includes_cache);
        assert_eq!(main_rec.usage.input_tokens, 100);
        assert_eq!(main_rec.usage.cache_read_tokens, 500);
        assert_eq!(main_rec.usage.cache_creation_tokens, 50);
        assert_eq!(main_rec.usage.output_tokens, 180);
        assert!((main_rec.usage.upstream_cost - 0.042).abs() < 1e-9);
        assert_eq!(main_rec.provider_hint.as_deref(), Some("anthropic"));

        let sub_rec = b1
            .records
            .iter()
            .find(|r| r.model == "claude-haiku-4-5")
            .expect("应扫描到 subagents 目录中的子代理记录");
        assert!(sub_rec.ext_id.ends_with(":uuid-sub-1"));

        // 追加一条流式更新，跨批次增量扫描仍返回同一 ext_id 并覆盖最新 output_tokens
        {
            let mut f = fs::OpenOptions::new().append(true).open(&main_jsonl).unwrap();
            let ts4 = (now - chrono::Duration::seconds(10)).to_rfc3339();
            let update_line = json!({
                "type": "assistant",
                "timestamp": ts4,
                "requestId": "req_1",
                "message": {
                    "id": "msg_1",
                    "model": "claude-sonnet-4-5",
                    "usage": {
                        "input_tokens": 100,
                        "cache_read_input_tokens": 500,
                        "cache_creation_input_tokens": 50,
                        "output_tokens": 240
                    }
                }
            });
            writeln!(f, "{}", update_line).unwrap();
        }

        let b2 = source.scan(&cursors, since_ts, settle_before + 60_000);
        assert_eq!(b2.records.len(), 1);
        assert_eq!(b2.records[0].ext_id, "claude:msg_1:req_1");
        assert_eq!(b2.records[0].usage.output_tokens, 240);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unsettled_file_is_skipped_until_settled() {
        let dir = temp_test_dir("settle");
        let sess_dir = dir.join("proj-b");
        fs::create_dir_all(&sess_dir).unwrap();
        let jsonl = sess_dir.join("active.jsonl");

        let now_ms = chrono::Local::now().timestamp_millis();
        let line = json!({
            "type": "assistant",
            "timestamp": now_ms,
            "requestId": "req_active",
            "message": {
                "id": "msg_active",
                "model": "claude-sonnet-4-5",
                "usage": { "input_tokens": 50, "output_tokens": 20 }
            }
        });
        fs::write(&jsonl, format!("{}\n", line)).unwrap();

        let source = ClaudeCodeUsageSource::with_roots(vec![dir.clone()]);
        let cursors = MemoryCursorStore::default();
        // settle_before 设得非常早，保证文件 mtime_ms > settle_before
        let b_skip = source.scan(&cursors, now_ms - 86_400_000, now_ms - 60_000);
        assert!(b_skip.records.is_empty());

        // 等落稳后再次扫描即可读出
        let b_ok = source.scan(&cursors, now_ms - 86_400_000, now_ms + 60_000);
        assert_eq!(b_ok.records.len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
