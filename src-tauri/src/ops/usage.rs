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

pub fn date_range_bounds(range: &str) -> (String, Option<String>) {
    let today = chrono::Local::now().date_naive();
    let today_str = today.format("%Y-%m-%d").to_string();
    let days: Option<u64> = match range {
        "today" => Some(1),
        "all" => None,
        other => Some(other.parse::<u64>().unwrap_or(30).clamp(1, 3650)),
    };
    let cutoff_str = days.map(|d| {
        today
            .checked_sub_days(chrono::Days::new(d.saturating_sub(1)))
            .unwrap_or(today)
            .format("%Y-%m-%d")
            .to_string()
    });
    (today_str, cutoff_str)
}

pub fn logs_page(
    app: &AppState,
    agent_filter: &str,
    range: &str,
    source_filter: &str,
    page: i64,
    page_size: i64,
) -> Value {
    let (today_str, cutoff_str) = date_range_bounds(range);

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
                source_filter,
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

pub fn analytics(
    app: &AppState,
    agent_filter: &str,
    metric_idx: i32,
    range: &str,
    source_filter: &str,
) -> Value {
    let (today_str, cutoff_str) = date_range_bounds(range);
    let rows = app
        .db
        .lock()
        .ok()
        .and_then(|db| {
            db.load_usage_logs_filtered(cutoff_str.as_deref(), &today_str, source_filter, 100_000)
                .ok()
        })
        .unwrap_or_default();
    compute_analytics(&rows, agent_filter, metric_idx, range)
}

pub fn sync_local(app: &AppState, reset_cursors: bool) -> Value {
    let report = crate::usage_import::run_all(app, reset_cursors);
    serde_json::to_value(report).unwrap_or_else(|_| json!({}))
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