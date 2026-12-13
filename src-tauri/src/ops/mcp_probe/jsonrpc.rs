//! MCP JSON-RPC 2.0 `initialize` handshake payloads.

use serde_json::{json, Value};

pub(super) fn initialize_request_payload() -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": {
                "name": "ProviderDock",
                "version": env!("CARGO_PKG_VERSION")
            }
        }
    })
}

pub(super) type ServerIdentity = (Option<String>, Option<String>);
pub(super) type InitParseOutcome = Option<Result<ServerIdentity, String>>;

/// Inspect a JSON-RPC payload for the `id: 1` `initialize` response.
/// Returns `None` for notifications or unrelated IDs.
pub(super) fn parse_initialize_response(val: &Value) -> InitParseOutcome {
    let id = val.get("id")?;
    let id_matches = id.as_i64() == Some(1) || id.as_u64() == Some(1) || id.as_str() == Some("1");
    if !id_matches {
        return None;
    }

    if let Some(err) = val.get("error").filter(|e| !e.is_null()) {
        let msg = err
            .get("message")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("服务端返回 JSON-RPC 错误");
        let code = err.get("code").and_then(|v| v.as_i64());
        return Some(Err(match code {
            Some(c) => format!("握手失败 ({}): {}", c, msg),
            None => format!("握手失败: {}", msg),
        }));
    }

    if let Some(res) = val.get("result").and_then(|r| r.as_object()) {
        let info = res.get("serverInfo").and_then(|i| i.as_object());
        let name = info
            .and_then(|i| i.get("name"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let version = info
            .and_then(|i| i.get("version"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        return Some(Ok((name, version)));
    }

    None
}
