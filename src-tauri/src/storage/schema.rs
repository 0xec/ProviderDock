//! Schema bootstrap and data migrations.

use super::usage::{parse_local_date_only_ms, parse_local_date_time_ms};
use super::Db;
use rusqlite::params;

impl Db {
    pub(super) fn init(&self) -> rusqlite::Result<()> {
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
                env_json TEXT NOT NULL DEFAULT '{}',
                lock_auxiliary_model INTEGER NOT NULL DEFAULT 0,
                thinking_level_mappings_json TEXT NOT NULL DEFAULT '{}'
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
                date TEXT, http_status INTEGER, error_body TEXT, request_body TEXT,
                source TEXT NOT NULL DEFAULT 'gateway', ext_id TEXT, ts_ms INTEGER NOT NULL DEFAULT 0,
                session_id TEXT, effort TEXT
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
        let _ = c.execute("ALTER TABLE usage_logs ADD COLUMN request_body TEXT", []);
        let _ = c.execute(
            "ALTER TABLE usage_logs ADD COLUMN source TEXT NOT NULL DEFAULT 'gateway'",
            [],
        );
        let _ = c.execute("ALTER TABLE usage_logs ADD COLUMN ext_id TEXT", []);
        let _ = c.execute(
            "ALTER TABLE usage_logs ADD COLUMN ts_ms INTEGER NOT NULL DEFAULT 0",
            [],
        );
        let _ = c.execute("ALTER TABLE usage_logs ADD COLUMN session_id TEXT", []);
        let _ = c.execute("ALTER TABLE usage_logs ADD COLUMN effort TEXT", []);
        let _ = c.execute(
            "ALTER TABLE skills ADD COLUMN update_available INTEGER NOT NULL DEFAULT 0",
            [],
        );
        let _ = c.execute(
            "ALTER TABLE agent_plans ADD COLUMN env_json TEXT NOT NULL DEFAULT '{}'",
            [],
        );
        let _ = c.execute(
            "ALTER TABLE agent_plans ADD COLUMN lock_auxiliary_model INTEGER NOT NULL DEFAULT 0",
            [],
        );
        let _ = c.execute(
            "ALTER TABLE agent_plans ADD COLUMN thinking_level_mappings_json TEXT NOT NULL DEFAULT '{}'",
            [],
        );
        c.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS ux_usage_logs_ext_id ON usage_logs(ext_id) WHERE ext_id IS NOT NULL;
             CREATE INDEX IF NOT EXISTS idx_usage_logs_ts ON usage_logs(ts_ms DESC, id DESC);
             CREATE INDEX IF NOT EXISTS idx_usage_logs_dedup ON usage_logs(agent, source, ts_ms);",
        )?;
        // Drop rows that the removed local-log importer merged in: they duplicate
        // proxied traffic and must not count toward usage stats.
        let _ = c.execute("DELETE FROM usage_logs WHERE source = 'local'", []);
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
}
