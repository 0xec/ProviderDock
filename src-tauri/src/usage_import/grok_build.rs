//! Grok Build (`~/.grok/sessions/**/usage.json`) 本地用量只读解析器。

use crate::paths::expand_home;
use crate::protocol::ir::Usage;
use crate::storage::ImportCursorRow;
use crate::usage_import::jsonl::{discover_files, parse_timestamp_ms};
use crate::usage_import::{CursorStore, DedupMode, LocalUsageRecord, ScanBatch, UsageSource};
use chrono::Local;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

const AGENT_ID: &str = "grok-build";

#[derive(Default)]
pub struct GrokBuildUsageSource {
    custom_roots: Option<Vec<PathBuf>>,
}

impl GrokBuildUsageSource {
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
        vec![expand_home("~/.grok/sessions")]
    }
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

fn json_non_neg_f64(obj: &Value, key: &str) -> f64 {
    let Some(val) = obj.get(key) else {
        return 0.0;
    };
    if let Some(f) = val.as_f64() {
        return if f.is_finite() && f > 0.0 { f } else { 0.0 };
    }
    if let Some(n) = val.as_i64() {
        return if n > 0 { n as f64 } else { 0.0 };
    }
    if let Some(u) = val.as_u64() {
        return if u > 0 { u as f64 } else { 0.0 };
    }
    0.0
}

fn parse_grok_usage(stats: &Value) -> Usage {
    let input_tokens = json_non_neg_i64(stats, "inputTokens");
    let cache_read_tokens = json_non_neg_i64(stats, "cachedReadTokens");
    let cache_creation_tokens = json_non_neg_i64(stats, "cacheCreationTokens");
    // Grok Build 的 outputTokens 已包含 reasoningTokens，不重复叠加。
    let output_tokens = json_non_neg_i64(stats, "outputTokens");
    let cost_ticks = json_non_neg_f64(stats, "costUsdTicks");
    let upstream_cost = if cost_ticks > 0.0 {
        cost_ticks / 1e10
    } else {
        0.0
    };

    Usage {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_creation_tokens,
        input_includes_cache: true,
        upstream_cost,
    }
}

fn usage_has_data(u: &Usage) -> bool {
    u.input_tokens > 0
        || u.output_tokens > 0
        || u.cache_read_tokens > 0
        || u.cache_creation_tokens > 0
        || u.upstream_cost > 0.0
}

fn parse_usage_json(
    root: &Value,
    fallback_session_id: &str,
    since_ts_ms: i64,
) -> Vec<LocalUsageRecord> {
    let session_id = root
        .get("sessionId")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_session_id);
    let root_updated_at = root.get("updatedAt").and_then(parse_timestamp_ms);
    let Some(turns) = root.get("turns").and_then(|v| v.as_array()) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for (idx, turn) in turns.iter().enumerate() {
        let turn_number = turn
            .get("turnNumber")
            .and_then(|v| v.as_i64())
            .unwrap_or((idx + 1) as i64);

        let Some(ts_ms) = turn
            .get("endedAt")
            .and_then(parse_timestamp_ms)
            .or(root_updated_at)
        else {
            continue;
        };
        if ts_ms < since_ts_ms {
            continue;
        }

        if let Some(model_map) = turn.get("modelUsage").and_then(|v| v.as_object()) {
            if !model_map.is_empty() {
                // 使用 BTreeMap 保证多模型条目输出顺序稳定可预测。
                let sorted: BTreeMap<&str, &Value> = model_map
                    .iter()
                    .map(|(k, v)| (k.as_str(), v))
                    .collect();
                for (model_id, stats) in sorted {
                    let model = model_id.trim();
                    if model.is_empty() {
                        continue;
                    }
                    let usage = parse_grok_usage(stats);
                    if !usage_has_data(&usage) {
                        continue;
                    }
                    out.push(LocalUsageRecord {
                        ext_id: format!("grok-build:{}:t{}:{}", session_id, turn_number, model),
                        agent_id: AGENT_ID.into(),
                        ts_ms,
                        model: model.to_string(),
                        provider_hint: Some("xai".into()),
                        sub_name: None,
                        usage,
                        duration_ms: None,
                        ttft_ms: None,
                        status: 0,
                        error_body: String::new(),
                    });
                }
                continue;
            }
        }

        let primary_model = turn
            .get("primaryModelId")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        let usage = parse_grok_usage(turn);
        if primary_model.is_empty() && !usage_has_data(&usage) {
            continue;
        }
        out.push(LocalUsageRecord {
            ext_id: format!("grok-build:{}:t{}", session_id, turn_number),
            agent_id: AGENT_ID.into(),
            ts_ms,
            model: primary_model.to_string(),
            provider_hint: Some("xai".into()),
            sub_name: None,
            usage,
            duration_ms: None,
            ttft_ms: None,
            status: 0,
            error_body: String::new(),
        });
    }

    out
}

impl UsageSource for GrokBuildUsageSource {
    fn agent_id(&self) -> &'static str {
        AGENT_ID
    }

    fn dedup_mode(&self) -> DedupMode {
        DedupMode::TimeWindow {
            before_ms: 120_000,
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
            let files = discover_files(&root, &["json"], Some(since_ts_ms));
            for file in files {
                if file.path.file_name().and_then(|n| n.to_str()) != Some("usage.json") {
                    continue;
                }
                if file.mtime_ms > settle_before_ts_ms {
                    continue;
                }

                let source_key = file.path.to_string_lossy().into_owned();
                if let Some(cur) = cursors.load(AGENT_ID, &source_key) {
                    if cur.mtime_ms == file.mtime_ms && cur.file_size == file.size {
                        continue;
                    }
                }

                let content = match fs::read_to_string(&file.path) {
                    Ok(c) => c,
                    Err(e) => {
                        batch.warnings.push(format!(
                            "读取 Grok Build usage.json 失败 ({}): {}",
                            file.path.display(),
                            e
                        ));
                        continue;
                    }
                };
                let parsed: Value = match serde_json::from_str(&content) {
                    Ok(v) => v,
                    Err(e) => {
                        batch.warnings.push(format!(
                            "解析 Grok Build usage.json 失败 ({}): {}",
                            file.path.display(),
                            e
                        ));
                        continue;
                    }
                };

                let fallback_sid = file
                    .path
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|s| s.to_str())
                    .unwrap_or("session");
                batch
                    .records
                    .extend(parse_usage_json(&parsed, fallback_sid, since_ts_ms));

                cursors.save(&ImportCursorRow {
                    agent_id: AGENT_ID.into(),
                    source_key,
                    file_size: file.size,
                    mtime_ms: file.mtime_ms,
                    byte_offset: file.size,
                    state_json: "{}".into(),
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
    use serde_json::json;

    fn temp_grok_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "providerdock-grok-test-{}-{}-{}",
            name,
            std::process::id(),
            Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn parses_single_and_multi_model_turns_cost_ticks_and_cursor_skip() {
        let dir = temp_grok_dir("turns");
        let sess_dir = dir.join("%2FUsers%2Fdemo%2Fproj").join("01a25455-4149");
        fs::create_dir_all(&sess_dir).unwrap();
        let usage_path = sess_dir.join("usage.json");
        // 同级其他 json 文件应被忽略
        fs::write(sess_dir.join("meta.json"), "{}").unwrap();

        let now_ms = Local::now().timestamp_millis();
        let t1_iso = chrono::DateTime::from_timestamp_millis(now_ms - 120_000)
            .unwrap()
            .to_rfc3339();
        let t2_iso = chrono::DateTime::from_timestamp_millis(now_ms - 60_000)
            .unwrap()
            .to_rfc3339();
        let old_iso = chrono::DateTime::from_timestamp_millis(now_ms - 10_000_000)
            .unwrap()
            .to_rfc3339();

        let doc = json!({
            "sessionId": "01a25455-4149",
            "updatedAt": t2_iso,
            "turns": [
                {
                    "turnNumber": 0,
                    "endedAt": old_iso,
                    "primaryModelId": "grok-4.7-build",
                    "inputTokens": 100,
                    "outputTokens": 10,
                    "costUsdTicks": 100000000
                },
                {
                    "turnNumber": 1,
                    "endedAt": t1_iso,
                    "inputTokens": 156092,
                    "outputTokens": 2149,
                    "cachedReadTokens": 88192,
                    "cacheCreationTokens": 0,
                    "reasoningTokens": 1349,
                    "costUsdTicks": 1927900000i64,
                    "primaryModelId": "grok-4.7-build",
                    "modelUsage": {
                        "grok-4.7-build": {
                            "inputTokens": 150000,
                            "outputTokens": 2000,
                            "cachedReadTokens": 88000,
                            "cacheCreationTokens": 500,
                            "reasoningTokens": 1300,
                            "costUsdTicks": 1800000000i64
                        },
                        "grok-3-mini": {
                            "inputTokens": 6092,
                            "outputTokens": 149,
                            "cachedReadTokens": 192,
                            "cacheCreationTokens": 0,
                            "costUsdTicks": 127900000i64
                        }
                    }
                },
                {
                    "turnNumber": 2,
                    "primaryModelId": "grok-4.7-build",
                    "inputTokens": 20000,
                    "outputTokens": 500,
                    "cachedReadTokens": 10000,
                    "cacheCreationTokens": 0,
                    "costUsdTicks": 250000000i64
                }
            ]
        });
        fs::write(&usage_path, serde_json::to_string_pretty(&doc).unwrap()).unwrap();

        let source = GrokBuildUsageSource::with_roots(vec![dir.clone()]);
        let cursors = MemoryCursorStore::default();
        let since_ms = now_ms - 3_600_000;
        let settle_future = now_ms + 60_000;

        // 未落稳时跳过
        let b_unsettled = source.scan(&cursors, since_ms, now_ms - 600_000);
        assert!(b_unsettled.records.is_empty());

        // 首次扫描：turn 0 早于 since_ms 跳过；turn 1 拆成两条模型记录；turn 2 回退 root.updatedAt 输出一条
        let b1 = source.scan(&cursors, since_ms, settle_future);
        assert_eq!(b1.records.len(), 3);

        // turn 1 按 BTreeMap 排序先 grok-3-mini 后 grok-4.7-build
        let r_mini = &b1.records[0];
        assert_eq!(r_mini.ext_id, "grok-build:01a25455-4149:t1:grok-3-mini");
        assert_eq!(r_mini.model, "grok-3-mini");
        assert_eq!(r_mini.provider_hint.as_deref(), Some("xai"));
        assert!(r_mini.usage.input_includes_cache);
        assert!((r_mini.usage.upstream_cost - 0.01279).abs() < 1e-9);

        let r_main = &b1.records[1];
        assert_eq!(r_main.ext_id, "grok-build:01a25455-4149:t1:grok-4.7-build");
        assert_eq!(r_main.usage.input_tokens, 150000);
        assert_eq!(r_main.usage.output_tokens, 2000); // 不叠加 reasoningTokens
        assert_eq!(r_main.usage.cache_read_tokens, 88000);
        assert_eq!(r_main.usage.cache_creation_tokens, 500);
        assert!((r_main.usage.upstream_cost - 0.18).abs() < 1e-9);

        let r_t2 = &b1.records[2];
        assert_eq!(r_t2.ext_id, "grok-build:01a25455-4149:t2");
        assert_eq!(r_t2.model, "grok-4.7-build");
        assert!((r_t2.usage.upstream_cost - 0.025).abs() < 1e-9);

        // 未变更再次扫描直接跳过
        let b2 = source.scan(&cursors, since_ms, settle_future);
        assert!(b2.records.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
