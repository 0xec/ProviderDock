//! Codex 本地用量只读增量解析器（扫描 `sessions/**/*.jsonl` 与 `archived_sessions/**/*.jsonl`）。

use crate::protocol::ir::Usage;
use crate::storage::ImportCursorRow;
use crate::usage_import::jsonl::{discover_files, parse_timestamp_ms, read_new_lines};
use crate::usage_import::{CursorStore, DedupMode, LocalUsageRecord, ScanBatch, UsageSource};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const AGENT_ID: &str = "codex";

/// Codex `total_token_usage` / `last_token_usage` 结构。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CodexTotals {
    #[serde(default)]
    pub input_tokens: i64,
    #[serde(default)]
    pub cached_input_tokens: i64,
    #[serde(default)]
    pub output_tokens: i64,
    #[serde(default)]
    pub reasoning_output_tokens: i64,
    #[serde(default)]
    pub total_tokens: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CodexCursorState {
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    prev_total: Option<CodexTotals>,
    #[serde(default)]
    line_count: usize,
}

/// Codex 本地用量数据源。
#[derive(Clone, Debug, Default)]
pub struct CodexUsageSource {
    /// 测试或自定义场景注入的 `CODEX_HOME` 根目录。
    pub codex_home_override: Option<PathBuf>,
}

impl CodexUsageSource {
    #[allow(dead_code)]
    pub fn with_codex_home(codex_home: PathBuf) -> Self {
        Self {
            codex_home_override: Some(codex_home),
        }
    }

    fn codex_home(&self) -> PathBuf {
        if let Some(ref dir) = self.codex_home_override {
            return dir.clone();
        }
        if let Some(env_home) = std::env::var_os("CODEX_HOME").filter(|v| !v.is_empty()) {
            return PathBuf::from(env_home);
        }
        crate::paths::expand_home("~/.codex")
    }
}

impl UsageSource for CodexUsageSource {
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
        let codex_home = self.codex_home();
        let roots = [
            codex_home.join("sessions"),
            codex_home.join("archived_sessions"),
        ];

        let mut seen_files: HashSet<PathBuf> = HashSet::new();
        for root in &roots {
            if !root.is_dir() {
                continue;
            }
            let files = discover_files(root, &["jsonl"], Some(since_ts_ms));
            for file in files {
                if !seen_files.insert(file.path.clone()) {
                    continue;
                }
                if file.mtime_ms > settle_before_ts_ms {
                    continue;
                }

                let source_key = file.path.to_string_lossy().into_owned();
                let prev_cursor = cursors.load(AGENT_ID, &source_key);
                if let Some(ref c) = prev_cursor {
                    if c.mtime_ms == file.mtime_ms
                        && c.file_size == file.size
                        && c.byte_offset >= file.size
                    {
                        continue;
                    }
                }

                let prev_offset = prev_cursor.as_ref().map(|c| c.byte_offset).unwrap_or(0);
                let mut state: CodexCursorState = prev_cursor
                    .as_ref()
                    .and_then(|c| serde_json::from_str::<CodexCursorState>(&c.state_json).ok())
                    .unwrap_or_default();

                let read_res = match read_new_lines(&file.path, prev_offset) {
                    Ok(r) => r,
                    Err(e) => {
                        batch.warnings.push(format!(
                            "读取 Codex 会话文件失败 ({}): {}",
                            file.path.display(),
                            e
                        ));
                        continue;
                    }
                };

                if read_res.truncated {
                    state = CodexCursorState::default();
                }

                let rel_fallback = relative_path_key(&codex_home, &file.path);

                for line in &read_res.lines {
                    state.line_count += 1;
                    let line_no = state.line_count;
                    let Ok(val) = serde_json::from_str::<Value>(line) else {
                        continue;
                    };

                    let entry_type = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    let payload = val.get("payload");

                    match entry_type {
                        "session_meta" => {
                            if let Some(sid) = payload
                                .and_then(|p| p.get("id"))
                                .or_else(|| val.get("id"))
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                state.session_id = Some(sid.to_string());
                            }
                            if let Some(prov) = payload
                                .and_then(|p| p.get("model_provider"))
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                state.provider = Some(prov.to_string());
                            }
                        }
                        "turn_context" => {
                            if let Some(model) = payload
                                .and_then(|p| p.get("model"))
                                .and_then(|v| v.as_str())
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                state.model = Some(model.to_string());
                            }
                        }
                        "event_msg" => {
                            let is_token_count = payload
                                .and_then(|p| p.get("type"))
                                .and_then(|v| v.as_str())
                                == Some("token_count");
                            if !is_token_count {
                                continue;
                            }
                            let Some(p) = payload else {
                                continue;
                            };
                            let info_val = match p.get("info") {
                                Some(v) if v.is_null() => continue,
                                Some(v) => v,
                                None => {
                                    if p.get("total_token_usage").is_some()
                                        || p.get("last_token_usage").is_some()
                                    {
                                        p
                                    } else {
                                        continue;
                                    }
                                }
                            };
                            if !info_val.is_object() {
                                continue;
                            }

                            let total_opt = info_val
                                .get("total_token_usage")
                                .and_then(parse_codex_totals);
                            let last_opt = info_val
                                .get("last_token_usage")
                                .and_then(parse_codex_totals);

                            let chosen = match total_opt {
                                Some(curr_total) => {
                                    if state.prev_total.as_ref() == Some(&curr_total) {
                                        continue;
                                    }
                                    let regressed = state
                                        .prev_total
                                        .as_ref()
                                        .is_some_and(|prev| has_regression(prev, &curr_total));
                                    if regressed {
                                        state.prev_total = Some(curr_total);
                                        match last_opt.filter(totals_non_zero) {
                                            Some(l) => l,
                                            None => continue,
                                        }
                                    } else {
                                        let diff = match state.prev_total.as_ref() {
                                            Some(prev) => positive_diff(prev, &curr_total),
                                            None => curr_total.clone(),
                                        };
                                        state.prev_total = Some(curr_total);
                                        match last_opt.filter(totals_non_zero) {
                                            Some(l) => l,
                                            None => diff,
                                        }
                                    }
                                }
                                None => match last_opt.filter(totals_non_zero) {
                                    Some(l) => l,
                                    None => continue,
                                },
                            };

                            if !totals_non_zero(&chosen) {
                                continue;
                            }

                            let ts_ms = val
                                .get("timestamp")
                                .and_then(parse_timestamp_ms)
                                .unwrap_or(read_res.mtime_ms);
                            if ts_ms < since_ts_ms || ts_ms > settle_before_ts_ms {
                                continue;
                            }

                            let model = info_val
                                .get("model")
                                .and_then(|v| v.as_str())
                                .or_else(|| p.get("model").and_then(|v| v.as_str()))
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .or_else(|| state.model.clone())
                                .unwrap_or_default();

                            let provider_hint = state
                                .provider
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .or_else(|| Some("openai".to_string()));

                            let session_or_rel = state
                                .session_id
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .unwrap_or(&rel_fallback);

                            batch.records.push(LocalUsageRecord {
                                ext_id: format!("codex:{}:{}", session_or_rel, line_no),
                                agent_id: AGENT_ID.to_string(),
                                ts_ms,
                                model,
                                provider_hint,
                                sub_name: None,
                                usage: Usage {
                                    input_tokens: chosen.input_tokens,
                                    // Codex output_tokens 已包含 reasoning_output_tokens，不重复叠加
                                    output_tokens: chosen.output_tokens,
                                    cache_read_tokens: chosen.cached_input_tokens,
                                    cache_creation_tokens: 0,
                                    input_includes_cache: true,
                                    upstream_cost: 0.0,
                                },
                                duration_ms: None,
                                ttft_ms: None,
                                status: 0,
                                error_body: String::new(),
                            });
                        }
                        _ => {}
                    }
                }

                let state_json = serde_json::to_string(&state).unwrap_or_else(|_| "{}".to_string());
                cursors.save(&ImportCursorRow {
                    agent_id: AGENT_ID.to_string(),
                    source_key,
                    file_size: read_res.file_size,
                    mtime_ms: read_res.mtime_ms,
                    byte_offset: read_res.new_offset,
                    state_json,
                    updated_at: chrono::Local::now().timestamp_millis(),
                });
            }
        }

        batch
    }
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

fn parse_codex_totals(val: &Value) -> Option<CodexTotals> {
    let obj = val.as_object()?;
    let cached = obj
        .get("cached_input_tokens")
        .map(|v| json_i64(Some(v)))
        .or_else(|| {
            obj.get("input_tokens_details")
                .and_then(|d| d.get("cached_tokens"))
                .map(|v| json_i64(Some(v)))
        })
        .unwrap_or(0);
    Some(CodexTotals {
        input_tokens: json_i64(obj.get("input_tokens")),
        cached_input_tokens: cached,
        output_tokens: json_i64(obj.get("output_tokens")),
        reasoning_output_tokens: json_i64(obj.get("reasoning_output_tokens")),
        total_tokens: json_i64(obj.get("total_tokens")),
    })
}

fn totals_non_zero(t: &CodexTotals) -> bool {
    t.input_tokens > 0 || t.cached_input_tokens > 0 || t.output_tokens > 0
}

fn has_regression(prev: &CodexTotals, curr: &CodexTotals) -> bool {
    curr.input_tokens < prev.input_tokens
        || curr.cached_input_tokens < prev.cached_input_tokens
        || curr.output_tokens < prev.output_tokens
        || curr.reasoning_output_tokens < prev.reasoning_output_tokens
        || curr.total_tokens < prev.total_tokens
}

fn positive_diff(prev: &CodexTotals, curr: &CodexTotals) -> CodexTotals {
    CodexTotals {
        input_tokens: (curr.input_tokens - prev.input_tokens).max(0),
        cached_input_tokens: (curr.cached_input_tokens - prev.cached_input_tokens).max(0),
        output_tokens: (curr.output_tokens - prev.output_tokens).max(0),
        reasoning_output_tokens: (curr.reasoning_output_tokens - prev.reasoning_output_tokens)
            .max(0),
        total_tokens: (curr.total_tokens - prev.total_tokens).max(0),
    }
}

fn relative_path_key(codex_home: &Path, file_path: &Path) -> String {
    match file_path.strip_prefix(codex_home) {
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => file_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("rollout.jsonl")
            .to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage_import::MemoryCursorStore;
    use serde_json::json;
    use std::fs;
    use std::io::Write;

    fn temp_test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "providerdock-codex-test-{}-{}-{}",
            name,
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn prev_total_dedup_diff_regression_and_null_info() {
        let dir = temp_test_dir("totals");
        let sess_dir = dir.join("sessions/2026/12/12");
        fs::create_dir_all(&sess_dir).unwrap();
        let rollout = sess_dir.join("rollout-2026-12-12-abc.jsonl");

        let base = chrono::Utc::now() - chrono::Duration::seconds(60);
        let ts = |sec: i64| (base + chrono::Duration::seconds(sec)).to_rfc3339();

        let initial_lines = [
            // 1. session_meta
            json!({
                "timestamp": ts(0),
                "type": "session_meta",
                "payload": { "id": "sess-xyz", "model_provider": "openai" }
            })
            .to_string(),
            // 2. turn_context
            json!({
                "timestamp": ts(1),
                "type": "turn_context",
                "payload": { "model": "gpt-5-codex" }
            })
            .to_string(),
            // 3. info: null（应跳过）
            json!({
                "timestamp": ts(2),
                "type": "event_msg",
                "payload": { "type": "token_count", "info": null }
            })
            .to_string(),
            // 4. 首次 token_count（total 与 last 一致）
            json!({
                "timestamp": ts(3),
                "type": "event_msg",
                "payload": {
                    "type": "token_count",
                    "info": {
                        "total_token_usage": {
                            "input_tokens": 1000,
                            "cached_input_tokens": 400,
                            "output_tokens": 200,
                            "reasoning_output_tokens": 80,
                            "total_tokens": 1200
                        },
                        "last_token_usage": {
                            "input_tokens": 1000,
                            "cached_input_tokens": 400,
                            "output_tokens": 200,
                            "reasoning_output_tokens": 80,
                            "total_tokens": 1200
                        }
                    }
                }
            })
            .to_string(),
            // 5. 重复广播（total_token_usage 完全相等，应跳过）
            json!({
                "timestamp": ts(4),
                "type": "event_msg",
                "payload": {
                    "type": "token_count",
                    "info": {
                        "total_token_usage": {
                            "input_tokens": 1000,
                            "cached_input_tokens": 400,
                            "output_tokens": 200,
                            "reasoning_output_tokens": 80,
                            "total_tokens": 1200
                        },
                        "last_token_usage": {
                            "input_tokens": 1000,
                            "cached_input_tokens": 400,
                            "output_tokens": 200,
                            "reasoning_output_tokens": 80,
                            "total_tokens": 1200
                        }
                    }
                }
            })
            .to_string(),
            // 6. 严格递增但缺少 last_token_usage -> 走正差分 (1500-1000=500, cached 600-400=200, output 320-200=120)
            json!({
                "timestamp": ts(5),
                "type": "event_msg",
                "payload": {
                    "type": "token_count",
                    "info": {
                        "total_token_usage": {
                            "input_tokens": 1500,
                            "cached_input_tokens": 600,
                            "output_tokens": 320,
                            "reasoning_output_tokens": 100,
                            "total_tokens": 1820
                        }
                    }
                }
            })
            .to_string(),
        ];
        fs::write(&rollout, format!("{}\n", initial_lines.join("\n"))).unwrap();

        let source = CodexUsageSource::with_codex_home(dir.clone());
        let cursors = MemoryCursorStore::default();
        let now_ms = chrono::Local::now().timestamp_millis();
        let since_ts = now_ms - 86_400_000;
        let settle_before = now_ms + 60_000;

        let b1 = source.scan(&cursors, since_ts, settle_before);
        assert!(b1.warnings.is_empty());
        assert_eq!(b1.records.len(), 2);

        assert_eq!(b1.records[0].ext_id, "codex:sess-xyz:4");
        assert_eq!(b1.records[0].model, "gpt-5-codex");
        assert_eq!(b1.records[0].provider_hint.as_deref(), Some("openai"));
        assert!(b1.records[0].usage.input_includes_cache);
        assert_eq!(b1.records[0].usage.input_tokens, 1000);
        assert_eq!(b1.records[0].usage.cache_read_tokens, 400);
        // output_tokens 不重复叠加 reasoning_output_tokens
        assert_eq!(b1.records[0].usage.output_tokens, 200);

        assert_eq!(b1.records[1].ext_id, "codex:sess-xyz:6");
        assert_eq!(b1.records[1].usage.input_tokens, 500);
        assert_eq!(b1.records[1].usage.cache_read_tokens, 200);
        assert_eq!(b1.records[1].usage.output_tokens, 120);

        // 追加：total 回退场景 + 扁平 payload 无 total_token_usage 场景
        {
            let mut f = fs::OpenOptions::new().append(true).open(&rollout).unwrap();
            let regressed_line = json!({
                "timestamp": ts(10),
                "type": "event_msg",
                "payload": {
                    "type": "token_count",
                    "info": {
                        "total_token_usage": {
                            "input_tokens": 900,
                            "cached_input_tokens": 100,
                            "output_tokens": 150,
                            "reasoning_output_tokens": 20,
                            "total_tokens": 1050
                        },
                        "last_token_usage": {
                            "input_tokens": 300,
                            "cached_input_tokens": 50,
                            "output_tokens": 70,
                            "reasoning_output_tokens": 10,
                            "total_tokens": 370
                        }
                    }
                }
            });
            let flat_line = json!({
                "timestamp": ts(11),
                "type": "event_msg",
                "payload": {
                    "type": "token_count",
                    "last_token_usage": {
                        "input_tokens": 111,
                        "cached_input_tokens": 11,
                        "output_tokens": 22,
                        "reasoning_output_tokens": 5,
                        "total_tokens": 133
                    }
                }
            });
            writeln!(f, "{}", regressed_line).unwrap();
            writeln!(f, "{}", flat_line).unwrap();
        }

        let b2 = source.scan(&cursors, since_ts, settle_before + 60_000);
        assert_eq!(b2.records.len(), 2);
        assert_eq!(b2.records[0].ext_id, "codex:sess-xyz:7");
        assert_eq!(b2.records[0].usage.input_tokens, 300);
        assert_eq!(b2.records[0].usage.cache_read_tokens, 50);
        assert_eq!(b2.records[0].usage.output_tokens, 70);

        assert_eq!(b2.records[1].ext_id, "codex:sess-xyz:8");
        assert_eq!(b2.records[1].usage.input_tokens, 111);
        assert_eq!(b2.records[1].usage.cache_read_tokens, 11);
        assert_eq!(b2.records[1].usage.output_tokens, 22);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn archived_sessions_are_scanned_and_truncated_file_resets_cursor() {
        let dir = temp_test_dir("archived_truncate");
        let arch_dir = dir.join("archived_sessions");
        fs::create_dir_all(&arch_dir).unwrap();
        let rollout = arch_dir.join("rollout-old.jsonl");

        let ts = (chrono::Utc::now() - chrono::Duration::seconds(30)).to_rfc3339();
        let line1 = json!({
            "timestamp": ts,
            "type": "event_msg",
            "payload": {
                "type": "token_count",
                "info": {
                    "last_token_usage": {
                        "input_tokens": 250,
                        "cached_input_tokens": 0,
                        "output_tokens": 50
                    }
                }
            }
        })
        .to_string();
        let padding = json!({ "timestamp": ts, "type": "note", "text": "x".repeat(200) }).to_string();
        fs::write(&rollout, format!("{}\n{}\n", line1, padding)).unwrap();

        let source = CodexUsageSource::with_codex_home(dir.clone());
        let cursors = MemoryCursorStore::default();
        let now_ms = chrono::Local::now().timestamp_millis();
        let since_ts = now_ms - 86_400_000;
        let settle_before = now_ms + 60_000;

        let b1 = source.scan(&cursors, since_ts, settle_before);
        assert_eq!(b1.records.len(), 1);
        // 无 session_meta 时回退使用相对路径
        assert_eq!(b1.records[0].ext_id, "codex:archived_sessions/rollout-old.jsonl:1");

        // 文件被截断并重写更短的内容，应自动重置游标并从第 1 行重新计数
        let line_new = json!({
            "timestamp": ts,
            "type": "event_msg",
            "payload": {
                "type": "token_count",
                "info": {
                    "last_token_usage": {
                        "input_tokens": 88,
                        "cached_input_tokens": 0,
                        "output_tokens": 19
                    }
                }
            }
        })
        .to_string();
        fs::write(&rollout, format!("{}\n", line_new)).unwrap();

        let b2 = source.scan(&cursors, since_ts, settle_before + 60_000);
        assert_eq!(b2.records.len(), 1);
        assert_eq!(b2.records[0].ext_id, "codex:archived_sessions/rollout-old.jsonl:1");
        assert_eq!(b2.records[0].usage.input_tokens, 88);
        assert_eq!(b2.records[0].usage.output_tokens, 19);

        let _ = fs::remove_dir_all(&dir);
    }
}
