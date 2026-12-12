use crate::crypto;
use crate::model::*;
use crate::paths::db_path;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub struct Db {
    conn: Connection,
}

impl Db {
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
                date TEXT, http_status INTEGER, error_body TEXT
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
            "ALTER TABLE skills ADD COLUMN update_available INTEGER NOT NULL DEFAULT 0",
            [],
        );
        let _ = c.execute(
            "ALTER TABLE agent_plans ADD COLUMN env_json TEXT NOT NULL DEFAULT '{}'",
            [],
        );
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
        let mut stmt = self.conn.prepare(
            "SELECT id, time, agent, sub, model, cost, input, output, cache, cache_pct, speed, ttft, date, http_status, error_body
             FROM usage_logs ORDER BY id DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit], |row| {
            let http_status: Option<i64> = row.get(13)?;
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
                "status": http_status.unwrap_or(200),
                "errorBody": row.get::<_, Option<String>>(14)?.unwrap_or_default(),
            }))
        })?;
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
            "SELECT id, time, agent, sub, model, cost, input, output, cache, cache_pct, speed, ttft, date, http_status, error_body
             FROM usage_logs {} ORDER BY id DESC LIMIT ? OFFSET ?",
            where_sql
        );
        let mut stmt = self.conn.prepare(&data_sql)?;
        let mut all_params: Vec<rusqlite::types::Value> = bind_vals
            .into_iter()
            .map(rusqlite::types::Value::Text)
            .collect();
        all_params.push(rusqlite::types::Value::Integer(limit));
        all_params.push(rusqlite::types::Value::Integer(offset));

        let rows = stmt.query_map(rusqlite::params_from_iter(all_params), |row| {
            let http_status: Option<i64> = row.get(13)?;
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
                "status": http_status.unwrap_or(200),
                "errorBody": row.get::<_, Option<String>>(14)?.unwrap_or_default(),
            }))
        })?;
        let mut out = vec![];
        for r in rows {
            out.push(r?);
        }
        Ok((out, total))
    }

    pub fn insert_usage_log(&self, e: &Value) -> rusqlite::Result<i64> {
        self.conn.execute(
            "INSERT INTO usage_logs (time, agent, sub, model, cost, input, output, cache, cache_pct, speed, ttft, date, http_status, error_body)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            params![
                e["time"].as_str().unwrap_or_default(),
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
                e["date"].as_str().unwrap_or_default(),
                e["status"].as_i64().unwrap_or(200),
                e["errorBody"].as_str().unwrap_or_default(),
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn clear_usage_logs(&self) -> rusqlite::Result<()> {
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
            m.input_modalities = v["inputModalities"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            if m.input_modalities.is_empty() {
                m.input_modalities.push("text".to_string());
            }
            m.reasoning_levels = v["reasoningLevels"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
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
