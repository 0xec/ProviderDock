//! Usage logs and local-import cursors.

use super::{Db, ImportCursorRow, UpsertUsageResult};
use chrono::{Local, NaiveDate, NaiveDateTime, TimeZone};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Value};

const USAGE_LOG_SELECT_COLS: &str =
    "id, time, agent, sub, model, cost, input, output, cache, cache_pct, speed, ttft, date, http_status, error_body, source, ts_ms";

impl Db {
    pub fn load_usage_logs(&self, limit: i64) -> rusqlite::Result<Vec<Value>> {
        let sql = format!(
            "SELECT {} FROM usage_logs ORDER BY ts_ms DESC, id DESC LIMIT ?1",
            USAGE_LOG_SELECT_COLS
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![limit], row_to_usage_json)?;
        let mut out = vec![];
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn load_usage_logs_page(
        &self,
        agent_names: &[String],
        cutoff_date: Option<&str>,
        today_str: &str,
        source_filter: &str,
        limit: i64,
        offset: i64,
    ) -> rusqlite::Result<(Vec<Value>, i64)> {
        let mut clauses: Vec<String> = vec![];
        let mut bind_vals: Vec<String> = vec![];

        if let Some(cutoff) = cutoff_date {
            clauses.push("COALESCE(NULLIF(date, ''), ?) >= ?".to_string());
            bind_vals.push(today_str.to_string());
            bind_vals.push(cutoff.to_string());
        }
        if !agent_names.is_empty() {
            let placeholders = vec!["?"; agent_names.len()].join(", ");
            clauses.push(format!("LOWER(COALESCE(agent, '')) IN ({})", placeholders));
            for name in agent_names {
                bind_vals.push(name.to_lowercase());
            }
        }
        push_source_filter_clause(&mut clauses, &mut bind_vals, source_filter);

        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };

        let count_sql = format!("SELECT COUNT(*) FROM usage_logs {}", where_sql);
        let total: i64 = self.conn.query_row(
            &count_sql,
            rusqlite::params_from_iter(bind_vals.iter()),
            |r| r.get(0),
        )?;

        let data_sql = format!(
            "SELECT {} FROM usage_logs {} ORDER BY ts_ms DESC, id DESC LIMIT ? OFFSET ?",
            USAGE_LOG_SELECT_COLS, where_sql
        );
        let mut stmt = self.conn.prepare(&data_sql)?;
        let mut all_params: Vec<rusqlite::types::Value> = bind_vals
            .into_iter()
            .map(rusqlite::types::Value::Text)
            .collect();
        all_params.push(rusqlite::types::Value::Integer(limit));
        all_params.push(rusqlite::types::Value::Integer(offset));

        let rows = stmt.query_map(rusqlite::params_from_iter(all_params), row_to_usage_json)?;
        let mut out = vec![];
        for r in rows {
            out.push(r?);
        }
        Ok((out, total))
    }

    pub fn load_usage_logs_filtered(
        &self,
        cutoff_date: Option<&str>,
        today_str: &str,
        source_filter: &str,
        limit: i64,
    ) -> rusqlite::Result<Vec<Value>> {
        let mut clauses: Vec<String> = vec![];
        let mut bind_vals: Vec<String> = vec![];

        if let Some(cutoff) = cutoff_date {
            clauses.push("COALESCE(NULLIF(date, ''), ?) >= ?".to_string());
            bind_vals.push(today_str.to_string());
            bind_vals.push(cutoff.to_string());
        }
        push_source_filter_clause(&mut clauses, &mut bind_vals, source_filter);

        let where_sql = if clauses.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", clauses.join(" AND "))
        };
        let sql = format!(
            "SELECT {} FROM usage_logs {} ORDER BY ts_ms DESC, id DESC LIMIT ?",
            USAGE_LOG_SELECT_COLS, where_sql
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let mut all_params: Vec<rusqlite::types::Value> = bind_vals
            .into_iter()
            .map(rusqlite::types::Value::Text)
            .collect();
        all_params.push(rusqlite::types::Value::Integer(limit));

        let rows = stmt.query_map(rusqlite::params_from_iter(all_params), row_to_usage_json)?;
        let mut out = vec![];
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn insert_usage_log(&self, e: &Value) -> rusqlite::Result<i64> {
        let date = e["date"].as_str().unwrap_or_default();
        let time = e["time"].as_str().unwrap_or_default();
        let source = e
            .get("source")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("gateway");
        let ext_id: Option<&str> = e
            .get("extId")
            .or_else(|| e.get("ext_id"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let ts_ms = resolve_entry_ts_ms(e, date, time);
        let status = e.get("status").and_then(|v| v.as_i64()).unwrap_or_else(|| {
            if source == "local" {
                0
            } else {
                200
            }
        });

        self.conn.execute(
            "INSERT INTO usage_logs (time, agent, sub, model, cost, input, output, cache, cache_pct, speed, ttft, date, http_status, error_body, source, ext_id, ts_ms)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
            params![
                time,
                e["agent"].as_str().unwrap_or_default(),
                e["sub"].as_str().unwrap_or_default(),
                e["model"].as_str().unwrap_or_default(),
                e["cost"].as_str().unwrap_or_default(),
                e["input"].as_str().unwrap_or_default(),
                e["output"].as_str().unwrap_or_default(),
                e["cache"].as_str().unwrap_or_default(),
                e["cachePct"].as_str().unwrap_or_default(),
                e["speed"].as_str().unwrap_or_default(),
                e["ttft"].as_str().unwrap_or_default(),
                date,
                status,
                e["errorBody"].as_str().unwrap_or_default(),
                source,
                ext_id,
                ts_ms,
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn load_import_cursor(
        &self,
        agent_id: &str,
        source_key: &str,
    ) -> rusqlite::Result<Option<ImportCursorRow>> {
        self.conn
            .query_row(
                "SELECT agent_id, source_key, file_size, mtime_ms, byte_offset, state_json, updated_at
                 FROM usage_import_cursors WHERE agent_id = ?1 AND source_key = ?2",
                params![agent_id, source_key],
                |row| {
                    Ok(ImportCursorRow {
                        agent_id: row.get(0)?,
                        source_key: row.get(1)?,
                        file_size: row.get(2)?,
                        mtime_ms: row.get(3)?,
                        byte_offset: row.get(4)?,
                        state_json: row.get(5)?,
                        updated_at: row.get(6)?,
                    })
                },
            )
            .optional()
    }

    pub fn save_import_cursor(&self, row: &ImportCursorRow) -> rusqlite::Result<()> {
        let state = if row.state_json.trim().is_empty() {
            "{}"
        } else {
            row.state_json.as_str()
        };
        self.conn.execute(
            "INSERT INTO usage_import_cursors
             (agent_id, source_key, file_size, mtime_ms, byte_offset, state_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(agent_id, source_key) DO UPDATE SET
               file_size = excluded.file_size,
               mtime_ms = excluded.mtime_ms,
               byte_offset = excluded.byte_offset,
               state_json = excluded.state_json,
               updated_at = excluded.updated_at",
            params![
                row.agent_id,
                row.source_key,
                row.file_size,
                row.mtime_ms,
                row.byte_offset,
                state,
                row.updated_at,
            ],
        )?;
        Ok(())
    }

    pub fn clear_import_cursors(&self) -> rusqlite::Result<()> {
        self.conn.execute("DELETE FROM usage_import_cursors", [])?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn has_matching_gateway_usage(
        &self,
        agent_id: &str,
        ts_ms: i64,
        before_ms: i64,
        after_ms: i64,
        input_tokens: i64,
        output_tokens: i64,
        match_tokens: bool,
    ) -> rusqlite::Result<bool> {
        let lo = ts_ms.saturating_sub(before_ms.max(0));
        let hi = ts_ms.saturating_add(after_ms.max(0));
        let mut stmt = self.conn.prepare(
            "SELECT COALESCE(input, '0'), COALESCE(output, '0')
             FROM usage_logs
             WHERE LOWER(agent) = LOWER(?1) AND source = 'gateway' AND ts_ms BETWEEN ?2 AND ?3",
        )?;
        let mut rows = stmt.query(params![agent_id, lo, hi])?;
        while let Some(row) = rows.next()? {
            if !match_tokens {
                return Ok(true);
            }
            let row_in_str: String = row.get(0)?;
            let row_out_str: String = row.get(1)?;
            let row_in = parse_token_str(&row_in_str);
            let row_out = parse_token_str(&row_out_str);

            if row_out != output_tokens {
                continue;
            }
            if row_in == input_tokens {
                return Ok(true);
            }
            let diff = (row_in - input_tokens).abs();
            let denom = row_in.max(input_tokens);
            if diff <= 128 && denom > 0 && (diff as f64) / (denom as f64) <= 0.05 {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn upsert_local_usage_batch(&self, rows: &[Value]) -> rusqlite::Result<UpsertUsageResult> {
        let mut res = UpsertUsageResult::default();
        if rows.is_empty() {
            return Ok(res);
        }

        let tx = self.conn.unchecked_transaction()?;
        {
            let mut select_stmt = tx.prepare(
                "SELECT id, ts_ms, COALESCE(time, ''), COALESCE(agent, ''), COALESCE(sub, ''),
                        COALESCE(model, ''), COALESCE(cost, ''), COALESCE(input, ''),
                        COALESCE(output, ''), COALESCE(cache, ''), COALESCE(cache_pct, ''),
                        COALESCE(date, ''), COALESCE(http_status, 0), COALESCE(error_body, '')
                 FROM usage_logs WHERE ext_id = ?1 LIMIT 1",
            )?;
            let mut insert_stmt = tx.prepare(
                "INSERT INTO usage_logs
                 (time, agent, sub, model, cost, input, output, cache, cache_pct, speed, ttft, date, http_status, error_body, source, ext_id, ts_ms)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
            )?;
            let mut update_stmt = tx.prepare(
                "UPDATE usage_logs SET
                    time = ?1, agent = ?2, sub = ?3, model = ?4, cost = ?5,
                    input = ?6, output = ?7, cache = ?8, cache_pct = ?9,
                    speed = ?10, ttft = ?11, date = ?12, http_status = ?13,
                    error_body = ?14, source = ?15, ts_ms = ?16
                 WHERE id = ?17",
            )?;

            for e in rows {
                let date = e["date"].as_str().unwrap_or_default();
                let time = e["time"].as_str().unwrap_or_default();
                let agent = e["agent"].as_str().unwrap_or_default();
                let sub = e["sub"].as_str().unwrap_or_default();
                let model = e["model"].as_str().unwrap_or_default();
                let cost = e["cost"].as_str().unwrap_or_default();
                let input = e["input"].as_str().unwrap_or_default();
                let output = e["output"].as_str().unwrap_or_default();
                let cache = e["cache"].as_str().unwrap_or_default();
                let cache_pct = e["cachePct"].as_str().unwrap_or_default();
                let speed = e["speed"].as_str().unwrap_or_default();
                let ttft = e["ttft"].as_str().unwrap_or_default();
                let status = e.get("status").and_then(|v| v.as_i64()).unwrap_or(0);
                let error_body = e["errorBody"].as_str().unwrap_or_default();
                let source = e
                    .get("source")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("local");
                let ext_id: Option<&str> = e
                    .get("extId")
                    .or_else(|| e.get("ext_id"))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty());
                let ts_ms = resolve_entry_ts_ms(e, date, time);

                let existing = match ext_id {
                    Some(eid) => select_stmt
                        .query_row(params![eid], |row| {
                            Ok((
                                row.get::<_, i64>(0)?,
                                row.get::<_, i64>(1)?,
                                row.get::<_, String>(2)?,
                                row.get::<_, String>(3)?,
                                row.get::<_, String>(4)?,
                                row.get::<_, String>(5)?,
                                row.get::<_, String>(6)?,
                                row.get::<_, String>(7)?,
                                row.get::<_, String>(8)?,
                                row.get::<_, String>(9)?,
                                row.get::<_, String>(10)?,
                                row.get::<_, String>(11)?,
                                row.get::<_, i64>(12)?,
                                row.get::<_, String>(13)?,
                            ))
                        })
                        .optional()?,
                    None => None,
                };

                match existing {
                    None => {
                        insert_stmt.execute(params![
                            time, agent, sub, model, cost, input, output, cache, cache_pct, speed,
                            ttft, date, status, error_body, source, ext_id, ts_ms
                        ])?;
                        res.inserted += 1;
                    }
                    Some((
                        existing_id,
                        old_ts_ms,
                        old_time,
                        old_agent,
                        old_sub,
                        old_model,
                        old_cost,
                        old_input,
                        old_output,
                        old_cache,
                        old_cache_pct,
                        old_date,
                        old_status,
                        old_err,
                    )) => {
                        let changed = ts_ms > old_ts_ms
                            || time != old_time
                            || agent != old_agent
                            || sub != old_sub
                            || model != old_model
                            || cost != old_cost
                            || input != old_input
                            || output != old_output
                            || cache != old_cache
                            || cache_pct != old_cache_pct
                            || date != old_date
                            || status != old_status
                            || error_body != old_err;
                        if changed && ts_ms >= old_ts_ms {
                            update_stmt.execute(params![
                                time,
                                agent,
                                sub,
                                model,
                                cost,
                                input,
                                output,
                                cache,
                                cache_pct,
                                speed,
                                ttft,
                                date,
                                status,
                                error_body,
                                source,
                                ts_ms,
                                existing_id,
                            ])?;
                            res.updated += 1;
                        }
                    }
                }
            }
        }
        tx.commit()?;
        Ok(res)
    }

    pub fn clear_usage_logs(&self) -> rusqlite::Result<()> {
        // 仅清空 usage_logs，保留 usage_import_cursors 防止历史本地日志被重复扫回。
        self.conn.execute("DELETE FROM usage_logs", [])?;
        Ok(())
    }
}
fn row_to_usage_json(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let http_status: Option<i64> = row.get(13)?;
    let source = row
        .get::<_, Option<String>>(15)?
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "gateway".to_string());
    let status = http_status.unwrap_or_else(|| if source == "local" { 0 } else { 200 });
    Ok(json!({
        "id": row.get::<_, i64>(0)?,
        "time": row.get::<_, Option<String>>(1)?.unwrap_or_default(),
        "agent": row.get::<_, Option<String>>(2)?.unwrap_or_default(),
        "sub": row.get::<_, Option<String>>(3)?.unwrap_or_default(),
        "model": row.get::<_, Option<String>>(4)?.unwrap_or_default(),
        "cost": row.get::<_, Option<String>>(5)?.unwrap_or_default(),
        "input": row.get::<_, Option<String>>(6)?.unwrap_or_default(),
        "output": row.get::<_, Option<String>>(7)?.unwrap_or_default(),
        "cache": row.get::<_, Option<String>>(8)?.unwrap_or_default(),
        "cachePct": row.get::<_, Option<String>>(9)?.unwrap_or_default(),
        "speed": row.get::<_, Option<String>>(10)?.unwrap_or_default(),
        "ttft": row.get::<_, Option<String>>(11)?.unwrap_or_default(),
        "date": row.get::<_, Option<String>>(12)?.unwrap_or_default(),
        "status": status,
        "errorBody": row.get::<_, Option<String>>(14)?.unwrap_or_default(),
        "source": source,
        "tsMs": row.get::<_, Option<i64>>(16)?.unwrap_or(0),
    }))
}

fn push_source_filter_clause(
    clauses: &mut Vec<String>,
    bind_vals: &mut Vec<String>,
    source_filter: &str,
) {
    let sf = source_filter.trim().to_lowercase();
    if sf == "gateway" || sf == "local" {
        clauses.push("COALESCE(NULLIF(source, ''), 'gateway') = ?".to_string());
        bind_vals.push(sf);
    }
}

pub(super) fn parse_local_date_time_ms(date: &str, time: &str) -> Option<i64> {
    let d = date.trim();
    let t = time.trim();
    if d.is_empty() || t.is_empty() {
        return None;
    }
    let combined = format!("{} {}", d, t);
    for fmt in ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%d %H:%M:%S"] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(&combined, fmt) {
            let local_dt = Local
                .from_local_datetime(&ndt)
                .earliest()
                .or_else(|| Local.from_local_datetime(&ndt).latest());
            if let Some(dt) = local_dt {
                return Some(dt.timestamp_millis());
            }
        }
    }
    None
}

pub(super) fn parse_local_date_only_ms(date: &str, id: i64) -> Option<i64> {
    let d = date.trim();
    if d.is_empty() {
        return None;
    }
    let nd = NaiveDate::parse_from_str(d, "%Y-%m-%d").ok()?;
    let ndt = nd.and_hms_opt(0, 0, 0)?;
    let local_dt = Local
        .from_local_datetime(&ndt)
        .earliest()
        .or_else(|| Local.from_local_datetime(&ndt).latest())?;
    Some(local_dt.timestamp_millis() + (id.max(0) % 86_400_000))
}

fn resolve_entry_ts_ms(e: &Value, date: &str, time: &str) -> i64 {
    e.get("tsMs")
        .or_else(|| e.get("ts_ms"))
        .and_then(|v| v.as_i64())
        .filter(|&n| n > 0)
        .or_else(|| parse_local_date_time_ms(date, time))
        .unwrap_or_else(|| Local::now().timestamp_millis())
}

fn parse_token_str(s: &str) -> i64 {
    let mut txt = s.trim().to_uppercase().replace(',', "");
    let mut mult = 1.0;
    if txt.ends_with('K') {
        mult = 1e3;
        txt.pop();
    } else if txt.ends_with('M') {
        mult = 1e6;
        txt.pop();
    } else if txt.ends_with('B') {
        mult = 1e9;
        txt.pop();
    }
    (txt.trim().parse::<f64>().unwrap_or(0.0) * mult).round() as i64
}
