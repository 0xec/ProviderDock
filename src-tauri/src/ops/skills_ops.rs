//! Skill inventory operations: DB-backed registry rows plus the central
//! skills directory (`crate::skills`) for install/update/scan flows.

use crate::skills;
use crate::state::AppState;
use serde_json::{json, Value};

fn skills_list(app: &AppState) -> Vec<Value> {
    let mut list = app
        .db
        .lock()
        .ok()
        .and_then(|db| db.load_skills().ok())
        .unwrap_or_default();
    for item in &mut list {
        if let Some(id) = item
            .get("id")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
        {
            let ver = skills::skill_version(&id);
            if !ver.is_empty() {
                item["version"] = json!(ver);
            }
        }
    }
    list
}

pub fn skills_model(app: &AppState) -> Vec<Value> {
    skills_list(app)
}

pub fn skill_agents_model() -> Vec<Value> {
    skills::skill_agents()
}

pub fn scan_skills(app: &AppState) -> String {
    let existing = skills_list(app);
    let scan = skills::scan_and_migrate(&existing);
    let mut seen = std::collections::HashSet::new();
    for v in &scan.skills {
        if let Ok(db) = app.db.lock() {
            let _ = db.save_skill(v);
        }
        if let Some(id) = v.get("id").and_then(|x| x.as_str()) {
            seen.insert(id.to_string());
        }
    }
    for old in &existing {
        let id = old.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if !seen.contains(id) {
            if let Ok(db) = app.db.lock() {
                let _ = db.delete_skill(id);
            }
        }
    }
    if scan.migrated > 0 || seen.len() != existing.len() {
        app.notify_sync_dirty();
    }
    format!(
        "✓ 扫描完成：共 {} 个 Skill（本次迁移并链接 {} 个）",
        scan.discovered, scan.migrated
    )
}

pub fn toggle_skill_target(app: &AppState, skill_id: &str, agent_id: &str) -> String {
    let mut list = skills_list(app);
    for map in list.iter_mut() {
        if map.get("id").and_then(|v| v.as_str()) != Some(skill_id) {
            continue;
        }
        let mut targets = map.get("targets").cloned().unwrap_or(json!({}));
        if !targets.is_object() {
            targets = json!({});
        }
        let next = !targets
            .get(agent_id)
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if let Err(e) = skills::set_enabled_for_agent(skill_id, agent_id, next) {
            return format!("⚠ {}", e);
        }
        targets[agent_id] = json!(next);
        map["targets"] = targets;
        if let Ok(db) = app.db.lock() {
            let _ = db.save_skill(map);
        }
        app.notify_sync_dirty();
        let name = map
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        return if next {
            format!("✓ 已为该 Agent 链接 Skill「{}」", name)
        } else {
            format!("已取消该 Agent 的 Skill「{}」链接", name)
        };
    }
    String::new()
}

pub fn delete_skill(app: &AppState, skill_id: &str) -> String {
    let valid_id = match skills::validate_skill_id(skill_id) {
        Ok(id) => id,
        Err(e) => return format!("⚠ {}", e),
    };
    let list = skills_list(app);
    let Some(found) = list
        .iter()
        .find(|m| m.get("id").and_then(|v| v.as_str()) == Some(valid_id))
    else {
        return format!("⚠ 未找到 Skill「{}」", valid_id);
    };
    let name = found
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(valid_id)
        .to_string();
    if let Err(e) = skills::delete_skill_files(valid_id) {
        return format!("⚠ {}", e);
    }
    if let Ok(db) = app.db.lock() {
        if let Err(e) = db.delete_skill(valid_id) {
            crate::logger::warn("providerdock.db", &format!("删除 Skill 记录失败: {}", e));
        }
    }
    app.notify_sync_dirty();
    format!("已删除 Skill「{}」", name)
}

pub async fn search_skills(query: &str) -> Result<Vec<Value>, String> {
    skills::search_skills_sh(query).await
}

pub fn install_skills(app: &AppState, items: &[Value]) -> String {
    let (installed, errors) = skills::install_skills(items);
    let _ = scan_skills(app);
    if installed > 0 {
        app.notify_sync_dirty();
    }
    if let Some(first) = errors.first() {
        format!("⚠ 已安装 {} 个，失败: {}", installed, first)
    } else {
        format!("✓ 已安装 {} 个 Skill 至 ~/.providerdock/skills", installed)
    }
}

pub fn check_skill_updates(app: &AppState) -> String {
    let list = skills_list(app);
    if list.is_empty() {
        return "暂无本地 Skill，请先扫描或从 skills.sh 安装".into();
    }
    let (updatable, err) = skills::check_updates(&list);
    let set: std::collections::HashSet<String> = updatable.iter().cloned().collect();
    for map in &list {
        let id = map.get("id").and_then(|v| v.as_str()).unwrap_or("");
        let mut next = map.clone();
        next["updateAvailable"] = json!(set.contains(id));
        if let Ok(db) = app.db.lock() {
            let _ = db.save_skill(&next);
        }
    }
    if !err.is_empty() && updatable.is_empty() {
        format!("⚠ 检查更新失败: {}", err)
    } else if updatable.is_empty() {
        "✓ 所有 Git Skill 均为最新版本".into()
    } else {
        format!("发现 {} 个 Skill 有可用更新", updatable.len())
    }
}

pub fn update_skills(app: &AppState, ids: &[String]) -> String {
    if ids.is_empty() {
        return "当前没有待更新的 Skill".into();
    }
    let (updated, errors) = skills::update_skills(ids);
    let _ = scan_skills(app);
    let failed_ids: std::collections::HashSet<&str> =
        errors.iter().filter_map(|e| e.split(':').next()).collect();
    let updated_set: std::collections::HashSet<&str> = ids
        .iter()
        .map(String::as_str)
        .filter(|id| !failed_ids.contains(*id))
        .collect();
    if !updated_set.is_empty() {
        let list = skills_list(app);
        for mut map in list {
            let id = map.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if updated_set.contains(id) {
                map["updateAvailable"] = json!(false);
                if let Ok(db) = app.db.lock() {
                    let _ = db.save_skill(&map);
                }
            }
        }
    }
    if updated > 0 {
        app.notify_sync_dirty();
    }
    if let Some(first) = errors.first() {
        format!("⚠ 已更新 {} 个，失败: {}", updated, first)
    } else {
        format!("✓ 已更新 {} 个 Skill", updated)
    }
}