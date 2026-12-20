//! Business-operation service layer shared by the Tauri command surface.
//!
//! Split by domain: each submodule owns one persisted slice (agent plans,
//! subscriptions, MCP servers, skills, logs/analytics, settings/gateway).
//! Dependency direction is one-way: `commands -> ops -> state/agents/...`,
//! plus domain-internal helpers in `common` and cross-emit hooks in `hooks`.

pub mod agents_ops;
pub mod cloud_sync;
pub mod common;
pub mod hooks;
pub mod mcp;
pub mod mcp_bridge;
pub mod mcp_probe;
pub(crate) mod mcp_transport;
pub mod quota;
pub mod remote_models;
pub mod settings;
pub mod skills_ops;
pub mod subscriptions;
pub mod usage;

