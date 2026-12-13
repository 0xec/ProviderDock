//! MCP server rows.

use super::Db;
use rusqlite::params;
use serde_json::{json, Value};

impl Db {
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
}
