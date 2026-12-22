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
    let mut save_errs = 0usize;
    for v in &scan.skills {
        let saved = match app.db.lock() {
            Ok(db) => db.save_skill(v).map_err(|e| e.to_string()),
            Err(_) => Err("数据库锁异常".to_string()),
        };
        if let Err(e) = saved {
            crate::logger::warn(
                "providerdock.db",
                &format!("保存扫描到的 Skill 失败: {}", e),
            );
            save_errs += 1;
        }
        if let Some(id) = v.get("id").and_then(|x| x.as_str()) {
            seen.insert(id.to_string());
        }
    }
    for old in &existing {
        let id = old.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if !seen.contains(id) {
            let removed = match app.db.lock() {
                Ok(db) => db.delete_skill(id).map_err(|e| e.to_string()),
                Err(_) => Err("数据库锁异常".to_string()),
            };
            if let Err(e) = removed {
                crate::logger::warn(
                    "providerdock.db",
                    &format!("清理失效 Skill 记录「{}」失败: {}", id, e),
                );
                save_errs += 1;
            }
        }
    }
    if scan.migrated > 0 || seen.len() != existing.len() {
        app.notify_sync_dirty();
    }
    let base = crate::i18n::app_tf(
        app,
        "skills.scanOk",
        &[
            ("discovered", &scan.discovered.to_string()),
            ("migrated", &scan.migrated.to_string()),
        ],
    );
    if save_errs > 0 {
        crate::i18n::app_tf(
            app,
            "skills.scanPartial",
            &[("base", &base), ("errors", &save_errs.to_string())],
        )
    } else {
        base
    }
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
        let saved = match app.db.lock() {
            Ok(db) => db.save_skill(map).map_err(|e| e.to_string()),
            Err(_) => Err("数据库锁异常".to_string()),
        };
        if let Err(e) = saved {
            // Revert the filesystem link so it stays consistent with the persisted record.
            if let Err(revert_err) = skills::set_enabled_for_agent(skill_id, agent_id, !next) {
                crate::logger::warn(
                    "providerdock.skills",
                    &format!("回滚 Skill「{}」链接失败: {}", skill_id, revert_err),
                );
            }
            return crate::i18n::app_tf(app, "skills.saveStateFailed", &[("error", &e)]);
        }
        app.notify_sync_dirty();
        let name = map
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        return if next {
            crate::i18n::app_tf(app, "skills.linked", &[("name", &name)])
        } else {
            crate::i18n::app_tf(app, "skills.unlinked", &[("name", &name)])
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
        return crate::i18n::app_tf(app, "skills.notFound", &[("id", valid_id)]);
    };
    let name = found
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or(valid_id)
        .to_string();
    if let Err(e) = skills::delete_skill_files(valid_id) {
        return format!("⚠ {}", e);
    }
    let removed = match app.db.lock() {
        Ok(db) => db.delete_skill(valid_id).map_err(|e| e.to_string()),
        Err(_) => Err(crate::i18n::app_t(app, "common.dbLockError")),
    };
    if let Err(e) = removed {
        crate::logger::warn("providerdock.db", &format!("删除 Skill 记录失败: {}", e));
        return crate::i18n::app_tf(
            app,
            "skills.deletedPartial",
            &[("name", &name), ("error", &e)],
        );
    }
    app.notify_sync_dirty();
    crate::i18n::app_tf(app, "skills.deletedOk", &[("name", &name)])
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
        crate::i18n::app_tf(
            app,
            "skills.installPartial",
            &[("count", &installed.to_string()), ("error", first)],
        )
    } else {
        crate::i18n::app_tf(app, "skills.installOk", &[("count", &installed.to_string())])
    }
}

pub fn check_skill_updates(app: &AppState) -> String {
    let list = skills_list(app);
    if list.is_empty() {
        return crate::i18n::app_t(app, "skills.noLocalSkills");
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
        crate::i18n::app_tf(app, "skills.checkFailed", &[("error", &err)])
    } else if updatable.is_empty() {
        crate::i18n::app_t(app, "skills.allUpToDate")
    } else {
        crate::i18n::app_tf(
            app,
            "skills.updatesFound",
            &[("count", &updatable.len().to_string())],
        )
    }
}

pub fn update_skills(app: &AppState, ids: &[String]) -> String {
    if ids.is_empty() {
        return crate::i18n::app_t(app, "skills.nothingToUpdate");
    }
    let (succeeded, failed) = skills::update_skills(ids);
    let _ = scan_skills(app);
    let updated_set: std::collections::HashSet<&str> =
        succeeded.iter().map(String::as_str).collect();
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
    if !succeeded.is_empty() {
        app.notify_sync_dirty();
    }
    if let Some((fid, ferr)) = failed.first() {
        crate::i18n::app_tf(
            app,
            "skills.updatePartial",
            &[
                ("count", &succeeded.len().to_string()),
                ("id", fid),
                ("error", ferr),
            ],
        )
    } else {
        crate::i18n::app_tf(
            app,
            "skills.updateOk",
            &[("count", &succeeded.len().to_string())],
        )
    }
}