//! Export-side payload assembly: normalization, content hashing, and envelope
//! construction for the backup file.

use super::config::SYNCED_SETTING_KEYS;
use super::plugins::pack_provider_plugins;
use super::skills_archive;
use crate::model::{AgentConfigPlan, SubscriptionAccount};
use crate::state::AppState;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CloudSyncPayloadCounts {
    pub subscriptions: usize,
    pub agent_plans: usize,
    pub mcp_servers: usize,
    pub skills: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct CloudSyncMeta {
    pub format_version: u32,
    pub app_version: String,
    pub profile: String,
    pub device_id: String,
    pub updated_at_ms: i64,
    pub content_sha256: String,
    pub encrypted: bool,
    pub counts: CloudSyncPayloadCounts,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudSyncPayload {
    pub format_version: u32,
    pub exported_at_ms: i64,
    pub device_id: String,
    #[serde(default)]
    pub subscriptions: Vec<SubscriptionAccount>,
    #[serde(default)]
    pub agent_plans: Vec<AgentConfigPlan>,
    #[serde(default)]
    pub mcp_servers: Vec<Value>,
    #[serde(default)]
    pub skills: Vec<Value>,
    #[serde(default)]
    pub settings: BTreeMap<String, String>,
    #[serde(default)]
    pub skills_archive_gzip_base64: String,
    #[serde(default)]
    pub provider_plugins: BTreeMap<String, String>,
}

fn normalize_agent_plan_for_sync(mut plan: AgentConfigPlan) -> AgentConfigPlan {
    // 各设备上的 Agent 本地启用开关不同步，导出与哈希计算时统一归零。
    plan.enabled = false;
    plan
}

fn normalize_subscription_for_sync(mut s: SubscriptionAccount) -> SubscriptionAccount {
    s.windows.clear();
    s.balance_text.clear();
    s.metrics.clear();
    s.quota_snapshot = None;
    s.last_quota_refresh_text.clear();
    s
}

fn normalize_skill_row_for_sync(mut row: Value) -> Value {
    if let Some(obj) = row.as_object_mut() {
        obj.insert("updateAvailable".to_string(), json!(false));
    }
    row
}

pub fn compute_payload_content_sha256(payload: &CloudSyncPayload) -> String {
    let normalized_plans: Vec<AgentConfigPlan> = payload
        .agent_plans
        .iter()
        .cloned()
        .map(normalize_agent_plan_for_sync)
        .collect();
    let canonical = json!({
        "formatVersion": payload.format_version,
        "subscriptions": payload.subscriptions,
        "agentPlans": normalized_plans,
        "mcpServers": payload.mcp_servers,
        "skills": payload.skills,
        "settings": payload.settings,
        "skillsArchiveGzipBase64": payload.skills_archive_gzip_base64,
        "providerPlugins": payload.provider_plugins,
    });
    let bytes = serde_json::to_vec(&canonical).unwrap_or_default();
    let mut h = Sha256::new();
    h.update(&bytes);
    h.finalize().iter().map(|b| format!("{:02x}", b)).collect()
}

pub fn export_local_payload(
    app: &AppState,
    device_id: &str,
) -> Result<(CloudSyncPayload, String), String> {
    export_local_payload_with_dirs(
        app,
        device_id,
        &crate::paths::central_skills_dir(),
        &crate::paths::providers_plugin_dir(),
    )
}

pub(crate) fn export_local_payload_with_dirs(
    app: &AppState,
    device_id: &str,
    central_skills_dir: &Path,
    provider_plugins_dir: &Path,
) -> Result<(CloudSyncPayload, String), String> {
    let (subs_raw, plans_raw, mut mcp_servers, mut skills_raw, all_settings) = {
        let db = app.db.lock().map_err(|_| "内部数据库锁异常".to_string())?;
        let subs = db
            .load_subscriptions()
            .map_err(|e| format!("导出订阅账号失败: {}", e))?;
        let plans = db
            .load_agent_plans()
            .map_err(|e| format!("导出 Agent 方案失败: {}", e))?;
        let mcps = db
            .load_mcp_servers()
            .map_err(|e| format!("导出 MCP 配置失败: {}", e))?;
        let skills = db
            .load_skills()
            .map_err(|e| format!("导出 Skills 注册表失败: {}", e))?;
        let settings = db
            .load_all_settings()
            .map_err(|e| format!("导出应用设置失败: {}", e))?;
        (subs, plans, mcps, skills, settings)
    };

    // A subscription whose stored key could not be decrypted must not be exported:
    // uploading an empty key would overwrite the real secret in the cloud backup.
    if let Some(bad) = subs_raw.iter().find(|s| s.key_unavailable) {
        return Err(format!(
            "订阅「{}」的 API Key 无法解密，已中止同步以保护云端密钥；请检查本地主密钥后重试",
            bad.name
        ));
    }

    let subscriptions: Vec<SubscriptionAccount> = subs_raw
        .into_iter()
        .map(normalize_subscription_for_sync)
        .collect();
    let mut plans: Vec<AgentConfigPlan> = plans_raw
        .into_iter()
        .map(normalize_agent_plan_for_sync)
        .collect();
    plans.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
    mcp_servers.sort_by(|a, b| {
        a["id"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["id"].as_str().unwrap_or_default())
    });
    let mut skills: Vec<Value> = skills_raw
        .drain(..)
        .map(normalize_skill_row_for_sync)
        .collect();
    skills.sort_by(|a, b| {
        a["id"]
            .as_str()
            .unwrap_or_default()
            .cmp(b["id"].as_str().unwrap_or_default())
    });

    let mut settings = BTreeMap::new();
    for &key in SYNCED_SETTING_KEYS {
        if let Some(val) = all_settings.get(key) {
            settings.insert(key.to_string(), val.clone());
        }
    }

    let skills_archive_gzip_base64 = skills_archive::pack_central_skills(central_skills_dir)?;
    let provider_plugins = pack_provider_plugins(provider_plugins_dir)?;

    let payload = CloudSyncPayload {
        format_version: 1,
        exported_at_ms: chrono::Utc::now().timestamp_millis(),
        device_id: device_id.to_string(),
        subscriptions,
        agent_plans: plans,
        mcp_servers,
        skills,
        settings,
        skills_archive_gzip_base64,
        provider_plugins,
    };
    let content_sha = compute_payload_content_sha256(&payload);
    Ok((payload, content_sha))
}
