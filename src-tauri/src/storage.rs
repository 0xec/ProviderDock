use crate::crypto;
use crate::model::*;
use crate::paths::db_path;
use chrono::{Local, NaiveDate, NaiveDateTime, TimeZone};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportCursorRow {
    pub agent_id: String,
    pub source_key: String,
    pub file_size: i64,
    pub mtime_ms: i64,
    pub byte_offset: i64,
    pub state_json: String,
    pub updated_at: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UpsertUsageResult {
    pub inserted: usize,
    pub updated: usize,
}

const USAGE_LOG_SELECT_COLS: &str =
    "id, time, agent, sub, model, cost, input, output, cache, cache_pct, speed, ttft, date, http_status, error_body, source, ts_ms";

pub struct Db {
    conn: Connection,
}

impl Db {
    #[cfg(test)]
    pub(crate) fn set_raw_models_json(&self, sub_id: &str, models_json: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE subscriptions SET models_json = ?1 WHERE id = ?2",
            params![models_json, sub_id],
        )?;
        Ok(())
    }

    pub fn open() -> rusqlite::Result<Self> {
        let path = db_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(&path)?;
        let _ = conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA busy_timeout = 5000;");
        let db = Self { conn };
        db.init()?;
        Ok(db)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> rusqlite::Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::init_from_connection(conn)
    }

    #[cfg(test)]
    pub fn init_from_connection(conn: Connection) -> rusqlite::Result<Self> {
        let db = Self { conn };
        db.init()?;
        Ok(db)
    }

    fn init(&self) -> rusqlite::Result<()> {
        let c = &self.conn;
        c.execute_batch(
            "CREATE TABLE IF NOT EXISTS subscriptions (
                id TEXT PRIMARY KEY, provider_id TEXT, name TEXT, protocol TEXT, endpoint TEXT,
                quota_endpoint TEXT, api_key_enc TEXT, team_id TEXT, project_id TEXT,
                quota_mode INTEGER, refresh_minutes INTEGER, models_json TEXT,
                windows_json TEXT, balance_text TEXT, status_json TEXT, last_quota_refresh_text TEXT,
                show_in_floating INTEGER NOT NULL DEFAULT 1,
                quota_snapshot_json TEXT,
                sort_order INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS agent_plans (
                agent_id TEXT PRIMARY KEY, enabled INTEGER, route_mode TEXT,
                bindings_json TEXT, default_sub_id TEXT, default_model_id TEXT,
                env_json TEXT NOT NULL DEFAULT '{}'
            );
            CREATE TABLE IF NOT EXISTS mcp_servers (
                id TEXT PRIMARY KEY, name TEXT, transport TEXT, desc TEXT, targets_json TEXT,
                headers_json TEXT NOT NULL DEFAULT '{}', env_json TEXT NOT NULL DEFAULT '{}'
            );
            CREATE TABLE IF NOT EXISTS skills (
                id TEXT PRIMARY KEY, name TEXT, source TEXT, desc TEXT, targets_json TEXT,
                update_available INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS usage_logs (
                id INTEGER PRIMARY KEY AUTOINCREMENT, time TEXT, agent TEXT, sub TEXT, model TEXT,
                cost TEXT, input TEXT, output TEXT, cache TEXT, cache_pct TEXT, speed TEXT, ttft TEXT,
                date TEXT, http_status INTEGER, error_body TEXT,
                source TEXT NOT NULL DEFAULT 'gateway', ext_id TEXT, ts_ms INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS usage_import_cursors (
                agent_id TEXT NOT NULL,
                source_key TEXT NOT NULL,
                file_size INTEGER NOT NULL DEFAULT 0,
                mtime_ms INTEGER NOT NULL DEFAULT 0,
                byte_offset INTEGER NOT NULL DEFAULT 0,
                state_json TEXT NOT NULL DEFAULT '{}',
                updated_at INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (agent_id, source_key)
            );
            CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT);",
        )?;
        // Best-effort column additions for older DBs.
        let _ = c.execute(
            "ALTER TABLE subscriptions ADD COLUMN quota_endpoint TEXT",
            [],
        );
        let _ = c.execute("ALTER TABLE subscriptions ADD COLUMN status_json TEXT", []);
        let _ = c.execute(
            "ALTER TABLE mcp_servers ADD COLUMN headers_json TEXT NOT NULL DEFAULT '{}'",
            [],
        );
        let _ = c.execute(
            "ALTER TABLE mcp_servers ADD COLUMN env_json TEXT NOT NULL DEFAULT '{}'",
            [],
        );
        let _ = c.execute(
            "ALTER TABLE subscriptions ADD COLUMN last_quota_refresh_text TEXT",
            [],
        );
        let _ = c.execute(
            "ALTER TABLE subscriptions ADD COLUMN show_in_floating INTEGER NOT NULL DEFAULT 1",
            [],
        );
        let _ = c.execute(
            "ALTER TABLE subscriptions ADD COLUMN quota_snapshot_json TEXT",
            [],
        );
        let _ = c.execute(
            "ALTER TABLE subscriptions ADD COLUMN sort_order INTEGER NOT NULL DEFAULT 0",
            [],
        );
        let _ = c.execute("ALTER TABLE usage_logs ADD COLUMN date TEXT", []);
        let _ = c.execute("ALTER TABLE usage_logs ADD COLUMN http_status INTEGER", []);
        let _ = c.execute("ALTER TABLE usage_logs ADD COLUMN error_body TEXT", []);
        let _ = c.execute(
            "ALTER TABLE usage_logs ADD COLUMN source TEXT NOT NULL DEFAULT 'gateway'",
            [],
        );
        let _ = c.execute("ALTER TABLE usage_logs ADD COLUMN ext_id TEXT", []);
        let _ = c.execute(
            "ALTER TABLE usage_logs ADD COLUMN ts_ms INTEGER NOT NULL DEFAULT 0",
            [],
        );
        let _ = c.execute(
            "ALTER TABLE skills ADD COLUMN update_available INTEGER NOT NULL DEFAULT 0",
            [],
        );
        let _ = c.execute(
            "ALTER TABLE agent_plans ADD COLUMN env_json TEXT NOT NULL DEFAULT '{}'",
            [],
        );
        c.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS ux_usage_logs_ext_id ON usage_logs(ext_id) WHERE ext_id IS NOT NULL;
             CREATE INDEX IF NOT EXISTS idx_usage_logs_ts ON usage_logs(ts_ms DESC, id DESC);
             CREATE INDEX IF NOT EXISTS idx_usage_logs_dedup ON usage_logs(agent, source, ts_ms);",
        )?;
        self.backfill_usage_log_ts_ms()?;
        Ok(())
    }

    /// 为历史迁移数据回填 `ts_ms`：按本地时区解析 `date + " " + time`，解析失败时使用有序基准值。
    fn backfill_usage_log_ts_ms(&self) -> rusqlite::Result<()> {
        let pending: Vec<(i64, String, String)> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id, COALESCE(date, ''), COALESCE(time, '') FROM usage_logs WHERE ts_ms = 0 ORDER BY id ASC")?;
            let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
            let mut list = vec![];
            for r in rows {
                list.push(r?);
            }
            list
        };
        if pending.is_empty() {
            return Ok(());
        }
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut upd = tx.prepare("UPDATE usage_logs SET ts_ms = ?1 WHERE id = ?2")?;
            for (id, date, time) in pending {
                let ts_ms = parse_local_date_time_ms(&date, &time)
                    .or_else(|| parse_local_date_only_ms(&date, id))
                    .unwrap_or_else(|| id.max(1));
                upd.execute(params![ts_ms, id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_subscriptions(&self) -> rusqlite::Result<Vec<SubscriptionAccount>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, provider_id, name, protocol, endpoint, quota_endpoint, api_key_enc,
                    team_id, project_id, quota_mode, refresh_minutes, models_json, windows_json,
                    balance_text, status_json, last_quota_refresh_text, show_in_floating,
                    quota_snapshot_json FROM subscriptions ORDER BY sort_order ASC, rowid ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let quota_mode: i64 = row.get::<_, Option<i64>>(9)?.unwrap_or(0);
            let models_json: Option<String> = row.get(11)?;
            let windows_json: Option<String> = row.get(12)?;
            let status_json: Option<String> = row.get(14)?;
            let snapshot_json: Option<String> = row.get(17)?;
            Ok(SubscriptionAccount {
                id: row.get(0)?,
                provider_id: row.get(1)?,
                name: row.get(2)?,
                protocol: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                endpoint: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                quota_endpoint: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                api_key: crypto::decrypt(&row.get::<_, Option<String>>(6)?.unwrap_or_default()),
                team_id: row.get::<_, Option<String>>(7)?.unwrap_or_default(),
                project_id: row.get::<_, Option<String>>(8)?.unwrap_or_default(),
                quota_mode: QuotaMode::from_int(quota_mode),
                refresh_interval_minutes: row.get::<_, Option<i64>>(10)?.unwrap_or(15) as i32,
                models: parse_models(models_json.as_deref()),
                windows: parse_windows(windows_json.as_deref()),
                balance_text: row.get::<_, Option<String>>(13)?.unwrap_or_default(),
                metrics: parse_metrics(status_json.as_deref()),
                quota_snapshot: snapshot_json
                    .as_deref()
                    .and_then(|s| serde_json::from_str(s).ok()),
                last_quota_refresh_text: row.get::<_, Option<String>>(15)?.unwrap_or_default(),
                show_in_floating: row.get::<_, Option<i64>>(16)?.unwrap_or(1) != 0,
            })
        })?;
        let mut out = vec![];
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn save_subscription(&self, s: &SubscriptionAccount) -> rusqlite::Result<()> {
        let models = serde_json::to_string(
            &s.models
                .iter()
                .map(|m| m.to_json_value())
                .collect::<Vec<_>>(),
        )
        .unwrap_or_else(|_| "[]".into());
        let windows = serde_json::to_string(
            &s.windows
                .iter()
                .map(|w| w.to_json_value())
                .collect::<Vec<_>>(),
        )
        .unwrap_or_else(|_| "[]".into());
        let metrics = serde_json::to_string(
            &s.metrics
                .iter()
                .map(|m| m.to_json_value())
                .collect::<Vec<_>>(),
        )
        .unwrap_or_else(|_| "[]".into());
        let snapshot_json = s
            .quota_snapshot
            .as_ref()
            .and_then(|snap| serde_json::to_string(snap).ok())
            .unwrap_or_default();
        self.conn.execute(
            "INSERT INTO subscriptions
             (id, provider_id, name, protocol, endpoint, quota_endpoint, api_key_enc, team_id,
              project_id, quota_mode, refresh_minutes, models_json, windows_json, balance_text,
              status_json, last_quota_refresh_text, show_in_floating, quota_snapshot_json, sort_order)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,
                     (SELECT COALESCE(MAX(sort_order), -1) + 1 FROM subscriptions))
             ON CONFLICT(id) DO UPDATE SET
              provider_id=excluded.provider_id, name=excluded.name, protocol=excluded.protocol,
              endpoint=excluded.endpoint, quota_endpoint=excluded.quota_endpoint,
              api_key_enc=excluded.api_key_enc, team_id=excluded.team_id,
              project_id=excluded.project_id, quota_mode=excluded.quota_mode,
              refresh_minutes=excluded.refresh_minutes, models_json=excluded.models_json,
              windows_json=excluded.windows_json, balance_text=excluded.balance_text,
              status_json=excluded.status_json,
              last_quota_refresh_text=excluded.last_quota_refresh_text,
              show_in_floating=excluded.show_in_floating,
              quota_snapshot_json=excluded.quota_snapshot_json",
            params![
                s.id,
                s.provider_id,
                s.name,
                s.protocol,
                s.endpoint,
                s.quota_endpoint,
                crypto::encrypt(&s.api_key),
                s.team_id,
                s.project_id,
                s.quota_mode.as_int(),
                s.refresh_interval_minutes,
                models,
                windows,
                s.balance_text,
                metrics,
                s.last_quota_refresh_text,
                if s.show_in_floating { 1i64 } else { 0i64 },
                snapshot_json,
            ],
        )?;
        Ok(())
    }

    pub fn delete_subscription(&self, id: &str) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM subscriptions WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn save_subscription_order(&self, ordered_ids: &[String]) -> rusqlite::Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut stmt = tx.prepare("UPDATE subscriptions SET sort_order = ?1 WHERE id = ?2")?;
            for (idx, id) in ordered_ids.iter().enumerate() {
                stmt.execute(params![idx as i64, id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_agent_plans(&self) -> rusqlite::Result<Vec<AgentConfigPlan>> {
        let mut stmt = self.conn.prepare(
            "SELECT agent_id, enabled, route_mode, bindings_json, default_sub_id, default_model_id, env_json FROM agent_plans",
        )?;
        let rows = stmt.query_map([], |row| {
            let bindings_json: Option<String> = row.get(3)?;
            let bindings: Vec<AgentBinding> = bindings_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            let env_json: Option<String> = row.get(6)?;
            let env = env_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default();
            Ok(AgentConfigPlan {
                agent_id: row.get(0)?,
                enabled: row.get::<_, Option<i64>>(1)?.unwrap_or(0) != 0,
                route_mode: row
                    .get::<_, Option<String>>(2)?
                    .unwrap_or_else(|| "direct".to_string()),
                gateway_port: 18080,
                bindings,
                default_binding: AgentBinding {
                    sub_id: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    model_id: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                },
                env,
            })
        })?;
        let mut out = vec![];
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn save_agent_plan(&self, p: &AgentConfigPlan) -> rusqlite::Result<()> {
        let bindings = serde_json::to_string(&p.bindings).unwrap_or_else(|_| "[]".into());
        let env = serde_json::to_string(&p.env).unwrap_or_else(|_| "{}".into());
        self.conn.execute(
            "INSERT OR REPLACE INTO agent_plans
             (agent_id, enabled, route_mode, bindings_json, default_sub_id, default_model_id, env_json)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                p.agent_id,
                if p.enabled { 1 } else { 0 },
                p.route_mode,
                bindings,
                p.default_binding.sub_id,
                p.default_binding.model_id,
                env
            ],
        )?;
        Ok(())
    }

    pub fn load_mcp_servers(&self) -> rusqlite::Result<Vec<Value>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, transport, desc, targets_json, headers_json, env_json FROM mcp_servers ORDER BY LOWER(name), id")?;
        let rows = stmt.query_map([], |row| {
            let targets_json: Option<String> = row.get(4)?;
            let targets: Value = targets_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| json!({}));
            let headers_json: Option<String> = row.get(5)?;
            let headers: Value = headers_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| json!({}));
            let env_json: Option<String> = row.get(6)?;
            let env: Value = env_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| json!({}));
            Ok(json!({
                "id": row.get::<_, String>(0)?,
                "name": row.get::<_, String>(1)?,
                "transport": row.get::<_, String>(2)?,
                "desc": row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                "targets": targets,
                "headers": headers,
                "env": env,
            }))
        })?;
        let mut out = vec![];
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn save_mcp_server(&self, m: &Value) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO mcp_servers (id, name, transport, desc, targets_json, headers_json, env_json) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                m["id"].as_str().unwrap_or_default(),
                m["name"].as_str().unwrap_or_default(),
                m["transport"].as_str().unwrap_or_default(),
                m["desc"].as_str().unwrap_or_default(),
                serde_json::to_string(m.get("targets").unwrap_or(&json!({}))).unwrap_or_else(|_| "{}".into()),
                serde_json::to_string(m.get("headers").unwrap_or(&json!({}))).unwrap_or_else(|_| "{}".into()),
                serde_json::to_string(m.get("env").unwrap_or(&json!({}))).unwrap_or_else(|_| "{}".into()),
            ],
        )?;
        Ok(())
    }

    pub fn delete_mcp_server(&self, id: &str) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM mcp_servers WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn load_skills(&self) -> rusqlite::Result<Vec<Value>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, source, desc, targets_json, update_available FROM skills ORDER BY LOWER(name), id")?;
        let rows = stmt.query_map([], |row| {
            let targets_json: Option<String> = row.get(4)?;
            let targets: Value = targets_json
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_else(|| json!({}));
            Ok(json!({
                "id": row.get::<_, String>(0)?,
                "name": row.get::<_, String>(1)?,
                "source": row.get::<_, Option<String>>(2)?.unwrap_or_default(),
                "desc": row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                "targets": targets,
                "updateAvailable": row.get::<_, i64>(5).unwrap_or(0) != 0,
            }))
        })?;
        let mut out = vec![];
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn save_skill(&self, m: &Value) -> rusqlite::Result<()> {
        let update_available = if m["updateAvailable"].as_bool().unwrap_or(false) {
            1i64
        } else {
            0i64
        };
        self.conn.execute(
            "INSERT OR REPLACE INTO skills (id, name, source, desc, targets_json, update_available) VALUES (?1,?2,?3,?4,?5,?6)",
            params![
                m["id"].as_str().unwrap_or_default(),
                m["name"].as_str().unwrap_or_default(),
                m["source"].as_str().unwrap_or_default(),
                m["desc"].as_str().unwrap_or_default(),
                serde_json::to_string(m.get("targets").unwrap_or(&json!({}))).unwrap_or_else(|_| "{}".into()),
                update_available,
            ],
        )?;
        Ok(())
    }

    pub fn delete_skill(&self, id: &str) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM skills WHERE id = ?1", params![id])?;
        Ok(())
    }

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
        let status = e
            .get("status")
            .and_then(|v| v.as_i64())
            .unwrap_or_else(|| if source == "local" { 0 } else { 200 });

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

    pub fn get_setting(&self, key: &str, default_val: &str) -> String {
        self.conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
            .unwrap_or_else(|| default_val.to_string())
    }

    pub fn set_setting(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn delete_setting(&self, key: &str) -> rusqlite::Result<()> {
        self.conn
            .execute("DELETE FROM settings WHERE key = ?1", params![key])?;
        Ok(())
    }

    pub fn load_all_settings(&self) -> rusqlite::Result<std::collections::BTreeMap<String, String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT key, value FROM settings ORDER BY key ASC")?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?.unwrap_or_default(),
            ))
        })?;
        let mut out = std::collections::BTreeMap::new();
        for r in rows {
            let (k, v) = r?;
            out.insert(k, v);
        }
        Ok(out)
    }

    /// 在单个数据库事务中原子应用云同步快照（保留本地用量日志与本地云同步自身设置）。
    pub fn apply_cloud_sync_snapshot(
        &self,
        subs: &[SubscriptionAccount],
        plans: &[AgentConfigPlan],
        mcp_servers: &[Value],
        skills: &[Value],
        settings: &std::collections::BTreeMap<String, String>,
        synced_setting_keys: &[&str],
    ) -> rusqlite::Result<()> {
        let tx = self.conn.unchecked_transaction()?;

        tx.execute("DELETE FROM subscriptions", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO subscriptions
                 (id, provider_id, name, protocol, endpoint, quota_endpoint, api_key_enc, team_id,
                  project_id, quota_mode, refresh_minutes, models_json, windows_json, balance_text,
                  status_json, last_quota_refresh_text, show_in_floating, quota_snapshot_json, sort_order)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19)",
            )?;
            for (idx, s) in subs.iter().enumerate() {
                let models = serde_json::to_string(
                    &s.models.iter().map(|m| m.to_json_value()).collect::<Vec<_>>(),
                )
                .unwrap_or_else(|_| "[]".into());
                let windows = serde_json::to_string(
                    &s.windows.iter().map(|w| w.to_json_value()).collect::<Vec<_>>(),
                )
                .unwrap_or_else(|_| "[]".into());
                let metrics = serde_json::to_string(
                    &s.metrics.iter().map(|m| m.to_json_value()).collect::<Vec<_>>(),
                )
                .unwrap_or_else(|_| "[]".into());
                let snapshot_json = s
                    .quota_snapshot
                    .as_ref()
                    .and_then(|snap| serde_json::to_string(snap).ok())
                    .unwrap_or_default();
                stmt.execute(params![
                    s.id,
                    s.provider_id,
                    s.name,
                    s.protocol,
                    s.endpoint,
                    s.quota_endpoint,
                    crypto::encrypt(&s.api_key),
                    s.team_id,
                    s.project_id,
                    s.quota_mode.as_int(),
                    s.refresh_interval_minutes,
                    models,
                    windows,
                    s.balance_text,
                    metrics,
                    s.last_quota_refresh_text,
                    if s.show_in_floating { 1i64 } else { 0i64 },
                    snapshot_json,
                    idx as i64,
                ])?;
            }
        }

        // 保留本机每个 Agent 的启用/停用开关状态，不随云端快照覆盖。
        let mut local_enabled: std::collections::HashMap<String, bool> =
            std::collections::HashMap::new();
        {
            let mut q = tx.prepare("SELECT agent_id, enabled FROM agent_plans")?;
            let rows = q.query_map([], |row| {
                let id: String = row.get(0)?;
                let en: i64 = row.get(1)?;
                Ok((id, en != 0))
            })?;
            for r in rows {
                let (id, en) = r?;
                local_enabled.insert(id, en);
            }
        }

        tx.execute("DELETE FROM agent_plans", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO agent_plans
                 (agent_id, enabled, route_mode, bindings_json, default_sub_id, default_model_id, env_json)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
            )?;
            let mut seen_agents = std::collections::HashSet::new();
            for p in plans {
                seen_agents.insert(p.agent_id.clone());
                let bindings = serde_json::to_string(&p.bindings).unwrap_or_else(|_| "[]".into());
                let env = serde_json::to_string(&p.env).unwrap_or_else(|_| "{}".into());
                let keep_enabled = local_enabled.get(&p.agent_id).copied().unwrap_or(false);
                stmt.execute(params![
                    p.agent_id,
                    if keep_enabled { 1 } else { 0 },
                    p.route_mode,
                    bindings,
                    p.default_binding.sub_id,
                    p.default_binding.model_id,
                    env,
                ])?;
            }
            for ag in crate::agents::registry().all() {
                let ag_id = ag.id();
                if !seen_agents.contains(ag_id) {
                    let keep_enabled = local_enabled.get(ag_id).copied().unwrap_or(false);
                    stmt.execute(params![
                        ag_id,
                        if keep_enabled { 1i64 } else { 0i64 },
                        "proxy",
                        "[]",
                        "",
                        "",
                        "{}"
                    ])?;
                }
            }
        }

        tx.execute("DELETE FROM mcp_servers", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO mcp_servers
                 (id, name, transport, desc, targets_json, headers_json, env_json)
                 VALUES (?1,?2,?3,?4,?5,?6,?7)",
            )?;
            for m in mcp_servers {
                stmt.execute(params![
                    m["id"].as_str().unwrap_or_default(),
                    m["name"].as_str().unwrap_or_default(),
                    m["transport"].as_str().unwrap_or_default(),
                    m["desc"].as_str().unwrap_or_default(),
                    serde_json::to_string(m.get("targets").unwrap_or(&json!({})))
                        .unwrap_or_else(|_| "{}".into()),
                    serde_json::to_string(m.get("headers").unwrap_or(&json!({})))
                        .unwrap_or_else(|_| "{}".into()),
                    serde_json::to_string(m.get("env").unwrap_or(&json!({})))
                        .unwrap_or_else(|_| "{}".into()),
                ])?;
            }
        }

        tx.execute("DELETE FROM skills", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT OR REPLACE INTO skills
                 (id, name, source, desc, targets_json, update_available)
                 VALUES (?1,?2,?3,?4,?5,?6)",
            )?;
            for sk in skills {
                let update_available = if sk["updateAvailable"].as_bool().unwrap_or(false) {
                    1i64
                } else {
                    0i64
                };
                stmt.execute(params![
                    sk["id"].as_str().unwrap_or_default(),
                    sk["name"].as_str().unwrap_or_default(),
                    sk["source"].as_str().unwrap_or_default(),
                    sk["desc"].as_str().unwrap_or_default(),
                    serde_json::to_string(sk.get("targets").unwrap_or(&json!({})))
                        .unwrap_or_else(|_| "{}".into()),
                    update_available,
                ])?;
            }
        }

        {
            let mut upsert_setting =
                tx.prepare("INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)")?;
            let mut del_setting = tx.prepare("DELETE FROM settings WHERE key = ?1")?;
            for &key in synced_setting_keys {
                if let Some(val) = settings.get(key) {
                    upsert_setting.execute(params![key, val])?;
                } else {
                    del_setting.execute(params![key])?;
                }
            }
        }

        tx.commit()?;
        Ok(())
    }
}

fn parse_models(json: Option<&str>) -> Vec<ModelSpec> {
    let arr: Vec<Value> = json
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    arr.into_iter()
        .map(|v| {
            let mut m = ModelSpec::new(
                v["id"].as_str().unwrap_or_default(),
                v["contextLimitK"].as_i64().unwrap_or(200) as i32,
                v["maxOutputTokensK"].as_i64().unwrap_or(16) as i32,
                &[],
                &[],
            );
            let raw_modalities: Vec<String> = v["inputModalities"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            m.input_modalities =
                crate::agents::config_io::normalize_input_modalities(&raw_modalities);
            let raw_reasoning: Vec<String> = v["reasoningLevels"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            m.reasoning_levels =
                crate::agents::config_io::normalize_reasoning_levels(&raw_reasoning);
            // 加载用户自定义的显示名称；缺失/为空时保持空字符串，
            // 展示时由 display_name_for_user() 回退为模型 ID。
            m.display_name = v["displayName"].as_str().unwrap_or_default().to_string();
            m
        })
        .collect()
}

fn parse_windows(json: Option<&str>) -> Vec<QuotaWindow> {
    let arr: Vec<Value> = json
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    arr.into_iter()
        .map(|v| QuotaWindow {
            label: v["label"].as_str().unwrap_or_default().to_string(),
            remaining_percent: v["remainingPercent"].as_i64().unwrap_or(100) as i32,
            reset_text: v["resetText"].as_str().unwrap_or_default().to_string(),
            period_key: v
                .get("period")
                .or_else(|| v.get("periodKey"))
                .and_then(|x| x.as_str())
                .map(String::from),
            reset_at_ms: v.get("resetAtMs").and_then(|x| x.as_i64()),
        })
        .collect()
}

fn parse_metrics(json: Option<&str>) -> Vec<QuotaMetric> {
    let arr: Vec<Value> = json
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    arr.into_iter()
        .map(|v| QuotaMetric {
            label: v["label"].as_str().unwrap_or_default().to_string(),
            value: v["value"].as_str().unwrap_or_default().to_string(),
            kind: v["kind"].as_str().unwrap_or("text").to_string(),
            remaining_percent: v["remainingPercent"].as_i64().unwrap_or(-1) as i32,
        })
        .collect()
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

fn parse_local_date_time_ms(date: &str, time: &str) -> Option<i64> {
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

fn parse_local_date_only_ms(date: &str, id: i64) -> Option<i64> {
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
