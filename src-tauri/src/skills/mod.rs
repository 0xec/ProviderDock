//! Skill registry domain: metadata, local scan/migration, installs and updates.

mod fs_ops;
mod git;
mod install;
mod meta;
mod registry;
mod remote;

#[cfg(all(test, windows))]
mod tests;

pub use install::{check_updates, install_skills, update_skills};
pub use meta::{skill_version, validate_skill_id};
pub use registry::{delete_skill_files, scan_and_migrate, set_enabled_for_agent, skill_agents};
pub use remote::search_skills_sh;

pub struct ScanResult {
    pub skills: Vec<serde_json::Value>,
    pub migrated: i32,
    pub discovered: i32,
}
