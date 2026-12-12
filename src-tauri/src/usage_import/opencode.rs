//! OpenCode 本地用量只读解析器（优先读取 `opencode.db`，回退兼容旧版 `storage/message/**/*.json`）。

use crate::protocol::ir::Usage;
use crate::storage::ImportCursorRow;
use crate::usage_import::jsonl::{
    discover_files, parse_timestamp_ms, path_mtime_size, wal_combined_fingerprint,
};
use crate::usage_import::{CursorStore, DedupMode, LocalUsageRecord, ScanBatch, UsageSource};
use rusqlite::{params, Connection, OpenFlags};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

const AGENT_ID: &str = "opencode";
const QUERY_LOOKBACK_OVERLAP_MS: i64 = 5_000;

/// OpenCode 本地用量数据源。
#[derive(Clone, Debug, Default)]
pub struct OpenCodeUsageSource {
    /// 测试或自定义场景注入的数据根目录（应包含 `opencode.db` 或 `storage/message`）。
    pub data_dir_override: Option<PathBuf>,
}

impl OpenCodeUsageSource {
    #[allow(dead_code)]
    pub fn with_data_dir(data_dir: PathBuf) -> Self {
        Self {
            data_dir_override: Some(data_dir),
        }
    }

    fn candidate_data_dirs(&self) -> Vec<PathBuf> {
        if let Some(ref dir) = self.data_dir_override {
            return vec![dir.clone()];
        }
        discover_opencode_data_dirs()
    }
}

impl UsageSource for OpenCodeUsageSource {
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
        let dirs = self.candidate_data_dirs();

        // 优先查找存在 opencode.db 的数据目录；若均无 SQLite，则回退查找旧版 storage/message 目录。
        if let Some(db_path) = dirs
            .iter()
            .map(|d| d.join("opencode.db"))
            .find(|p| p.is_file())
        {
            scan_sqlite(&db_path, cursors, since_ts_ms, settle_before_ts_ms, &mut batch);
            return batch;
        }

        if let Some(legacy_dir) = dirs
            .iter()
            .map(|d| d.join("storage").join("message"))
            .find(|p| p.is_dir())
        {
            scan_legacy_json(&legacy_dir, cursors, since_ts_ms, settle_before_ts_ms, &mut batch);
        }

        batch
    }
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn push_unique_path(out: &mut Vec<PathBuf>, path: PathBuf) {
    if !out.iter().any(|existing| existing == &path) {
        out.push(path);
    }
}

pub(crate) fn discover_opencode_data_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(p) = non_empty_env_path("OPENCODE_DATA") {
        push_unique_path(&mut out, p);
    }
    if let Some(p) = non_empty_env_path("XDG_DATA_HOME") {
        push_unique_path(&mut out, p.join("opencode"));
    }
    #[cfg(windows)]
    {
        if let Some(local) = non_empty_env_path("LOCALAPPDATA").or_else(dirs::data_local_dir) {
            push_unique_path(&mut out, local.join("opencode"));
        }
    }
    push_unique_path(&mut out, crate::paths::expand_home("~/.local/share/opencode"));
    out
}

fn parse_last_updated_ms(state_json: &str) -> i64 {
    serde_json::from_str::<Value>(state_json)
        .ok()
        .and_then(|v| v.get("last_updated_ms").and_then(|x| x.as_i64()))
        .unwrap_or(0)
        .max(0)
}

fn detect_message_table(conn: &Connection) -> Option<&'static str> {
    let mut stmt = conn
        .prepare(
            "SELECT name FROM sqlite_master
             WHERE type = 'table' AND name IN ('message', 'session_message')",
        )
        .ok()?;
    let mut rows = stmt.query([]).ok()?;
    let mut has_session_message = false;
    while let Ok(Some(row)) = rows.next() {
        let name: String = row.get(0).unwrap_or_default();
        if name == "message" {
            return Some("message");
        }
        if name == "session_message" {
            has_session_message = true;
        }
    }
    if has_session_message {
        Some("session_message")
    } else {
        None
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

fn extract_error_info(val: &Value) -> (i64, String) {
    let Some(err) = val.get("error").filter(|e| !e.is_null()) else {
        return (0, String::new());
    };
    let msg = err
        .get("data")
        .and_then(|d| d.get("message"))
        .or_else(|| err.get("message"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| err.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string))
        .unwrap_or_else(|| err.to_string());
    if msg.is_empty() || msg == "{}" {
        (0, String::new())
    } else {
        (500, msg)
    }
}

enum ParsedMessage {
    Unsettled,
    Skip,
    Record(Box<LocalUsageRecord>),
}

fn parse_opencode_message(
    msg_id: &str,
    data: &Value,
    fallback_created_ms: Option<i64>,
    since_ts_ms: i64,
    settle_before_ts_ms: i64,
) -> ParsedMessage {
    let role = data
        .get("role")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim();
    if role != "assistant" {
        return ParsedMessage::Skip;
    }

    let created_ms = data
        .get("time")
        .and_then(|t| t.get("created"))
        .and_then(parse_timestamp_ms)
        .or(fallback_created_ms)
        .unwrap_or(0);
    if created_ms <= 0 {
        return ParsedMessage::Skip;
    }
    if created_ms > settle_before_ts_ms {
        return ParsedMessage::Unsettled;
    }
    if created_ms < since_ts_ms {
        return ParsedMessage::Skip;
    }

    let tokens = data.get("tokens");
    let input_tokens = json_i64(tokens.and_then(|t| t.get("input")));
    let output_base = json_i64(tokens.and_then(|t| t.get("output")));
    let reasoning_tokens = json_i64(tokens.and_then(|t| t.get("reasoning")));
    let output_tokens = output_base.saturating_add(reasoning_tokens);
    let cache_read_tokens = json_i64(
        tokens
            .and_then(|t| t.get("cache"))
            .and_then(|c| c.get("read")),
    );
    let cache_creation_tokens = json_i64(
        tokens
            .and_then(|t| t.get("cache"))
            .and_then(|c| c.get("write")),
    );
    let upstream_cost = data
        .get("cost")
        .and_then(|v| v.as_f64())
        .filter(|c| c.is_finite() && *c > 0.0)
        .unwrap_or(0.0);

    let (status, error_body) = extract_error_info(data);

    if input_tokens == 0
        && output_tokens == 0
        && cache_read_tokens == 0
        && cache_creation_tokens == 0
        && upstream_cost <= 0.0
        && status < 400
    {
        return ParsedMessage::Skip;
    }

    let model = data
        .get("modelID")
        .or_else(|| data.get("model").and_then(|m| m.get("modelID")))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();

    let provider_hint = data
        .get("providerID")
        .or_else(|| data.get("model").and_then(|m| m.get("providerID")))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    ParsedMessage::Record(Box::new(LocalUsageRecord {
        ext_id: format!("opencode:{}", msg_id),
        agent_id: AGENT_ID.to_string(),
        ts_ms: created_ms,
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
        duration_ms: None,
        ttft_ms: None,
        status,
        error_body,
    }))
}

fn scan_sqlite(
    db_path: &Path,
    cursors: &dyn CursorStore,
    since_ts_ms: i64,
    settle_before_ts_ms: i64,
    batch: &mut ScanBatch,
) {
    let Some((mtime_ms, size)) = wal_combined_fingerprint(db_path) else {
        return;
    };
    let source_key = db_path.to_string_lossy().into_owned();
    let prev_cursor = cursors.load(AGENT_ID, &source_key);

    if let Some(ref c) = prev_cursor {
        if c.mtime_ms == mtime_ms && c.file_size == size {
            return;
        }
    }

    let prev_last_updated_ms = prev_cursor
        .as_ref()
        .map(|c| parse_last_updated_ms(&c.state_json))
        .unwrap_or(0);
    let query_since_ms = prev_last_updated_ms
        .saturating_sub(QUERY_LOOKBACK_OVERLAP_MS)
        .max(since_ts_ms);

    let conn = match Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) {
        Ok(c) => c,
        Err(e) => {
            batch
                .warnings
                .push(format!("打开 OpenCode SQLite 失败 ({}): {}", db_path.display(), e));
            return;
        }
    };
    let _ = conn.execute_batch("PRAGMA query_only = ON; PRAGMA busy_timeout = 1000;");

    let Some(table) = detect_message_table(&conn) else {
        return;
    };

    let sql = format!(
        "SELECT id, COALESCE(time_updated, time_created) AS ts_u, time_created, data
         FROM {}
         WHERE COALESCE(time_updated, time_created) >= ?1
         ORDER BY ts_u ASC, id ASC",
        table
    );
    let mut stmt = match conn.prepare(&sql) {
        Ok(s) => s,
        Err(e) => {
            batch
                .warnings
                .push(format!("查询 OpenCode {} 表失败: {}", table, e));
            return;
        }
    };

    let mut rows = match stmt.query(params![query_since_ms]) {
        Ok(r) => r,
        Err(e) => {
            batch
                .warnings
                .push(format!("读取 OpenCode {} 表记录失败: {}", table, e));
            return;
        }
    };

    let mut max_settled_ts_u = prev_last_updated_ms;
    let mut earliest_unsettled_ts_u: Option<i64> = None;

    while let Ok(Some(row)) = rows.next() {
        let msg_id: String = match row.get(0) {
            Ok(id) => id,
            Err(_) => continue,
        };
        let ts_u: i64 = row.get(1).unwrap_or(0);
        let row_created_raw: i64 = row.get(2).unwrap_or(0);
        let data_raw: String = match row.get(3) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let Ok(data) = serde_json::from_str::<Value>(&data_raw) else {
            continue;
        };

        let fallback_created = (row_created_raw > 0)
            .then(|| parse_timestamp_ms(&json!(row_created_raw)))
            .flatten();

        match parse_opencode_message(
            &msg_id,
            &data,
            fallback_created,
            since_ts_ms,
            settle_before_ts_ms,
        ) {
            ParsedMessage::Unsettled => {
                earliest_unsettled_ts_u =
                    Some(earliest_unsettled_ts_u.map_or(ts_u, |cur| cur.min(ts_u)));
            }
            ParsedMessage::Skip => {
                if ts_u <= settle_before_ts_ms {
                    max_settled_ts_u = max_settled_ts_u.max(ts_u);
                }
            }
            ParsedMessage::Record(rec) => {
                max_settled_ts_u = max_settled_ts_u.max(ts_u);
                batch.records.push(*rec);
            }
        }
    }

    let next_last_updated_ms = match earliest_unsettled_ts_u {
        Some(unsettled) => max_settled_ts_u.min(unsettled.saturating_sub(1)),
        None => max_settled_ts_u,
    };
    // 若本轮存在未落稳行，保留指纹为 0 以便下次轮询重新检查而不会误跳过。
    let (save_size, save_mtime) = if earliest_unsettled_ts_u.is_some() {
        (0, 0)
    } else {
        (size, mtime_ms)
    };

    cursors.save(&ImportCursorRow {
        agent_id: AGENT_ID.to_string(),
        source_key,
        file_size: save_size,
        mtime_ms: save_mtime,
        byte_offset: 0,
        state_json: json!({ "last_updated_ms": next_last_updated_ms }).to_string(),
        updated_at: chrono::Local::now().timestamp_millis(),
    });
}

fn scan_legacy_json(
    legacy_dir: &Path,
    cursors: &dyn CursorStore,
    since_ts_ms: i64,
    settle_before_ts_ms: i64,
    batch: &mut ScanBatch,
) {
    let files = discover_files(legacy_dir, &["json"], Some(since_ts_ms));
    for file in files {
        if file.mtime_ms > settle_before_ts_ms {
            continue;
        }
        let source_key = file.path.to_string_lossy().into_owned();
        if let Some(c) = cursors.load(AGENT_ID, &source_key) {
            if c.mtime_ms == file.mtime_ms && c.file_size == file.size {
                continue;
            }
        }
        let Ok(raw) = fs::read_to_string(&file.path) else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let msg_id = val
            .get("id")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                file.path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| source_key.clone());

        let (curr_mtime, curr_size) = path_mtime_size(&file.path).unwrap_or((file.mtime_ms, file.size));
        match parse_opencode_message(
            &msg_id,
            &val,
            Some(curr_mtime),
            since_ts_ms,
            settle_before_ts_ms,
        ) {
            ParsedMessage::Unsettled => {
                // 等待记录落稳后再推进游标
            }
            ParsedMessage::Skip => {
                cursors.save(&ImportCursorRow {
                    agent_id: AGENT_ID.to_string(),
                    source_key,
                    file_size: curr_size,
                    mtime_ms: curr_mtime,
                    byte_offset: curr_size,
                    state_json: "{}".to_string(),
                    updated_at: chrono::Local::now().timestamp_millis(),
                });
            }
            ParsedMessage::Record(rec) => {
                batch.records.push(*rec);
                cursors.save(&ImportCursorRow {
                    agent_id: AGENT_ID.to_string(),
                    source_key,
                    file_size: curr_size,
                    mtime_ms: curr_mtime,
                    byte_offset: curr_size,
                    state_json: "{}".to_string(),
                    updated_at: chrono::Local::now().timestamp_millis(),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage_import::MemoryCursorStore;

    fn temp_test_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "providerdock-opencode-test-{}-{}-{}",
            name,
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn sqlite_wal_second_write_is_detected_and_incremental() {
        let dir = temp_test_dir("wal");
        let db_path = dir.join("opencode.db");
        let now_ms = 1_767_323_000_000i64;
        let settle_before = now_ms + 10_000;
        let since_ts = now_ms - 86_400_000;

        // 建立启用 WAL 模式的 SQLite 库并插入第一条 assistant 消息
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE message (
                 id TEXT PRIMARY KEY,
                 session_id TEXT,
                 time_created INTEGER NOT NULL,
                 time_updated INTEGER NOT NULL,
                 data TEXT NOT NULL
             );",
        )
        .unwrap();

        let msg1 = json!({
            "role": "assistant",
            "modelID": "claude-sonnet-4-5",
            "providerID": "anthropic",
            "cost": 0.0123,
            "time": { "created": now_ms - 5_000 },
            "tokens": {
                "input": 1000,
                "output": 200,
                "reasoning": 50,
                "cache": { "read": 300, "write": 100 }
            }
        });
        let user_msg = json!({
            "role": "user",
            "time": { "created": now_ms - 6_000 }
        });
        conn.execute(
            "INSERT INTO message (id, session_id, time_created, time_updated, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            params!["msg_u1", "ses_1", now_ms - 6_000, now_ms - 6_000, user_msg.to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO message (id, session_id, time_created, time_updated, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            params!["msg_1", "ses_1", now_ms - 5_000, now_ms - 5_000, msg1.to_string()],
        )
        .unwrap();

        let source = OpenCodeUsageSource::with_data_dir(dir.clone());
        let cursors = MemoryCursorStore::default();

        // 首次扫描
        let b1 = source.scan(&cursors, since_ts, settle_before);
        assert!(b1.warnings.is_empty());
        assert_eq!(b1.records.len(), 1);
        let r1 = &b1.records[0];
        assert_eq!(r1.ext_id, "opencode:msg_1");
        assert_eq!(r1.agent_id, "opencode");
        assert_eq!(r1.model, "claude-sonnet-4-5");
        assert_eq!(r1.provider_hint.as_deref(), Some("anthropic"));
        assert!(!r1.usage.input_includes_cache);
        assert_eq!(r1.usage.input_tokens, 1000);
        assert_eq!(r1.usage.output_tokens, 250); // output 200 + reasoning 50
        assert_eq!(r1.usage.cache_read_tokens, 300);
        assert_eq!(r1.usage.cache_creation_tokens, 100);
        assert!((r1.usage.upstream_cost - 0.0123).abs() < 1e-9);

        // 无变化再次扫描应直接跳过
        let b_idle = source.scan(&cursors, since_ts, settle_before);
        assert!(b_idle.records.is_empty());

        // WAL 模式下写入第二条记录（保持同一个 writer 连接不 checkpoint，数据落在 -wal）
        std::thread::sleep(std::time::Duration::from_millis(15));
        let msg2 = json!({
            "role": "assistant",
            "modelID": "gpt-5",
            "providerID": "openai",
            "cost": 0.0,
            "time": { "created": now_ms },
            "tokens": {
                "input": 400,
                "output": 80,
                "reasoning": 20,
                "cache": { "read": 0, "write": 0 }
            }
        });
        conn.execute(
            "INSERT INTO message (id, session_id, time_created, time_updated, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            params!["msg_2", "ses_1", now_ms, now_ms, msg2.to_string()],
        )
        .unwrap();

        let b2 = source.scan(&cursors, since_ts, settle_before + 10_000);
        assert!(b2.warnings.is_empty());
        assert!(
            b2.records.iter().any(|r| r.ext_id == "opencode:msg_2"),
            "WAL 二次写入后应检测到 msg_2，实际: {:?}",
            b2.records
        );
        let r2 = b2.records.iter().find(|r| r.ext_id == "opencode:msg_2").unwrap();
        assert_eq!(r2.usage.output_tokens, 100);
        assert_eq!(r2.usage.upstream_cost, 0.0);

        drop(conn);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_json_fallback_reads_storage_message_when_sqlite_absent() {
        let dir = temp_test_dir("legacy");
        let msg_dir = dir.join("storage").join("message").join("ses_legacy");
        fs::create_dir_all(&msg_dir).unwrap();

        let now_ms = chrono::Local::now().timestamp_millis() - 10_000;
        let msg_path = msg_dir.join("msg_old_1.json");
        let payload = json!({
            "id": "msg_old_1",
            "role": "assistant",
            "modelID": "claude-opus-4-5",
            "providerID": "anthropic",
            "cost": 0.05,
            "time": { "created": now_ms },
            "tokens": {
                "input": 500,
                "output": 120,
                "reasoning": 30,
                "cache": { "read": 100, "write": 50 }
            }
        });
        fs::write(&msg_path, payload.to_string()).unwrap();

        let source = OpenCodeUsageSource::with_data_dir(dir.clone());
        let cursors = MemoryCursorStore::default();
        let since_ts = now_ms - 86_400_000;
        let settle_before = chrono::Local::now().timestamp_millis() + 10_000;

        let b1 = source.scan(&cursors, since_ts, settle_before);
        assert_eq!(b1.records.len(), 1);
        assert_eq!(b1.records[0].ext_id, "opencode:msg_old_1");
        assert_eq!(b1.records[0].usage.output_tokens, 150);
        assert_eq!(b1.records[0].usage.cache_read_tokens, 100);
        assert_eq!(b1.records[0].usage.cache_creation_tokens, 50);

        // 文件未变更再次扫描应跳过
        let b2 = source.scan(&cursors, since_ts, settle_before);
        assert!(b2.records.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
