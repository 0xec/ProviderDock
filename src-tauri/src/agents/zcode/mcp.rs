//! ZCode 的 MCP 要写两份文件。
//!
//! `~/.zcode/cli/config.json` 是桌面端和上游 CLI 读的那份。
//! `~/.zcode/cli/setting.json` 是 zcode-app-cli 3.18 读的那份，它不会和桌面端持续同步。
//! 扫描时同名 server 以 `config.json` 为准，避免界面出现两条。

use crate::agents::config_io::{merge_json_mcp_and_write_preserving, read_json_mcp, JsonMcpFormat};
use serde_json::Value;
use std::collections::HashSet;

const CONFIG: &str = "~/.zcode/cli/config.json";
const SETTING: &str = "~/.zcode/cli/setting.json";

pub(crate) fn sync(servers: &[Value]) -> Result<(), String> {
    merge_json_mcp_and_write_preserving(
        "zcode_mcp_config",
        CONFIG,
        "mcp.servers",
        servers,
        JsonMcpFormat::Zcode,
        None,
    )?;
    merge_json_mcp_and_write_preserving(
        "zcode_mcp_setting",
        SETTING,
        "mcp.servers",
        servers,
        JsonMcpFormat::Zcode,
        None,
    )?;
    Ok(())
}

pub(crate) fn scan() -> Vec<Value> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    // 同名时保留 config.json 里的那条。
    for item in read_json_mcp(CONFIG, "mcp.servers")
        .into_iter()
        .chain(read_json_mcp(SETTING, "mcp.servers"))
    {
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if seen.insert(name) {
            out.push(item);
        }
    }
    out
}
