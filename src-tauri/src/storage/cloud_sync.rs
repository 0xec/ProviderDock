//! Atomic application of a cloud-sync snapshot.

use super::Db;
use crate::crypto;
use crate::model::{AgentConfigPlan, SubscriptionAccount};
use rusqlite::params;
use serde_json::{json, Value};

impl Db {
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
                let api_key_enc = crypto::encrypt_checked(&s.api_key)
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(e.into()))?;
                stmt.execute(params![
                    s.id,
                    s.provider_id,
                    s.name,
                    s.protocol,
                    s.endpoint,
                    s.quota_endpoint,
                    api_key_enc,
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
                let en = row.get::<_, Option<i64>>(1)?.unwrap_or(0);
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
                 (agent_id, enabled, route_mode, bindings_json, default_sub_id, default_model_id, env_json, lock_auxiliary_model, thinking_fallback_direction)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            )?;
            let mut seen_agents = std::collections::HashSet::new();
            for p in plans {
                seen_agents.insert(p.agent_id.clone());
                let bindings = serde_json::to_string(&p.bindings).unwrap_or_else(|_| "[]".into());
                let env = serde_json::to_string(&p.env).unwrap_or_else(|_| "{}".into());
                let direction = p.thinking_fallback_direction.as_str();
                let keep_enabled = local_enabled.get(&p.agent_id).copied().unwrap_or(false);
                stmt.execute(params![
                    p.agent_id,
                    if keep_enabled { 1 } else { 0 },
                    p.route_mode,
                    bindings,
                    p.default_binding.sub_id,
                    p.default_binding.model_id,
                    env,
                    if p.lock_auxiliary_model { 1 } else { 0 },
                    direction,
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
                        "{}",
                        0i64,
                        "up",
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
                let raw_id = sk["id"].as_str().unwrap_or_default();
                let validated_id = crate::skills::validate_skill_id(raw_id)
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::new(std::io::ErrorKind::InvalidInput, e))))?;
                let update_available = if sk["updateAvailable"].as_bool().unwrap_or(false) {
                    1i64
                } else {
                    0i64
                };
                stmt.execute(params![
                    validated_id,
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
