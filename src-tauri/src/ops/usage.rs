//! Usage-log and analytics operations over the persisted usage logs.

use crate::analytics::compute_analytics;
use crate::state::AppState;
use serde_json::{json, Value};

pub fn logs(app: &AppState, limit: i64) -> Vec<Value> {
    app.db
        .lock()
        .ok()
        .and_then(|db| db.load_usage_logs(limit).ok())
        .unwrap_or_default()
}

pub fn logs_page(
    app: &AppState,
    agent_filter: &str,
    range: &str,
    page: i64,
    page_size: i64,
) -> Value {
    let today = chrono::Local::now();
    let today_str = today.format("%Y-%m-%d").to_string();
    let cutoff_str: Option<String> = match range {
        "today" => Some(today_str.clone()),
        "all" => None,
        other => {
            let d = other.parse::<i64>().unwrap_or(30).max(1);
            Some(
                (today - chrono::Duration::days(d - 1))
                    .format("%Y-%m-%d")
                    .to_string(),
            )
        }
    };

    let mut agent_names: Vec<String> = vec![];
    if !agent_filter.is_empty() && agent_filter != "all" && agent_filter != "全部" {
        let low = agent_filter.to_lowercase();
        agent_names.push(agent_filter.to_string());
        if let Some(desc) = crate::agents::agent_by_id(&low) {
            agent_names.push(desc.id.to_string());
            agent_names.push(desc.display_name.to_string());
        } else if let Some(desc) = crate::agents::builtin_agents()
            .into_iter()
            .find(|a| a.display_name.eq_ignore_ascii_case(agent_filter))
        {
            agent_names.push(desc.id.to_string());
            agent_names.push(desc.display_name.to_string());
        }
    }

    let safe_size = page_size.clamp(1, 200);
    let safe_page = page.max(1);
    let offset = (safe_page - 1).saturating_mul(safe_size);

    let (items, total) = app
        .db
        .lock()
        .ok()
        .and_then(|db| {
            db.load_usage_logs_page(
                &agent_names,
                cutoff_str.as_deref(),
                &today_str,
                safe_size,
                offset,
            )
            .ok()
        })
        .unwrap_or_default();

    json!({
        "items": items,
        "total": total,
    })
}

pub fn analytics(app: &AppState, agent_filter: &str, metric_idx: i32, range: &str) -> Value {
    let all = logs(app, 100000);
    compute_analytics(&all, agent_filter, metric_idx, range)
}

pub fn clear_logs(app: &AppState) -> String {
    match app.db.lock().map(|db| db.clear_usage_logs()) {
        Ok(Ok(_)) => {
            app.emit_usage_updated(Value::Null);
            "✓ 已清空统计与请求日志".into()
        }
        _ => "清空统计失败，请检查日志".into(),
    }
}