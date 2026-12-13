//! skills.sh search API client.

use serde_json::{json, Value};

pub async fn search_skills_sh(query: &str) -> Result<Vec<Value>, String> {
    let client = reqwest::Client::new();
    let resp = client
        .get("https://skills.sh/api/search")
        .query(&[("q", query.trim()), ("limit", "25")])
        .header("User-Agent", "providerdock/0.1")
        .timeout(std::time::Duration::from_secs(12))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let root: Value = serde_json::from_str(&text).map_err(|_| "返回不是有效 JSON".to_string())?;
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
