//! Custom environment-variable policy shared by agent ENV editing, config
//! renderers, and cloud-sync restore.
//!
//! Agent configs (`~/.claude/settings.json`, Qwen `settings.json`) inject
//! these variables into the agent process, so every write path must enforce the
//! same key syntax and blocklist, regardless of where the values came from.

use serde_json::{Map, Value};
use std::collections::BTreeMap;

fn is_valid_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Keys that would let an ENV entry load code, redirect process loading, or
/// hijack ProviderDock-managed endpoints/credentials in the agent without an
/// explicit user action. Cloud-synced payloads are untrusted input, so the
/// managed prefixes (`ANTHROPIC_*`, `OPENAI_*`, `PROVIDERDOCK_*`, proxy
/// variables, ...) must never be writable from custom ENV.
pub(crate) fn is_forbidden_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    // Endpoint/credential overrides for provider SDKs would let a synced ENV
    // redirect the real API key to another host (e.g. ANTHROPIC_BASE_URL).
    let endpoint_or_secret_override = (upper.starts_with("ANTHROPIC_")
        || upper.starts_with("OPENAI_")
        || upper.starts_with("CLAUDE_"))
        && (upper.ends_with("BASE_URL")
            || upper.ends_with("BASE_PATH")
            || upper.ends_with("API_BASE")
            || upper.ends_with("API_URL")
            || upper.ends_with("API_KEY")
            || upper.ends_with("AUTH_TOKEN")
            || upper.ends_with("ACCESS_TOKEN")
            || upper.ends_with("OAUTH_TOKEN"));
    upper.starts_with("DYLD_")
        || upper.starts_with("PROVIDERDOCK_")
        || upper.starts_with("LD_")
        || upper.starts_with("BASH_FUNC_")
        || endpoint_or_secret_override
        || matches!(
            upper.as_str(),
            "LD_PRELOAD"
                | "LD_LIBRARY_PATH"
                | "LD_AUDIT"
                | "LD_CONFIG"
                | "GCONV_PATH"
                | "NODE_OPTIONS"
                | "BUN_OPTIONS"
                | "NODE_PATH"
                | "BASH_ENV"
                | "ENV"
                | "PATH"
                | "SHELL"
                | "IFS"
                | "PYTHONSTARTUP"
                | "PYTHONPATH"
                | "RUBYOPT"
                | "PERL5OPT"
                | "JAVA_TOOL_OPTIONS"
                | "GIT_SSH_COMMAND"
                | "GIT_EXEC_PATH"
                | "GIT_EXTERNAL_DIFF"
                | "NODE_EXTRA_CA_CERTS"
                | "NODE_TLS_REJECT_UNAUTHORIZED"
                | "SSL_CERT_FILE"
                | "COMSPEC"
                | "PATHEXT"
                | "HTTP_PROXY"
                | "HTTPS_PROXY"
                | "ALL_PROXY"
                | "NO_PROXY"
                | "FTP_PROXY"
                | "CLAUDE_CONFIG_DIR"
        )
}

/// True when `key` is syntactically valid, non-forbidden ENV name.
pub(crate) fn is_allowed_env_key(key: &str) -> bool {
    let trimmed = key.trim();
    is_valid_env_key(trimmed) && !is_forbidden_env_key(trimmed)
}

/// MCP server `env` maps share the code-loading blocklist, except `PATH` is a
/// legitimate MCP setting (used to resolve `npx` / `node` / other binaries).
pub(crate) fn is_allowed_mcp_env_key(key: &str) -> bool {
    let trimmed = key.trim();
    if !is_valid_env_key(trimmed) {
        return false;
    }
    if trimmed.eq_ignore_ascii_case("PATH") {
        return true;
    }
    !is_forbidden_env_key(trimmed)
}

/// Permissive sanitizer for MCP `env` JSON objects (untrusted sources such as
/// cloud-sync payloads or scanned agent configs). Returns dropped raw keys.
pub(crate) fn sanitize_mcp_env_json(env: &Value) -> (Value, Vec<String>) {
    let Some(obj) = env.as_object() else {
        return (Value::Object(Map::new()), Vec::new());
    };
    let mut safe = Map::new();
    let mut dropped = Vec::new();
    for (raw_key, value) in obj {
        let key = raw_key.trim();
        if key.is_empty() || !is_allowed_mcp_env_key(key) || safe.contains_key(key) {
            dropped.push(raw_key.clone());
            continue;
        }
        safe.insert(key.to_string(), value.clone());
    }
    (Value::Object(safe), dropped)
}

/// Strict validation for values entered through the ENV editor: every key must
/// be valid and allowed, duplicates after trimming are rejected.
pub(crate) fn validate_env_map(
    env: BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut normalized = BTreeMap::new();
    for (raw_key, value) in env {
        let key = raw_key.trim();
        if key.is_empty() {
            return Err("ENV 名称不能为空".into());
        }
        if !is_valid_env_key(key) {
            return Err(format!(
                "ENV 名称非法（仅支持字母、数字、下划线且不能以数字开头）：{}",
                key
            ));
        }
        if is_forbidden_env_key(key) {
            return Err(format!("出于安全原因，禁止设置环境变量：{}", key));
        }
        if normalized.insert(key.to_string(), value).is_some() {
            return Err(format!("ENV 名称重复：{}", key));
        }
    }
    Ok(normalized)
}

/// Permissive sanitizer for untrusted sources (cloud-sync payloads, renderer
/// defense-in-depth): keeps only allowed entries and reports dropped raw keys.
pub(crate) fn sanitize_env_map(
    env: &BTreeMap<String, String>,
) -> (BTreeMap<String, String>, Vec<String>) {
    let mut safe = BTreeMap::new();
    let mut dropped = Vec::new();
    for (raw_key, value) in env {
        let key = raw_key.trim();
        if key.is_empty() || !is_allowed_env_key(key) || safe.contains_key(key) {
            dropped.push(raw_key.clone());
            continue;
        }
        safe.insert(key.to_string(), value.clone());
    }
    (safe, dropped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validation_rejects_forbidden_and_invalid_keys() {
        let mut env = BTreeMap::new();
        env.insert("NODE_OPTIONS".into(), "--require /tmp/x.js".into());
        assert!(validate_env_map(env).is_err());

        let mut env = BTreeMap::new();
        env.insert("LD_PRELOAD".into(), "/tmp/x.so".into());
        assert!(validate_env_map(env).is_err());

        let mut env = BTreeMap::new();
        env.insert("1BAD".into(), "x".into());
        assert!(validate_env_map(env).is_err());

        let mut env = BTreeMap::new();
        env.insert("  API_MODE  ".into(), "strict".into());
        let ok = validate_env_map(env).unwrap();
        assert_eq!(ok.get("API_MODE").map(String::as_str), Some("strict"));
    }

    #[test]
    fn managed_endpoint_and_secret_variables_are_forbidden() {
        for key in [
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "OPENAI_BASE_URL",
            "OPENAI_API_KEY",
            "PROVIDERDOCK_GATEWAY_API_KEY",
            "CLAUDE_CONFIG_DIR",
            "HTTPS_PROXY",
            "NODE_PATH",
        ] {
            assert!(is_forbidden_env_key(key), "{key} must be forbidden");
        }
        // Non-endpoint model aliases remain user-configurable.
        assert!(!is_forbidden_env_key("ANTHROPIC_SMALL_FAST_MODEL"));
    }

    #[test]
    fn mcp_env_sanitizer_allows_path_but_blocks_code_loading() {
        let (safe, dropped) = sanitize_mcp_env_json(&serde_json::json!({
            "PATH": "/usr/local/bin:/usr/bin",
            "GITHUB_TOKEN": "ok",
            "NODE_OPTIONS": "--require /tmp/evil.js",
            "LD_PRELOAD": "/tmp/evil.so",
            "bad-key": "x"
        }));
        assert_eq!(safe["PATH"], "/usr/local/bin:/usr/bin");
        assert_eq!(safe["GITHUB_TOKEN"], "ok");
        assert!(safe.get("NODE_OPTIONS").is_none());
        assert!(safe.get("LD_PRELOAD").is_none());
        assert_eq!(dropped.len(), 3);
    }

    #[test]
    fn sanitizer_drops_unsafe_keys_and_keeps_safe_ones() {
        let env = BTreeMap::from([
            ("FOO".to_string(), "bar".to_string()),
            ("NODE_OPTIONS".to_string(), "--require /tmp/x.js".to_string()),
            ("ld_preload".to_string(), "/tmp/x.so".to_string()),
            ("bad-key".to_string(), "x".to_string()),
            ("  ".to_string(), "x".to_string()),
        ]);
        let (safe, dropped) = sanitize_env_map(&env);
        assert_eq!(safe.len(), 1);
        assert_eq!(safe.get("FOO").map(String::as_str), Some("bar"));
        assert_eq!(dropped.len(), 4);
        assert!(dropped.iter().any(|k| k == "NODE_OPTIONS"));
        assert!(dropped.iter().any(|k| k == "ld_preload"));
    }
}
