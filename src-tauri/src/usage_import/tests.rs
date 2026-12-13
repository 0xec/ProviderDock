use super::runner::{run_all, DEFAULT_LOOKBACK_MS, SETTLE_WINDOW_MS};
use super::{MemoryCursorStore, UsageSource};
use crate::analytics::compute_analytics;
use crate::state::AppInner;
use crate::storage::{Db, ImportCursorRow, UpsertUsageResult};
use chrono::Local;
use rusqlite::Connection;
use serde_json::json;
use std::sync::atomic::Ordering;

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
        .has_matching_gateway_usage(
            "claude-code",
            now_ms - 8_000,
            5_000,
            5_000,
            9999,
            999,
            false
        )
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
    let r1 = db
        .upsert_local_usage_batch(std::slice::from_ref(&local_row))
        .unwrap();
    assert_eq!(
        r1,
        UpsertUsageResult {
            inserted: 1,
            updated: 0
        }
    );

    let r2 = db
        .upsert_local_usage_batch(std::slice::from_ref(&local_row))
        .unwrap();
    assert_eq!(
        r2,
        UpsertUsageResult {
            inserted: 0,
            updated: 0
        }
    );

    let mut updated_row = local_row.clone();
    updated_row["output"] = json!("150");
    let r3 = db.upsert_local_usage_batch(&[updated_row]).unwrap();
    assert_eq!(
        r3,
        UpsertUsageResult {
            inserted: 0,
            updated: 1
        }
    );

    let mut stale_row = local_row.clone();
    stale_row["tsMs"] = json!(now_ms - 9_000);
    stale_row["output"] = json!("50");
    let r4 = db.upsert_local_usage_batch(&[stale_row]).unwrap();
    assert_eq!(
        r4,
        UpsertUsageResult {
            inserted: 0,
            updated: 0
        }
    );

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
        db.load_import_cursor("claude-code", "/tmp/a.jsonl")
            .unwrap(),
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
            let resolved =
                resolve_pricing(&[], &models_dev, rec.provider_hint.as_deref(), &rec.model);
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
        assert!(
            batch.warnings.is_empty(),
            "{label} warnings: {:?}",
            batch.warnings
        );
    }
}
