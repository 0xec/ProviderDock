//! Subscription rows: load/save/delete, ordering, and legacy JSON decoding.

use super::Db;
use crate::crypto;
use crate::model::{ModelSpec, QuotaMetric, QuotaMode, QuotaWindow, SubscriptionAccount};
use rusqlite::{params, OptionalExtension};
use serde_json::Value;

impl Db {
    #[cfg(test)]
    pub(crate) fn set_raw_models_json(
        &self,
        sub_id: &str,
        models_json: &str,
    ) -> rusqlite::Result<()> {
        self.conn.execute(
            "UPDATE subscriptions SET models_json = ?1 WHERE id = ?2",
            params![models_json, sub_id],
        )?;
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
            let api_key_enc: String = row.get::<_, Option<String>>(6)?.unwrap_or_default();
            let account = SubscriptionAccount {
                id: row.get(0)?,
                provider_id: row.get(1)?,
                name: row.get(2)?,
                protocol: row.get::<_, Option<String>>(3)?.unwrap_or_default(),
                endpoint: row.get::<_, Option<String>>(4)?.unwrap_or_default(),
                quota_endpoint: row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                api_key: String::new(),
                key_unavailable: false,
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
            };
            Ok((account, api_key_enc))
        })?;
        let mut out = vec![];
        for r in rows {
            let (mut sub, raw_enc) = r?;
            if raw_enc.is_empty() {
                out.push(sub);
                continue;
            }
            match crypto::decrypt_checked(&raw_enc) {
                Ok(plain) => {
                    sub.api_key = plain;
                    if raw_enc.starts_with("enc:v1:") {
                        // Legacy v1 (unauthenticated XOR stream) is migrated to
                        // authenticated AES-GCM v2 on load so it stops being accepted.
                        match crypto::encrypt_checked(&sub.api_key) {
                            Ok(new_enc) => {
                                if let Err(e) = self.conn.execute(
                                    "UPDATE subscriptions SET api_key_enc = ?1 WHERE id = ?2",
                                    params![new_enc, sub.id],
                                ) {
                                    crate::logger::warn(
                                        "providerdock.db",
                                        &format!("迁移订阅 {} 的旧版密文失败: {}", sub.id, e),
                                    );
                                }
                            }
                            Err(e) => crate::logger::warn(
                                "providerdock.db",
                                &format!("迁移订阅 {} 的旧版密文失败: {}", sub.id, e),
                            ),
                        }
                    }
                }
                Err(e) => {
                    // Keep the raw ciphertext untouched and remember that the key is
                    // unavailable, so later saves never overwrite it with an empty key.
                    crate::logger::warn(
                        "providerdock.db",
                        &format!("解密订阅 {} 的 API Key 失败（保留原密文）: {}", sub.id, e),
                    );
                    sub.key_unavailable = true;
                }
            }
            out.push(sub);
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
        let api_key_enc = if s.api_key.is_empty() {
            // An empty in-memory key means "no new secret supplied" (redacted UI,
            // or a previous decrypt failure). Preserve the stored ciphertext for
            // the same provider instead of overwriting it with an empty value.
            let existing: Option<(String, String)> = self
                .conn
                .query_row(
                    "SELECT COALESCE(api_key_enc, ''), provider_id FROM subscriptions WHERE id = ?1",
                    params![s.id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            match existing {
                Some((enc, provider_id))
                    if !enc.is_empty() && provider_id == s.provider_id =>
                {
                    enc
                }
                _ => String::new(),
            }
        } else {
            crypto::encrypt_checked(&s.api_key).map_err(|e| {
                crate::logger::warn("providerdock.db", &format!("加密订阅 API Key 失败: {}", e));
                rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(e)))
            })?
        };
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
