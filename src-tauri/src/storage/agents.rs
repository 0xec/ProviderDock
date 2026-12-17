//! Agent configuration plans.

use super::Db;
use crate::model::{AgentBinding, AgentConfigPlan};
use rusqlite::params;

impl Db {
    pub fn load_agent_plans(&self) -> rusqlite::Result<Vec<AgentConfigPlan>> {
        let mut stmt = self.conn.prepare(
            "SELECT agent_id, enabled, route_mode, bindings_json, default_sub_id, default_model_id, env_json, lock_auxiliary_model, thinking_level_mappings_json FROM agent_plans",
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
                lock_auxiliary_model: row.get::<_, Option<i64>>(7)?.unwrap_or(0) != 0,
                env,
                thinking_level_mappings: {
                    let mappings_json: Option<String> = row.get(8)?;
                    mappings_json
                        .as_deref()
                        .and_then(|s| serde_json::from_str(s).ok())
                        .unwrap_or_default()
                },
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
        let mappings =
            serde_json::to_string(&p.thinking_level_mappings).unwrap_or_else(|_| "{}".into());
        self.conn.execute(
            "INSERT OR REPLACE INTO agent_plans
             (agent_id, enabled, route_mode, bindings_json, default_sub_id, default_model_id, env_json, lock_auxiliary_model, thinking_level_mappings_json)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                p.agent_id,
                if p.enabled { 1 } else { 0 },
                p.route_mode,
                bindings,
                p.default_binding.sub_id,
                p.default_binding.model_id,
                env,
                if p.lock_auxiliary_model { 1 } else { 0 },
                mappings,
            ],
        )?;
        Ok(())
    }
}
