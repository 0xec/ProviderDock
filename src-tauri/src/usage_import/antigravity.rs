//! Antigravity (`~/.gemini/antigravity*/brain/*/.system_generated/logs/transcript.jsonl`) 本地用量只读增量解析器。

use crate::paths::expand_home;
use crate::protocol::ir::Usage;
use crate::storage::ImportCursorRow;
use crate::usage_import::jsonl::{parse_timestamp_ms, path_mtime_size, read_new_lines};
use crate::usage_import::{CursorStore, DedupMode, LocalUsageRecord, ScanBatch, UsageSource};
use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

const AGENT_ID: &str = "antigravity";

#[derive(Default)]
pub struct AntigravityUsageSource {
    custom_roots: Option<Vec<PathBuf>>,
}

impl AntigravityUsageSource {
    #[allow(dead_code)]
    pub fn with_roots(roots: Vec<PathBuf>) -> Self {
        Self {
            custom_roots: Some(roots),
        }
    }

    fn resolve_roots(&self) -> Vec<PathBuf> {
        if let Some(roots) = &self.custom_roots {
            return roots.clone();
        }
        vec![
            expand_home("~/.gemini/antigravity/brain"),
            expand_home("~/.gemini/antigravity-cli/brain"),
        ]
    }
}

#[derive(Default, Serialize, Deserialize)]
struct AntigravityCursorState {
    #[serde(default)]
    last_model: String,
    #[serde(default)]
    line_count: u64,
}

struct TranscriptTarget {
    conv_id: String,
    path: PathBuf,
    mtime_ms: i64,
    size: i64,
}

fn discover_transcripts(roots: &[PathBuf], min_mtime_ms: i64) -> Vec<TranscriptTarget> {
    let mut out = Vec::new();
    for root in roots {
        if !root.exists() {
            continue;
        }
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let conv_dir = entry.path();
            let Some(conv_id) = conv_dir
                .file_name()
                .and_then(|s| s.to_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
            else {
                continue;
            };
            let transcript = conv_dir
                .join(".system_generated")
                .join("logs")
                .join("transcript.jsonl");
            let Ok(meta) = fs::symlink_metadata(&transcript) else {
                continue;
            };
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                continue;
            }
            let Some((mtime_ms, size)) = path_mtime_size(&transcript) else {
                continue;
            };
            if mtime_ms < min_mtime_ms {
                continue;
            }
            out.push(TranscriptTarget {
                conv_id,
                path: transcript,
                mtime_ms,
                size,
            });
        }
    }
    out.sort_by(|a, b| a.mtime_ms.cmp(&b.mtime_ms).then_with(|| a.path.cmp(&b.path)));
    out
}

fn json_non_neg_i64(obj: &Value, key: &str) -> i64 {
    let Some(val) = obj.get(key) else {
        return 0;
    };
    if let Some(n) = val.as_i64() {
        return n.max(0);
    }
    if let Some(u) = val.as_u64() {
        return u.min(i64::MAX as u64) as i64;
    }
    if let Some(f) = val.as_f64() {
        if f.is_finite() && f >= 0.0 {
            return f.round() as i64;
        }
    }
    0
}

fn parse_antigravity_line(
    line: &str,
    conv_id: &str,
    state: &mut AntigravityCursorState,
    since_ts_ms: i64,
) -> Option<LocalUsageRecord> {
    let obj: Value = serde_json::from_str(line).ok()?;
    let entry_type = obj.get("type").and_then(|v| v.as_str())?;
    if entry_type != "PLANNER_RESPONSE" && entry_type != "CHECKPOINT" {
        return None;
    }

    let input_tokens = json_non_neg_i64(&obj, "input_tokens");
    let output_tokens = json_non_neg_i64(&obj, "output_tokens");
    let cache_read_tokens = json_non_neg_i64(&obj, "cache_read_tokens");
    if input_tokens + output_tokens + cache_read_tokens <= 0 {
        return None;
    }

    let raw_model = obj
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let model = match entry_type {
        "PLANNER_RESPONSE" => {
            if let Some(m) = raw_model {
                state.last_model = m.to_string();
                m.to_string()
            } else {
                state.last_model.clone()
            }
        }
        "CHECKPOINT" => match raw_model {
            Some(m) => m.to_string(),
            None if !state.last_model.is_empty() => state.last_model.clone(),
            None => "compaction".to_string(),
        },
        _ => return None,
    };

    let ts_ms = obj.get("created_at").and_then(parse_timestamp_ms)?;
    if ts_ms < since_ts_ms {
        return None;
    }

    let status = if obj.get("status").and_then(|v| v.as_str()) == Some("ERROR") {
        500
    } else {
        0
    };
    let error_body = if status >= 400 {
        obj.get("error_message")
            .or_else(|| obj.get("error"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    } else {
        String::new()
    };

    let step_index = obj
        .get("step_index")
        .and_then(|v| v.as_i64())
        .map(|n| n.to_string())
        .unwrap_or_else(|| format!("line-{}", state.line_count));

    Some(LocalUsageRecord {
        ext_id: format!("antigravity:{}:{}", conv_id, step_index),
        agent_id: AGENT_ID.into(),
        ts_ms,
        model,
        provider_hint: Some("Antigravity".into()),
        sub_name: None,
        usage: Usage {
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_creation_tokens: 0,
            input_includes_cache: false,
            upstream_cost: 0.0,
        },
        duration_ms: None,
        ttft_ms: None,
        status,
        error_body,
    })
}

fn scan_transcript(
    target: &TranscriptTarget,
    cursors: &dyn CursorStore,
    since_ts_ms: i64,
    batch: &mut ScanBatch,
) {
    let source_key = target.path.to_string_lossy().into_owned();
    let prev = cursors.load(AGENT_ID, &source_key);
    if let Some(cur) = &prev {
        if cur.file_size == target.size && cur.mtime_ms == target.mtime_ms {
            return;
        }
    }

    let prev_offset = prev.as_ref().map(|c| c.byte_offset).unwrap_or(0);
    let mut state: AntigravityCursorState = prev
        .as_ref()
        .and_then(|c| serde_json::from_str(&c.state_json).ok())
        .unwrap_or_default();

    let read_res = match read_new_lines(&target.path, prev_offset) {
        Ok(r) => r,
        Err(e) => {
            batch.warnings.push(format!(
                "读取 Antigravity transcript 失败 ({}): {}",
                Path::display(&target.path),
                e
            ));
            return;
        }
    };

    if read_res.truncated {
        state.last_model.clear();
        state.line_count = 0;
    }

    for line in &read_res.lines {
        state.line_count += 1;
        if let Some(rec) = parse_antigravity_line(line, &target.conv_id, &mut state, since_ts_ms) {
            batch.records.push(rec);
        }
    }

    let state_json = serde_json::to_string(&state).unwrap_or_else(|_| "{}".into());
    cursors.save(&ImportCursorRow {
        agent_id: AGENT_ID.into(),
        source_key,
        file_size: read_res.file_size,
        mtime_ms: read_res.mtime_ms,
        byte_offset: read_res.new_offset,
        state_json,
        updated_at: Local::now().timestamp_millis(),
    });
}

impl UsageSource for AntigravityUsageSource {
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
        let mut batch = ScanBatch::default();
        let targets = discover_transcripts(&self.resolve_roots(), since_ts_ms);
        for target in targets {
            if target.mtime_ms > settle_before_ts_ms {
                continue;
            }
            scan_transcript(&target, cursors, since_ts_ms, &mut batch);
        }
        batch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::modelsdev::ModelsDev;
    use crate::usage_import::pricing::format_local_usage_row;
    use crate::usage_import::MemoryCursorStore;
    use serde_json::json;
    use std::io::Write;

    fn temp_ag_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "providerdock-ag-test-{}-{}-{}",
            name,
            std::process::id(),
            Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn parses_planner_checkpoint_inheritance_error_status_and_truncation() {
        let root = temp_ag_dir("brain");
        let conv_id = "fc77b224-b03e-4af8-ba34-561b71b8813a";
        let logs_dir = root.join(conv_id).join(".system_generated").join("logs");
        fs::create_dir_all(&logs_dir).unwrap();
        let transcript = logs_dir.join("transcript.jsonl");

        // 无 .system_generated/logs/transcript.jsonl 的目录应被忽略
        fs::create_dir_all(root.join("tempmediaStorage")).unwrap();

        let now_ms = Local::now().timestamp_millis();
        let iso = |offset_ms: i64| {
            chrono::DateTime::from_timestamp_millis(now_ms + offset_ms)
                .unwrap()
                .to_rfc3339()
        };

        // 1) 无 model 的 CHECKPOINT 发生在任何 PLANNER_RESPONSE 之前 -> 填 "compaction"
        // 2) GENERIC / 0-token CHECKPOINT -> 跳过
        // 3) PLANNER_RESPONSE (DONE) -> 更新 last_model = "gemini-4-neon-medium"
        let lines_batch1 = [
            json!({
                "type": "CHECKPOINT",
                "step_index": 1,
                "created_at": iso(-180_000),
                "status": "DONE",
                "input_tokens": 1000,
                "output_tokens": 200,
                "cache_read_tokens": 500
            })
            .to_string(),
            json!({
                "type": "GENERIC",
                "step_index": 2,
                "created_at": iso(-170_000),
                "status": "ERROR",
                "input_tokens": 999,
                "output_tokens": 0,
                "cache_read_tokens": 0
            })
            .to_string(),
            json!({
                "type": "CHECKPOINT",
                "step_index": 3,
                "created_at": iso(-160_000),
                "status": "DONE",
                "input_tokens": 0,
                "output_tokens": 0,
                "cache_read_tokens": 0
            })
            .to_string(),
            json!({
                "type": "PLANNER_RESPONSE",
                "step_index": 4,
                "created_at": iso(-150_000),
                "model": "gemini-4-neon-medium",
                "status": "DONE",
                "input_tokens": 20301,
                "output_tokens": 738,
                "cache_read_tokens": 10000
            })
            .to_string(),
        ];
        fs::write(&transcript, format!("{}\n", lines_batch1.join("\n"))).unwrap();

        let source = AntigravityUsageSource::with_roots(vec![root.clone()]);
        let cursors = MemoryCursorStore::default();
        let since_ms = now_ms - 3_600_000;
        let settle_future = now_ms + 60_000;

        // 未落稳时整文件延后
        assert!(source
            .scan(&cursors, since_ms, now_ms - 600_000)
            .records
            .is_empty());

        let b1 = source.scan(&cursors, since_ms, settle_future);
        assert_eq!(b1.records.len(), 2);
        assert_eq!(b1.records[0].ext_id, format!("antigravity:{}:1", conv_id));
        assert_eq!(b1.records[0].model, "compaction");
        assert!(!b1.records[0].usage.input_includes_cache);
        assert_eq!(b1.records[1].ext_id, format!("antigravity:{}:4", conv_id));
        assert_eq!(b1.records[1].model, "gemini-4-neon-medium");
        assert_eq!(b1.records[1].provider_hint.as_deref(), Some("Antigravity"));
        assert_eq!(b1.records[1].usage.upstream_cost, 0.0);

        // 验证与 pricing.rs 联动格式化
        let md = ModelsDev::new();
        let row = format_local_usage_row(&b1.records[1], &[], &md);
        assert_eq!(row["sub"], "Antigravity");
        assert_eq!(row["input"], "30301");
        assert_eq!(row["cache"], "10000");

        // 2) 增量追加：CHECKPOINT 继承 last_model + ERROR 状态的 PLANNER_RESPONSE
        {
            let mut f = fs::OpenOptions::new().append(true).open(&transcript).unwrap();
            let cp = json!({
                "type": "CHECKPOINT",
                "step_index": 5,
                "created_at": iso(-100_000),
                "model": null,
                "status": "DONE",
                "input_tokens": 4627,
                "output_tokens": 6720,
                "cache_read_tokens": 511924
            })
            .to_string();
            let err = json!({
                "type": "PLANNER_RESPONSE",
                "step_index": 6,
                "created_at": iso(-90_000),
                "model": "gemini-4-neon-high",
                "status": "ERROR",
                "input_tokens": 2387,
                "output_tokens": 9177,
                "cache_read_tokens": 145904,
                "error_message": "rate limited"
            })
            .to_string();
            writeln!(f, "{}", cp).unwrap();
            writeln!(f, "{}", err).unwrap();
        }

        let b2 = source.scan(&cursors, since_ms, settle_future);
        assert_eq!(b2.records.len(), 2);
        assert_eq!(b2.records[0].ext_id, format!("antigravity:{}:5", conv_id));
        assert_eq!(b2.records[0].model, "gemini-4-neon-medium");
        assert_eq!(b2.records[0].status, 0);

        assert_eq!(b2.records[1].ext_id, format!("antigravity:{}:6", conv_id));
        assert_eq!(b2.records[1].model, "gemini-4-neon-high");
        assert_eq!(b2.records[1].status, 500);
        assert_eq!(b2.records[1].error_body, "rate limited");

        // 3) 文件截断后应清空 last_model，新的无 model CHECKPOINT 回退为 "compaction"
        let truncated_cp = json!({
            "type": "CHECKPOINT",
            "step_index": 1,
            "created_at": iso(-10_000),
            "status": "DONE",
            "input_tokens": 500,
            "output_tokens": 50,
            "cache_read_tokens": 100
        })
        .to_string();
        fs::write(&transcript, format!("{}\n", truncated_cp)).unwrap();

        let b3 = source.scan(&cursors, since_ms, settle_future);
        assert_eq!(b3.records.len(), 1);
        assert_eq!(b3.records[0].model, "compaction");

        let _ = fs::remove_dir_all(&root);
    }
}
