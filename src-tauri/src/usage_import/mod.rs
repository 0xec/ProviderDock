//! 本地用量日志采集框架与统一调度入口。

pub mod antigravity;
pub mod claude_code;
pub mod claude_desktop;
pub mod codex;
pub mod grok_build;
pub mod jsonl;
pub mod omp;
pub mod opencode;
pub mod pi;
pub mod pricing;

use crate::protocol::ir::Usage;
use crate::state::AppState;
use crate::storage::{Db, ImportCursorRow};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

const DEFAULT_LOOKBACK_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const SETTLE_WINDOW_MS: i64 = 3000;

/// 本地用量与网关记录的去重策略。
#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DedupMode {
    /// 不按时间窗与网关记录去重（仅靠 `ext_id` 幂等）。
    None,
    /// 按时间窗匹配同 Agent 网关记录（不校验 Token 数量）。
    TimeWindow { before_ms: i64, after_ms: i64 },
    /// 按时间窗 + Token 近似匹配同 Agent 网关记录。
    TimeWindowWithTokens { before_ms: i64, after_ms: i64 },
}

/// 单个本地用量解析记录（供写库与格式化使用）。
#[derive(Clone, Debug, Default)]
pub struct LocalUsageRecord {
    /// 幂等外部 ID，同一请求多次扫描保持稳定。
    pub ext_id: String,
    /// 所属 Agent ID。
    pub agent_id: String,
    /// 事件时间戳（毫秒）。
    pub ts_ms: i64,
    /// 模型名称。
    pub model: String,
    /// 可选订阅/提供商 hint，用于辅助费率与订阅名匹配。
    pub provider_hint: Option<String>,
    /// 可选显式订阅显示名称。
    pub sub_name: Option<String>,
    /// Token 用量及上游费用。
    pub usage: Usage,
    /// 可选生成总耗时（毫秒）。
    pub duration_ms: Option<i64>,
    /// 可选首 Token 延迟（毫秒）。
    pub ttft_ms: Option<i64>,
    /// 本地记录状态码（正常成功为 0；失败 >= 400）。
    pub status: i64,
    /// 错误信息（成功为空）。
    pub error_body: String,
}

/// 单个数据源一次增量扫描产出的批次。
#[derive(Clone, Debug, Default)]
pub struct ScanBatch {
    pub records: Vec<LocalUsageRecord>,
    pub warnings: Vec<String>,
}

/// 增量扫描游标存储抽象。
#[allow(dead_code)]
pub trait CursorStore {
    fn load(&self, agent_id: &str, source_key: &str) -> Option<ImportCursorRow>;
    fn save(&self, row: &ImportCursorRow);
}

/// 基于应用 SQLite 数据库的游标存储：每次读写仅短时间持锁，避免跨文件 I/O 阻塞。
pub struct DbCursorStore<'a> {
    pub db: &'a Mutex<Db>,
}

impl CursorStore for DbCursorStore<'_> {
    fn load(&self, agent_id: &str, source_key: &str) -> Option<ImportCursorRow> {
        let guard = self.db.lock().ok()?;
        guard.load_import_cursor(agent_id, source_key).ok().flatten()
    }

    fn save(&self, row: &ImportCursorRow) {
        if let Ok(guard) = self.db.lock() {
            let _ = guard.save_import_cursor(row);
        }
    }
}

/// 基于内存的游标存储，主要用于单元测试。
#[allow(dead_code)]
#[derive(Default)]
pub struct MemoryCursorStore {
    rows: Mutex<HashMap<(String, String), ImportCursorRow>>,
}

impl CursorStore for MemoryCursorStore {
    fn load(&self, agent_id: &str, source_key: &str) -> Option<ImportCursorRow> {
        self.rows
            .lock()
            .ok()
            .and_then(|map| map.get(&(agent_id.to_string(), source_key.to_string())).cloned())
    }

    fn save(&self, row: &ImportCursorRow) {
        if let Ok(mut map) = self.rows.lock() {
            map.insert(
                (row.agent_id.clone(), row.source_key.clone()),
                row.clone(),
            );
        }
    }
}

/// 各 Agent 实现的本地用量数据源 trait。
pub trait UsageSource: Send + Sync {
    /// 数据源对应的 Agent ID。
    #[allow(dead_code)]
    fn agent_id(&self) -> &'static str;

    /// 与网关记录的去重策略。
    fn dedup_mode(&self) -> DedupMode;

    /// 扫描并解析本地增量用量记录。
    ///
    /// - `since_ts_ms`: 仅采集该时间之后的记录（默认回溯 30 天）；
    /// - `settle_before_ts_ms`: 仅采集已落稳的记录（`now - 3000ms`），避免在途请求游标提前推进。
    fn scan(
        &self,
        cursors: &dyn CursorStore,
        since_ts_ms: i64,
        settle_before_ts_ms: i64,
    ) -> ScanBatch;
}

/// 单个 Agent 的本地导入统计结果。
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentImportStats {
    pub agent_id: String,
    pub scanned: usize,
    pub inserted: usize,
    pub updated: usize,
    pub skipped_dedup: usize,
    pub warnings: Vec<String>,
}

/// 全量本地导入运行汇总报告。
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub skipped_busy: bool,
    pub total_scanned: usize,
    pub total_inserted: usize,
    pub total_updated: usize,
    pub total_skipped_dedup: usize,
    pub agents: Vec<AgentImportStats>,
}

struct SyncingGuard<'a>(&'a AtomicBool);

impl Drop for SyncingGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// 扫描全部已注册 Agent 的本地用量日志并幂等写入数据库。
///
/// - 使用 `AtomicBool` + RAII guard 防止并发重入；
/// - 扫描与解析磁盘文件时不持有 `app.db` 锁，仅在读写游标与写库时短锁；
/// - 若有新增或更新记录，触发 `app.emit_usage_updated(Value::Null)` 通知前端刷新。
pub fn run_all(app: &AppState, reset_cursors: bool) -> ImportReport {
    if app
        .local_usage_syncing
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return ImportReport {
            skipped_busy: true,
            ..Default::default()
        };
    }
    let _guard = SyncingGuard(&app.local_usage_syncing);

    if reset_cursors {
        if let Ok(db) = app.db.lock() {
            let _ = db.clear_import_cursors();
        }
    }

    let now_ms = chrono::Local::now().timestamp_millis();
    let since_ts_ms = now_ms - DEFAULT_LOOKBACK_MS;
    let settle_before_ts_ms = now_ms - SETTLE_WINDOW_MS;

    let subs = app.subs();
    let cursor_store = DbCursorStore { db: &app.db };
    let mut report = ImportReport::default();

    for agent in crate::agents::registry().all() {
        let Some(source) = agent.local_usage_source() else {
            continue;
        };

        // 1. 磁盘扫描与解析期间不持有 app.db 锁（仅游标读取/更新各自短锁）
        let agent_id = agent.id().to_string();
        let dedup_mode = source.dedup_mode();
        let batch = source.scan(&cursor_store, since_ts_ms, settle_before_ts_ms);

        // 2. 在锁外完成费率计算与行格式化
        let mut prepared: Vec<(LocalUsageRecord, Value)> = Vec::with_capacity(batch.records.len());
        for mut rec in batch.records {
            if rec.agent_id.is_empty() {
                rec.agent_id = agent_id.clone();
            }
            let row_val = pricing::format_local_usage_row(&rec, &subs, &app.models_dev);
            prepared.push((rec, row_val));
        }

        // 3. 短锁执行去重校验与事务批量 upsert
        let mut skipped_dedup = 0usize;
        let mut upsert_res = crate::storage::UpsertUsageResult::default();
        if !prepared.is_empty() {
            if let Ok(db) = app.db.lock() {
                let mut rows_to_write = Vec::with_capacity(prepared.len());
                for (rec, row_val) in &prepared {
                    let matched_gateway = match dedup_mode {
                        DedupMode::None => false,
                        DedupMode::TimeWindow {
                            before_ms,
                            after_ms,
                        } => db
                            .has_matching_gateway_usage(
                                &rec.agent_id,
                                rec.ts_ms,
                                before_ms,
                                after_ms,
                                crate::protocol::ir::total_input_tokens(&rec.usage),
                                rec.usage.output_tokens,
                                false,
                            )
                            .unwrap_or(false),
                        DedupMode::TimeWindowWithTokens {
                            before_ms,
                            after_ms,
                        } => db
                            .has_matching_gateway_usage(
                                &rec.agent_id,
                                rec.ts_ms,
                                before_ms,
                                after_ms,
                                crate::protocol::ir::total_input_tokens(&rec.usage),
                                rec.usage.output_tokens,
                                true,
                            )
                            .unwrap_or(false),
                    };
                    if matched_gateway {
                        skipped_dedup += 1;
                    } else {
                        rows_to_write.push(row_val.clone());
                    }
                }

                if !rows_to_write.is_empty() {
                    if let Ok(res) = db.upsert_local_usage_batch(&rows_to_write) {
                        upsert_res = res;
                    }
                }
            }
        }

        let scanned = prepared.len();
        report.total_scanned += scanned;
        report.total_inserted += upsert_res.inserted;
        report.total_updated += upsert_res.updated;
        report.total_skipped_dedup += skipped_dedup;

        report.agents.push(AgentImportStats {
            agent_id,
            scanned,
            inserted: upsert_res.inserted,
            updated: upsert_res.updated,
            skipped_dedup,
            warnings: batch.warnings,
        });
    }

    if report.total_inserted + report.total_updated > 0 {
        app.emit_usage_updated(Value::Null);
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analytics::compute_analytics;
    use crate::state::AppInner;
    use crate::storage::{Db, UpsertUsageResult};
    use chrono::Local;
    use rusqlite::Connection;
    use serde_json::json;

    #[test]
    fn storage_migration_backfills_ts_ms_and_preserves_order() {
        let conn = Connection::open_in_memory().unwrap();
        // 模拟老版本 usage_logs 表（无 source / ext_id / ts_ms 与游标表）
        conn.execute_batch(
            "CREATE TABLE usage_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                time TEXT, agent TEXT, sub TEXT, model TEXT,
                cost TEXT, input TEXT, output TEXT, cache TEXT, cache_pct TEXT,
                speed TEXT, ttft TEXT, date TEXT, http_status INTEGER, error_body TEXT
            );
            INSERT INTO usage_logs (time, agent, sub, model, cost, input, output, cache, cache_pct, speed, ttft, date, http_status, error_body)
            VALUES
              ('10:00:00', 'codex', 'sub1', 'gpt-5', '$0.0100', '100', '20', '0', '0.0%', '—', '—', '2026-01-01', 200, ''),
              ('bad-time', 'codex', 'sub1', 'gpt-5', '$0.0200', '200', '40', '0', '0.0%', '—', '—', 'bad-date', 200, '');",
        )
        .unwrap();

        let db = Db::init_from_connection(conn).unwrap();
        let logs = db.load_usage_logs(10).unwrap();
        assert_eq!(logs.len(), 2);
        // 第一条日期合法，回填后 tsMs 应远大于解析失败的有序基准值
        assert_eq!(logs[0]["model"], "gpt-5");
        assert!(logs[0]["tsMs"].as_i64().unwrap() > logs[1]["tsMs"].as_i64().unwrap());
        assert_eq!(logs[0]["source"], "gateway");
        assert!(logs[1]["tsMs"].as_i64().unwrap() > 0);
    }

    #[test]
    fn storage_upsert_dedup_filtering_and_clear_protection() {
        let db = Db::open_in_memory().unwrap();
        let now_ms = Local::now().timestamp_millis();
        let today = Local::now().format("%Y-%m-%d").to_string();

        // 1. 写入网关日志
        db.insert_usage_log(&json!({
            "date": today,
            "time": "12:00:00",
            "tsMs": now_ms - 10_000,
            "source": "gateway",
            "agent": "claude-code",
            "sub": "Anthropic",
            "model": "claude-sonnet-4-5",
            "cost": "$0.0100",
            "input": "1000",
            "output": "200",
            "cache": "0",
            "cachePct": "0.0%",
            "status": 200,
        }))
        .unwrap();

        // 2. 验证网关去重窗口（±5s）及 token 误差容限（output 相等且 input <=5% 且 <=128）
        assert!(db
            .has_matching_gateway_usage("claude-code", now_ms - 8_000, 5_000, 5_000, 1020, 200, true)
            .unwrap());
        assert!(!db
            .has_matching_gateway_usage("claude-code", now_ms - 8_000, 5_000, 5_000, 1200, 200, true)
            .unwrap());
        assert!(!db
            .has_matching_gateway_usage("claude-code", now_ms - 8_000, 5_000, 5_000, 1000, 201, true)
            .unwrap());
        assert!(db
            .has_matching_gateway_usage("claude-code", now_ms - 8_000, 5_000, 5_000, 9999, 999, false)
            .unwrap());

        // 3. upsert_local_usage_batch：首次插入、重复无变化跳过、变化更新、更老 tsMs 忽略
        let local_row = json!({
            "date": today,
            "time": "12:05:00",
            "tsMs": now_ms - 5_000,
            "source": "local",
            "extId": "cc:msg-1",
            "agent": "claude-code",
            "sub": "本地",
            "model": "claude-sonnet-4-5",
            "cost": "$0.0200",
            "input": "500",
            "output": "100",
            "cache": "250",
            "cachePct": "50.0%",
            "speed": "—",
            "ttft": "—",
            "status": 0,
            "errorBody": "",
        });
        let r1 = db.upsert_local_usage_batch(std::slice::from_ref(&local_row)).unwrap();
        assert_eq!(r1, UpsertUsageResult { inserted: 1, updated: 0 });

        let r2 = db.upsert_local_usage_batch(std::slice::from_ref(&local_row)).unwrap();
        assert_eq!(r2, UpsertUsageResult { inserted: 0, updated: 0 });

        let mut updated_row = local_row.clone();
        updated_row["output"] = json!("150");
        let r3 = db.upsert_local_usage_batch(&[updated_row]).unwrap();
        assert_eq!(r3, UpsertUsageResult { inserted: 0, updated: 1 });

        let mut stale_row = local_row.clone();
        stale_row["tsMs"] = json!(now_ms - 9_000);
        stale_row["output"] = json!("50");
        let r4 = db.upsert_local_usage_batch(&[stale_row]).unwrap();
        assert_eq!(r4, UpsertUsageResult { inserted: 0, updated: 0 });

        // 4. 按 ts_ms 倒序返回且 source_filter 过滤正确
        let (all_items, all_total) = db
            .load_usage_logs_page(&[], None, &today, "all", 10, 0)
            .unwrap();
        assert_eq!(all_total, 2);
        assert_eq!(all_items[0]["source"], "local");
        assert_eq!(all_items[1]["source"], "gateway");

        let (local_items, local_total) = db
            .load_usage_logs_page(&[], None, &today, "local", 10, 0)
            .unwrap();
        assert_eq!(local_total, 1);
        assert_eq!(local_items[0]["output"], "150");
        assert_eq!(local_items[0]["status"], 0);

        // 5. analytics 对 local status=0 正常计入缓存命中率，对 >=400 视为错误
        let err_local = json!({
            "date": today,
            "time": "12:06:00",
            "tsMs": now_ms - 4_000,
            "source": "local",
            "extId": "cc:msg-err",
            "agent": "claude-code",
            "sub": "本地",
            "model": "claude-sonnet-4-5",
            "cost": "$0.0000",
            "input": "100",
            "output": "0",
            "cache": "0",
            "cachePct": "0.0%",
            "status": 500,
        });
        db.upsert_local_usage_batch(&[err_local]).unwrap();
        let filtered = db
            .load_usage_logs_filtered(None, &today, "local", 100)
            .unwrap();
        let stats = compute_analytics(&filtered, "all", 0, "all");
        // status=0 的那条 50.0% 被计入，status=500 的那条不计入平均缓存命中率
        assert_eq!(stats["avgCachePct"], "50.0%");

        // 6. clear_usage_logs 不得清空 usage_import_cursors
        let cursor = ImportCursorRow {
            agent_id: "claude-code".into(),
            source_key: "/tmp/a.jsonl".into(),
            file_size: 123,
            mtime_ms: 456,
            byte_offset: 100,
            state_json: "{}".into(),
            updated_at: now_ms,
        };
        db.save_import_cursor(&cursor).unwrap();
        db.clear_usage_logs().unwrap();
        assert!(db.load_usage_logs(10).unwrap().is_empty());
        assert_eq!(
            db.load_import_cursor("claude-code", "/tmp/a.jsonl").unwrap(),
            Some(cursor)
        );
    }

    #[test]
    fn run_all_skips_when_busy_and_releases_guard() {
        let app = AppInner::new_in_memory(vec![], vec![]);
        app.local_usage_syncing.store(true, Ordering::SeqCst);
        let busy_report = run_all(&app, false);
        assert!(busy_report.skipped_busy);

        app.local_usage_syncing.store(false, Ordering::SeqCst);
        let ok_report = run_all(&app, false);
        assert!(!ok_report.skipped_busy);
        assert!(!app.local_usage_syncing.load(Ordering::SeqCst));
    }

    #[ignore]
    #[test]
    fn local_harnesses_readonly_smoke() {
        use crate::modelsdev::ModelsDev;
        use crate::protocol::ir::{estimate_cost, total_input_tokens};
        use crate::usage_import::antigravity::AntigravityUsageSource;
        use crate::usage_import::grok_build::GrokBuildUsageSource;
        use crate::usage_import::omp::OmpUsageSource;
        use crate::usage_import::pi::PiUsageSource;
        use crate::usage_import::pricing::resolve_pricing;
        use std::collections::HashSet;

        let now_ms = Local::now().timestamp_millis();
        let since_30d = now_ms - DEFAULT_LOOKBACK_MS;
        let settle_before = now_ms - SETTLE_WINDOW_MS;
        let models_dev = ModelsDev::new();

        let sources: [(&str, Box<dyn UsageSource>); 4] = [
            ("omp", Box::new(OmpUsageSource::default())),
            ("pi", Box::new(PiUsageSource::default())),
            ("grok-build", Box::new(GrokBuildUsageSource::default())),
            ("antigravity", Box::new(AntigravityUsageSource::default())),
        ];

        for (label, source) in sources {
            let cursors = MemoryCursorStore::default();
            let batch = source.scan(&cursors, since_30d, settle_before);
            let mut seen_ids = HashSet::new();
            let mut dup_ids = 0usize;
            let mut total_input = 0i64;
            let mut total_output = 0i64;
            let mut total_cache_read = 0i64;
            let mut total_cache_write = 0i64;
            let mut upstream_cost_sum = 0.0f64;
            let mut est_cost_sum = 0.0f64;

            for rec in &batch.records {
                if !seen_ids.insert(rec.ext_id.clone()) {
                    dup_ids += 1;
                    println!("[{label}] DUPLICATE ext_id: {}", rec.ext_id);
                }
                total_input += total_input_tokens(&rec.usage);
                total_output += rec.usage.output_tokens;
                total_cache_read += rec.usage.cache_read_tokens;
                total_cache_write += rec.usage.cache_creation_tokens;
                upstream_cost_sum += rec.usage.upstream_cost;
                let resolved = resolve_pricing(&[], &models_dev, rec.provider_hint.as_deref(), &rec.model);
                est_cost_sum += estimate_cost(&rec.usage, &resolved.pricing);
            }

            println!(
                "[{label}] records={} dup_ext_ids={} warnings={} input_total={} output={} cache_read={} cache_write={} upstream_cost=${:.6} est_cost=${:.6}",
                batch.records.len(),
                dup_ids,
                batch.warnings.len(),
                total_input,
                total_output,
                total_cache_read,
                total_cache_write,
                upstream_cost_sum,
                est_cost_sum,
            );
            for w in &batch.warnings {
                println!("[{label}] warning: {w}");
            }
            assert_eq!(dup_ids, 0, "{label} produced duplicate ext_id");
            assert!(batch.warnings.is_empty(), "{label} warnings: {:?}", batch.warnings);
        }
    }
}
