//! Tauri command adapters, grouped by domain.
//!
//! Each command is a thin adapter: argument marshalling plus one call into
//! the service/domain layers (`ops::*`, `state::*`, `window::*`). All business
//! logic lives behind those seams; nothing here touches the database or the
//! filesystem directly.

pub(crate) mod agents;
pub(crate) mod app;
pub(crate) mod cloud_sync;
pub(crate) mod mcp;
pub(crate) mod quota;
pub(crate) mod settings;
pub(crate) mod skills;
pub(crate) mod subscriptions;
pub(crate) mod usage;
pub(crate) mod window;

pub(crate) type App = crate::state::AppState;
