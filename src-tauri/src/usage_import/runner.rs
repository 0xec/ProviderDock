//! Import orchestration: scan every registered Agent and upsert usage rows.

use super::pricing;
use super::{AgentImportStats, DbCursorStore, DedupMode, ImportReport, LocalUsageRecord};
use crate::state::AppState;
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) const DEFAULT_LOOKBACK_MS: i64 = 30 * 24 * 60 * 60 * 1000;
pub(super) const SETTLE_WINDOW_MS: i64 = 3000;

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
