//! Skill registry rows.

use super::Db;
use rusqlite::params;
use serde_json::{json, Value};

impl Db {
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
}
