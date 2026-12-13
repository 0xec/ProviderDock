//! Shared Agent config IO: file backups/atomic writes, JSONC parsing, model
//! capability normalization, transport parsing, and MCP merge/restore for
//! JSON and TOML configs.
//!
//! Every public helper is re-exported here; Agent modules keep using
//! `use crate::agents::config_io::*;`.

mod file;
mod mcp;
mod mcp_json;
mod mcp_toml;
mod modalities;
mod transport;

pub use file::*;
pub use mcp::*;
pub use mcp_json::*;
pub use mcp_toml::*;
pub use modalities::*;
pub use transport::*;
