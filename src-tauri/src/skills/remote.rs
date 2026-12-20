//! skills.sh search API client.

use serde_json::{json, Value};
use std::sync::OnceLock;
use std::time::Duration;

const MAX_SKILLS_SEARCH_BYTES: usize = 2 * 1024 * 1024;

fn shared_skills_client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(12))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap_or_else(|_| reqwest::Client::new())
    })
}

pub async fn search_skills_sh(query: &str) -> Result<Vec<Value>, String> {
    let mut resp = shared_skills_client()
        .get("https://skills.sh/api/search")
        .query(&[("q", query.trim()), ("limit", "25")])
        .header("User-Agent", "providerdock/0.1")
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?;
    let status = resp.status();
    if let Some(len) = resp.content_length() {
        if len > MAX_SKILLS_SEARCH_BYTES as u64 {
            return Err("搜索响应过大".into());
        }
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.without_url().to_string())? {
        if bytes.len().saturating_add(chunk.len()) > MAX_SKILLS_SEARCH_BYTES {
            return Err("搜索响应过大".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let root: Value = serde_json::from_slice(&bytes).map_err(|_| "返回不是有效 JSON".to_string())?;
    let mut out = vec![];
    if let Some(arr) = root.get("skills").and_then(|v| v.as_array()) {
        for o in arr {
            out.push(json!({
                "id": o.get("id").and_then(|v| v.as_str()).unwrap_or(""),
                "source": o.get("source").and_then(|v| v.as_str()).unwrap_or(""),
                "skillId": o.get("skillId").and_then(|v| v.as_str()).unwrap_or(""),
                "name": o.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                "installs": o.get("installs").and_then(|v| v.as_i64()).unwrap_or(0),
            }));
        }
    }
    Ok(out)
}
