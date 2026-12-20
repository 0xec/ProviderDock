//! Custom environment-variable policy shared by agent ENV editing, config
//! renderers, and cloud-sync restore.
//!
//! Agent configs (`~/.claude/settings.json`, Qwen `settings.json`) inject
//! these variables into the agent process, so every write path must enforce the
//! same key syntax and blocklist, regardless of where the values came from.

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

/// Keys that would let an ENV entry load code or redirect process loading into
/// the agent without an explicit user action.
pub(crate) fn is_forbidden_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    upper.starts_with("DYLD_")
        || matches!(
            upper.as_str(),
            "LD_PRELOAD"
                | "LD_LIBRARY_PATH"
                | "LD_AUDIT"
                | "LD_CONFIG"
                | "GCONV_PATH"
                | "NODE_OPTIONS"
                | "BUN_OPTIONS"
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
        )
}

/// True when `key` is a syntactically valid, non-forbidden ENV name.
pub(crate) fn is_allowed_env_key(key: &str) -> bool {
    let trimmed = key.trim();
    is_valid_env_key(trimmed) && !is_forbidden_env_key(trimmed)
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
