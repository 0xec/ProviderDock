//! OMP (`~/.omp/agent/sessions/**/*.jsonl`) 本地用量只读增量解析器。

use crate::agents::LEGACY_PROVIDER_KEY;
use crate::paths::expand_home;
use crate::protocol::ir::Usage;
use crate::storage::ImportCursorRow;
use crate::usage_import::jsonl::{discover_files, parse_timestamp_ms, read_new_lines};
use crate::usage_import::{CursorStore, DedupMode, LocalUsageRecord, ScanBatch, UsageSource};
use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;

const AGENT_ID: &str = "omp";

#[derive(Default)]
pub struct OmpUsageSource {
    custom_roots: Option<Vec<PathBuf>>,
}

impl OmpUsageSource {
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
        if let Some(omp_dir) = env_non_empty("OMP_CODING_AGENT_DIR") {
            return vec![expand_home(&omp_dir.to_string_lossy()).join("sessions")];
        }
        if let Some(omp_home) = env_non_empty("OMP_HOME") {
            return vec![expand_home(&omp_home.to_string_lossy())
                .join("agent")
                .join("sessions")];
        }
        vec![expand_home("~/.omp/agent/sessions")]
    }
}

#[derive(Default, Serialize, Deserialize)]
struct OmpCursorState {
    #[serde(default)]
    line_count: u64,
}

fn env_non_empty(key: &str) -> Option<PathBuf> {
    std::env::var_os(key).and_then(|v| {
        let s = v.to_string_lossy();
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed))
        }
    })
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

fn json_rounded_i64(val: &Value) -> Option<i64> {
    if let Some(n) = val.as_i64() {
        return (n >= 0).then_some(n);
    }
    if let Some(u) = val.as_u64() {
        return Some(u.min(i64::MAX as u64) as i64);
    }
    if let Some(f) = val.as_f64() {
        if f.is_finite() && f >= 0.0 {
            return Some(f.round() as i64);
        }
    }
    None
}

fn normalize_provider_hint(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && *s != "providerdock" && *s != LEGACY_PROVIDER_KEY)
        .map(str::to_string)
}

fn parse_omp_line(
    line: &str,
    file_stem: &str,
    line_no: u64,
    since_ts_ms: i64,
) -> Option<LocalUsageRecord> {
    let obj: Value = serde_json::from_str(line).ok()?;
    let entry_type = obj.get("type").and_then(|v| v.as_str())?;

    let (container, ts_ms) = match entry_type {
        "message" => {
            let msg = obj.get("message")?;
            if msg.get("role").and_then(|v| v.as_str()) != Some("assistant") {
                return None;
            }
            let ts = msg
                .get("timestamp")
                .and_then(parse_timestamp_ms)
                .or_else(|| obj.get("timestamp").and_then(parse_timestamp_ms))?;
            (msg, ts)
        }
        "model_usage" => {
            let ts = obj.get("timestamp").and_then(parse_timestamp_ms)?;
            (&obj, ts)
        }
        _ => return None,
    };

    if ts_ms < since_ts_ms {
        return None;
    }

    let usage_obj = container.get("usage").filter(|v| v.is_object())?;
    let stop_reason = container
        .get("stopReason")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let status = if stop_reason == "error" { 500 } else { 0 };

    let input_tokens = json_non_neg_i64(usage_obj, "input");
    let cache_read_tokens = json_non_neg_i64(usage_obj, "cacheRead");
    let cache_creation_tokens = json_non_neg_i64(usage_obj, "cacheWrite");
    // OMP 的 usage.output 已含 reasoningTokens，不重复叠加。
    let output_tokens = json_non_neg_i64(usage_obj, "output");

    if status == 0
        && input_tokens == 0
        && output_tokens == 0
        && cache_read_tokens == 0
        && cache_creation_tokens == 0
    {
        return None;
    }

    let upstream_cost = usage_obj
        .get("cost")
        .and_then(|c| c.get("total"))
        .and_then(|v| v.as_f64())
        .filter(|&c| c.is_finite() && c > 0.0)
        .unwrap_or(0.0);

    let model = container
        .get("model")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let provider_hint = normalize_provider_hint(container.get("provider").and_then(|v| v.as_str()));
    let duration_ms = container.get("duration").and_then(json_rounded_i64);
    let ttft_ms = container.get("ttft").and_then(json_rounded_i64);
    let error_body = if status >= 400 {
        container
            .get("errorMessage")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    } else {
        String::new()
    };

    let entry_id_or_line = obj
        .get("id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| line_no.to_string());

    Some(LocalUsageRecord {
        ext_id: format!("omp:{}:{}", file_stem, entry_id_or_line),
        agent_id: AGENT_ID.into(),
        ts_ms,
        model,
        provider_hint,
        sub_name: None,
        usage: Usage {
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_creation_tokens,
            input_includes_cache: false,
            upstream_cost,
        },
        duration_ms,
        ttft_ms,
        status,
        error_body,
    })
}

impl UsageSource for OmpUsageSource {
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

        for root in self.resolve_roots() {
            let files = discover_files(&root, &["jsonl"], Some(since_ts_ms));
            for file in files {
                // 仍在写入期内的文件延后一轮读取，避免半行或统计未落稳。
                if file.mtime_ms > settle_before_ts_ms {
                    continue;
                }
                let source_key = file.path.to_string_lossy().into_owned();
                let prev = cursors.load(AGENT_ID, &source_key);
                if let Some(cur) = &prev {
                    if cur.file_size == file.size && cur.mtime_ms == file.mtime_ms {
                        continue;
                    }
                }

                let prev_offset = prev.as_ref().map(|c| c.byte_offset).unwrap_or(0);
                let mut state: OmpCursorState = prev
                    .as_ref()
                    .and_then(|c| serde_json::from_str(&c.state_json).ok())
                    .unwrap_or_default();

                let read_res = match read_new_lines(&file.path, prev_offset) {
                    Ok(r) => r,
                    Err(e) => {
                        batch
                            .warnings
                            .push(format!("读取 omp 日志失败 ({}): {}", file.path.display(), e));
                        continue;
                    }
                };

                if read_res.truncated {
                    state.line_count = 0;
                }

                let file_stem = file
                    .path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("session");

                for line in &read_res.lines {
                    state.line_count += 1;
                    if let Some(rec) = parse_omp_line(line, file_stem, state.line_count, since_ts_ms)
                    {
                        batch.records.push(rec);
                    }
                }

                cursors.save(&ImportCursorRow {
                    agent_id: AGENT_ID.into(),
                    source_key,
                    file_size: read_res.file_size,
                    mtime_ms: read_res.mtime_ms,
                    byte_offset: read_res.new_offset,
                    state_json: json!({ "line_count": state.line_count }).to_string(),
                    updated_at: Local::now().timestamp_millis(),
                });
            }
        }

        batch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage_import::MemoryCursorStore;
    use std::fs;
    use std::io::Write;

    fn temp_omp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "providerdock-omp-test-{}-{}-{}",
            name,
            std::process::id(),
            Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn parses_message_model_usage_error_and_incremental_append() {
        let dir = temp_omp_dir("inc");
        let sess_dir = dir.join("-repo-demo");
        fs::create_dir_all(&sess_dir).unwrap();
        let file_path = sess_dir.join("2026-12-10T14-24-22-100Z_01a26057.jsonl");

        let now_ms = Local::now().timestamp_millis();
        let t1 = now_ms - 60_000;
        let t2 = now_ms - 50_000;
        let t3 = now_ms - 40_000;

        // 包含：1) user 消息（跳过）；2) assistant 消息（含浮点 duration/ttft 与精确 cost）；3) model_usage 事件
        let initial_lines = [
            json!({
                "type": "message",
                "id": "u1",
                "timestamp": "2026-12-10T14:24:40.000Z",
                "message": { "role": "user", "content": "hi" }
            })
            .to_string(),
            json!({
                "type": "message",
                "id": "8eabc836",
                "timestamp": t1 - 5_000,
                "message": {
                    "role": "assistant",
                    "api": "openai-completions",
                    "provider": "fundeai",
                    "model": "qwen4-35b-a3b-fp8",
                    "usage": {
                        "input": 18704,
                        "output": 162,
                        "cacheRead": 400,
                        "cacheWrite": 120,
                        "reasoningTokens": 80,
                        "totalTokens": 19386,
                        "cost": { "input": 0.0007, "output": 0.0001, "total": 0.00079676 }
                    },
                    "stopReason": "toolUse",
                    "duration": 1917.6,
                    "ttft": 1614.4,
                    "timestamp": t1
                }
            })
            .to_string(),
            json!({
                "type": "model_usage",
                "id": "f483d498",
                "timestamp": t2,
                "purpose": "title-fork",
                "provider": "providerdock",
                "model": "gpt-5",
                "usage": {
                    "input": 1000,
                    "output": 85,
                    "cacheRead": 0,
                    "cacheWrite": 0,
                    "cost": { "total": 0.0005 }
                },
                "stopReason": "stop",
                "duration": 1044.2,
                "ttft": 688.8
            })
            .to_string(),
        ];
        fs::write(&file_path, format!("{}\n", initial_lines.join("\n"))).unwrap();

        let source = OmpUsageSource::with_roots(vec![dir.clone()]);
        let cursors = MemoryCursorStore::default();
        let since_ms = now_ms - 3_600_000;
        let settle_future = now_ms + 60_000;

        // settle 未到时整文件延后
        let b_unsettled = source.scan(&cursors, since_ms, now_ms - 600_000);
        assert!(b_unsettled.records.is_empty());

        // 第一次扫描读取 2 条有效记录
        let b1 = source.scan(&cursors, since_ms, settle_future);
        assert_eq!(b1.records.len(), 2);

        let r0 = &b1.records[0];
        assert_eq!(r0.ext_id, "omp:2026-12-10T14-24-22-100Z_01a26057:8eabc836");
        assert_eq!(r0.ts_ms, t1);
        assert_eq!(r0.model, "qwen4-35b-a3b-fp8");
        assert_eq!(r0.provider_hint.as_deref(), Some("fundeai"));
        assert!(!r0.usage.input_includes_cache);
        assert_eq!(r0.usage.input_tokens, 18704);
        assert_eq!(r0.usage.output_tokens, 162); // 不叠加 reasoningTokens
        assert_eq!(r0.usage.cache_read_tokens, 400);
        assert_eq!(r0.usage.cache_creation_tokens, 120);
        assert!((r0.usage.upstream_cost - 0.00079676).abs() < 1e-9);
        assert_eq!(r0.duration_ms, Some(1918));
        assert_eq!(r0.ttft_ms, Some(1614));
        assert_eq!(r0.status, 0);

        let r1 = &b1.records[1];
        assert_eq!(r1.ext_id, "omp:2026-12-10T14-24-22-100Z_01a26057:f483d498");
        assert_eq!(r1.provider_hint, None); // providerdock 不作为外部 provider_hint
        assert_eq!(r1.duration_ms, Some(1044));
        assert_eq!(r1.ttft_ms, Some(689));

        // 幂等重扫无新增
        let b2 = source.scan(&cursors, since_ms, settle_future);
        assert!(b2.records.is_empty());

        // 追加无 id 的 error 事件（回退顶层 timestamp + 行号生成 ext_id）
        {
            let mut f = fs::OpenOptions::new().append(true).open(&file_path).unwrap();
            let err_line = json!({
                "type": "message",
                "timestamp": t3,
                "message": {
                    "role": "assistant",
                    "provider": "fundeai",
                    "model": "qwen4-35b-a3b-fp8",
                    "usage": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "cost": { "total": 0 } },
                    "stopReason": "error",
                    "errorMessage": "ECONNRESET: socket closed"
                }
            })
            .to_string();
            writeln!(f, "{}", err_line).unwrap();
        }
        let b3 = source.scan(&cursors, since_ms, settle_future);
        assert_eq!(b3.records.len(), 1);
        assert_eq!(b3.records[0].ext_id, "omp:2026-12-10T14-24-22-100Z_01a26057:4");
        assert_eq!(b3.records[0].ts_ms, t3);
        assert_eq!(b3.records[0].status, 500);
        assert_eq!(b3.records[0].error_body, "ECONNRESET: socket closed");

        let _ = fs::remove_dir_all(&dir);
    }
}
