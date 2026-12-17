mod credentials;
mod mcp;
mod models;
mod patch;
mod profiles;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use self::credentials::{
    restore_credentials_backup, strip_providerdock_credentials, update_credentials_yaml,
    write_atomic_owner_only, BACKUP_KEY_CREDS,
};
#[cfg(test)]
use self::credentials::GATEWAY_API_KEY_ENV;
use self::mcp::{build_mcp_block_yaml, scan_mcp_in, sync_mcp_at};
use self::models::build_models_plan;
use self::patch::{
    ensure_backup_named, restore_backup_plain, strip_managed_block, upsert_managed_block,
    write_patch_text, BACKUP_KEY_PATCH, MCP_END, MCP_START, MODELS_END, MODELS_START,
};
use self::profiles::{
    restore_profiles_at, strip_managed_default_model_in_profile,
    sync_existing_profiles_default_model, BACKUP_KEY_PROFILES,
};
use crate::agents::config_io::{clear_agent_backups_in, remove_file_if_exists};
use crate::agents::{
    application_exists, command_exists, config_dir_exists, Agent, AgentDescriptor, PlanCtx,
    ThinkingForwardMode,
};
use crate::model::WireProtocol;
use crate::paths::{backups_dir, expand_home};
use serde_json::Value;

pub struct DshAgent;

const DSH_HOME_ENV_VAR: &str = "DSH_HOME";

fn env_non_empty(key: &str) -> Option<String> {
    env::var_os(key).and_then(|v| {
        let s = v.to_string_lossy();
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn expand_dsh_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("file://") {
        let local = if cfg!(windows) {
            rest.strip_prefix('/').unwrap_or(rest).to_string()
        } else {
            rest.to_string()
        };
        return PathBuf::from(local);
    }
    expand_home(trimmed)
}

fn dsh_home_override() -> Option<PathBuf> {
    env_non_empty(DSH_HOME_ENV_VAR).map(|raw| expand_dsh_path(&raw))
}

pub(crate) fn dsh_home_dir() -> PathBuf {
    dsh_home_override().unwrap_or_else(|| expand_home("~/.dsh"))
}

pub(crate) fn setup_dsh_at(
    ctx: &PlanCtx<'_>,
    home: &Path,
    backup_root: &Path,
) -> Result<String, String> {
    let built = build_models_plan(ctx);
    let creds_path = home.join(".credentials.yaml");
    let has_managed_creds = !built.managed_creds.is_empty();
    let creds_exist = creds_path.is_file();

    if has_managed_creds || creds_exist {
        let existing_creds = if creds_exist {
            fs::read_to_string(&creds_path)
                .map_err(|e| format!("无法读取 {}：{}", creds_path.display(), e))?
        } else {
            String::new()
        };
        let next_creds = update_credentials_yaml(&existing_creds, &built.managed_creds)?;
        if creds_exist {
            ensure_backup_named(backup_root, BACKUP_KEY_CREDS, ".credentials.yaml", &creds_path);
        }
        match next_creds {
            Some(content) => write_atomic_owner_only(&creds_path, content.as_bytes())?,
            None => {
                if creds_exist {
                    remove_file_if_exists(&creds_path)?;
                }
            }
        }
    }

    let patch_path = home.join("cordis.patch.yml");
    let existing_patch = if patch_path.is_file() {
        fs::read_to_string(&patch_path)
            .map_err(|e| format!("无法读取 {}：{}", patch_path.display(), e))?
    } else {
        String::new()
    };
    ensure_backup_named(backup_root, BACKUP_KEY_PATCH, "cordis.patch.yml", &patch_path);
    let next_patch = upsert_managed_block(&existing_patch, MODELS_START, MODELS_END, &built.block_yaml);
    write_patch_text(&patch_path, &next_patch)?;

    if let Some((def_provider, def_model)) = built.default_pair {
        sync_existing_profiles_default_model(home, backup_root, &def_provider, &def_model)?;
    }

    Ok(format!("已写入 {}", patch_path.display()))
}

pub(crate) fn restore_dsh_at(home: &Path, backup_root: &Path) -> Result<(), String> {
    restore_profiles_at(home, backup_root)?;

    let creds_path = home.join(".credentials.yaml");
    if !restore_credentials_backup(backup_root, &creds_path)? {
        strip_providerdock_credentials(&creds_path)?;
    }

    let patch_path = home.join("cordis.patch.yml");
    if !restore_backup_plain(backup_root, BACKUP_KEY_PATCH, "cordis.patch.yml", &patch_path)?
        && patch_path.is_file()
    {
        let existing = fs::read_to_string(&patch_path)
            .map_err(|e| format!("无法读取 {}：{}", patch_path.display(), e))?;
        let cleaned = strip_managed_block(&existing, MODELS_START, MODELS_END);
        write_patch_text(&patch_path, &cleaned)?;
    }

    Ok(())
}

pub(crate) fn reset_dsh_in(home: &Path, backup_root: &Path) -> Result<String, String> {
    let patch_path = home.join("cordis.patch.yml");
    if patch_path.is_file() {
        write_patch_text(&patch_path, "")?;
    }

    let creds_path = home.join(".credentials.yaml");
    if creds_path.is_file() {
        strip_providerdock_credentials(&creds_path)?;
    }

    let profiles_dir = home.join("profiles");
    if profiles_dir.is_dir() {
        if let Ok(rd) = fs::read_dir(&profiles_dir) {
            for entry in rd.flatten() {
                let p = entry.path();
                if p.is_dir() {
                    strip_managed_default_model_in_profile(&p.join("cordis.patch.yml"))?;
                }
            }
        }
    }

    clear_agent_backups_in(
        backup_root,
        &[BACKUP_KEY_PATCH, BACKUP_KEY_CREDS, BACKUP_KEY_PROFILES],
    );
    Ok("已重置 DeepSeek Harness 为官方默认配置".into())
}

impl Agent for DshAgent {
    fn id(&self) -> &str {
        "dsh"
    }

    fn icon_file(&self) -> &str {
        "deepseek-color.svg"
    }

    fn is_installed(&self) -> bool {
        command_exists("dsh")
            || application_exists(&["DeepSeek Harness"])
            || dsh_home_dir().is_dir()
            || config_dir_exists("~/.dsh")
    }

    fn descriptor(&self) -> AgentDescriptor {
        let (primary_config_path, skills_dir) = match dsh_home_override() {
            Some(dir) => (
                dir.join("cordis.patch.yml").to_string_lossy().into_owned(),
                dir.join("skills").to_string_lossy().into_owned(),
            ),
            None => ("~/.dsh/cordis.patch.yml".into(), "~/.dsh/skills".into()),
        };
        AgentDescriptor {
            id: "dsh".into(),
            display_name: "DeepSeek Harness".into(),
            icon_glyph: "◈".into(),
            supports_multi_provider: true,
            primary_config_path,
            skills_dir,
        }
    }

    // ---- Thinking tiers ----

    fn thinking_tiers(&self) -> Vec<crate::agents::HarnessThinkingTier> {
        crate::agents::canonical_thinking_tiers()
    }

    fn thinking_forward_mode(&self) -> ThinkingForwardMode {
        ThinkingForwardMode::CanonicalPassthrough
    }

    fn default_ingress_protocol(&self) -> WireProtocol {
        WireProtocol::OpenAiChat
    }

    fn preview_config(&self, ctx: &PlanCtx<'_>) -> String {
        let patch_path = dsh_home_dir().join("cordis.patch.yml");
        let existing = if patch_path.is_file() {
            fs::read_to_string(&patch_path).unwrap_or_default()
        } else {
            String::new()
        };
        let built = build_models_plan(ctx);
        upsert_managed_block(&existing, MODELS_START, MODELS_END, &built.block_yaml)
    }

    fn preview_config_with_mcp(&self, ctx: &PlanCtx<'_>, mcp_servers: &[Value]) -> String {
        let base = self.preview_config(ctx);
        if mcp_servers.is_empty() {
            return base;
        }
        let mcp_block = build_mcp_block_yaml(mcp_servers);
        upsert_managed_block(&base, MCP_START, MCP_END, &mcp_block)
    }

    fn setup(&self, ctx: &PlanCtx<'_>) -> Result<String, String> {
        setup_dsh_at(ctx, &dsh_home_dir(), &backups_dir())
    }

    fn restore(&self) -> Result<(), String> {
        restore_dsh_at(&dsh_home_dir(), &backups_dir())
    }

    fn sync_mcp(&self, servers: &[Value]) -> Result<(), String> {
        sync_mcp_at(servers, &dsh_home_dir(), &backups_dir())
    }

    fn scan_mcp(&self) -> Vec<Value> {
        scan_mcp_in(&dsh_home_dir())
    }

    fn reset_to_factory_default(&self) -> Result<String, String> {
        reset_dsh_in(&dsh_home_dir(), &backups_dir())
    }
}

#[cfg(test)]
mod tests;
