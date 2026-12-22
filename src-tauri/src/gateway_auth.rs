//! Local gateway bearer-token persistence and constant-time comparison.
//!
//! Kept free of `gateway::*`, `agents`, and `state` so agent config renderers
//! can read the auth token without creating a circular dependency on the
//! gateway runtime.

use rand::RngCore;
use std::sync::Mutex;

static GATEWAY_TOKEN_CACHE: Mutex<Option<(String, bool)>> = Mutex::new(None);
static ACTIVE_GATEWAY_TOKEN: Mutex<Option<String>> = Mutex::new(None);

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Update the active user-configured gateway API key (`None` or blank means unset).
pub fn set_active_gateway_token(token: Option<String>) {
    let normalized = token
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    if let Ok(mut guard) = ACTIVE_GATEWAY_TOKEN.lock() {
        *guard = normalized;
    }
}

/// Load or atomically create `~/.providerdock/.gateway.token` (`0o600` on Unix).
/// Returns `(token, was_newly_created)`.
pub fn ensure_gateway_auth_token() -> (String, bool) {
    let Ok(mut guard) = GATEWAY_TOKEN_CACHE.lock() else {
        return (String::new(), false);
    };
    if let Some(ref cached) = *guard {
        if cached.0.len() >= 32 {
            return (cached.0.clone(), false);
        }
    }
    let dir = crate::paths::app_dir();
    let _ = crate::util::ensure_private_dir(&dir);
    let token_path = dir.join(".gateway.token");

    if let Ok(raw) = std::fs::read_to_string(&token_path) {
        let tok = raw.trim().to_string();
        if tok.len() >= 32 {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o600));
            }
            *guard = Some((tok.clone(), false));
            return (tok, false);
        }
    }

    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let generated = hex_encode(&bytes);

    // Write atomically so a crash/disk-full never leaves a 0-byte or truncated token file.
    let write_res = crate::util::write_atomic_private(&token_path, generated.as_bytes());
    let (token, created) = match write_res {
        Ok(()) => (generated, true),
        Err(_) => {
            // Best-effort re-read only if valid (>= 32 bytes); otherwise fail closed with generated token.
            let existing = std::fs::read_to_string(&token_path)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|t| t.len() >= 32);
            match existing {
                Some(tok) => (tok, false),
                None => (generated, true),
            }
        }
    };
    *guard = Some((token.clone(), created));
    (token, created)
}

/// Token embedded into generated agent configs for authenticating to the local gateway.
pub fn agent_gateway_token() -> String {
    #[cfg(test)]
    {
        "local-gateway-token".to_string()
    }
    #[cfg(not(test))]
    {
        if let Ok(guard) = ACTIVE_GATEWAY_TOKEN.lock() {
            if let Some(ref tok) = *guard {
                return tok.clone();
            }
        }
        ensure_gateway_auth_token().0
    }
}

/// Constant-time byte equality check for bearer token verification.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
