//! Usage logs persisted from gateway-proxied requests.

use super::Db;
use chrono::{Local, NaiveDate, NaiveDateTime, TimeZone};
use rusqlite::params;
use serde_json::{json, Value};

/// List/analytics queries intentionally omit `error_body` and `request_body`:
/// those prompt/response payloads are loaded on demand via `load_usage_log_bodies`.
const USAGE_LOG_SELECT_COLS: &str =
    "id, time, agent, sub, model, cost, input, output, cache, cache_pct, speed, ttft, date, http_status, '' AS error_body, source, ts_ms, session_id, effort, '' AS request_body";
const MAX_USAGE_LOG_ROWS: i64 = 50_000;

/// Usage stats only count traffic proxied by this app; direct-connect clients
/// never reach the gateway and rows from the removed local-log importer are
/// excluded as well.
const GATEWAY_ONLY_CLAUSE: &str = "COALESCE(NULLIF(source, ''), 'gateway') = 'gateway'";

impl Db {
    pub fn load_usage_logs(&self, limit: i64) -> rusqlite::Result<Vec<Value>> {
        let sql = format!(
            "SELECT {} FROM usage_logs WHERE {} ORDER BY ts_ms DESC, id DESC LIMIT ?1",
            USAGE_LOG_SELECT_COLS, GATEWAY_ONLY_CLAUSE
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
        clauses.push(GATEWAY_ONLY_CLAUSE.to_string());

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
        agent_names: &[String],
        cutoff_date: Option<&str>,
        today_str: &str,
        limit: i64,
    ) -> rusqlite::Result<Vec<Value>> {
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
        clauses.push(GATEWAY_ONLY_CLAUSE.to_string());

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
        let session_id: Option<&str> = e
            .get("sessionId")
            .or_else(|| e.get("session_id"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());
        let ts_ms = resolve_entry_ts_ms(e, date, time);
        let status = e.get("status").and_then(|v| v.as_i64()).unwrap_or(200);
        let effort: Option<&str> = e
            .get("effort")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty());

        self.conn.execute(
            "INSERT INTO usage_logs (time, agent, sub, model, cost, input, output, cache, cache_pct, speed, ttft, date, http_status, error_body, source, ext_id, ts_ms, session_id, effort, request_body)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20)",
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
                session_id,
                effort,
                e["requestBody"].as_str().unwrap_or_default(),
            ],
        )?;
        let id = self.conn.last_insert_rowid();
        if id % 100 == 0 {
            let _ = self.conn.execute(
                "DELETE FROM usage_logs WHERE id IN (
                    SELECT id FROM usage_logs ORDER BY ts_ms DESC, id DESC LIMIT -1 OFFSET ?1
                )",
                params![MAX_USAGE_LOG_ROWS],
            );
        }
        Ok(id)
    }

    /// Load the stored request/response payloads for one usage log row on demand.
    pub fn load_usage_log_bodies(&self, id: i64) -> rusqlite::Result<Option<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT request_body, error_body FROM usage_logs WHERE id = ?1")?;
        let mut rows = stmt.query(params![id])?;
        if let Some(row) = rows.next()? {
            Ok(Some((
                row.get::<_, Option<String>>(0)?.unwrap_or_default(),
                row.get::<_, Option<String>>(1)?.unwrap_or_default(),
            )))
        } else {
            Ok(None)
        }
    }

    pub fn clear_usage_logs(&self) -> rusqlite::Result<()> {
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
    let status = http_status.unwrap_or(200);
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
        "sessionId": row.get::<_, Option<String>>(17)?.unwrap_or_default(),
        "effort": row.get::<_, Option<String>>(18)?.unwrap_or_default(),
        "requestBody": row.get::<_, Option<String>>(19)?.unwrap_or_default(),
    }))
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
