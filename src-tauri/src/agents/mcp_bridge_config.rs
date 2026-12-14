//! Shared configuration rendering, parsing, validation, and reverse-scanning
//! for ProviderDock's built-in `mcp-bridge` subcommand.

use crate::agents::config_io::extract_http_url;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

pub const BRIDGE_SUBCOMMAND: &str = "mcp-bridge";
pub const BRIDGE_VERSION_FLAG: &str = "--providerdock-bridge-version";
pub const CURRENT_BRIDGE_VERSION: u32 = 1;
pub const SUPPORTED_BRIDGE_VERSIONS: &[u32] = &[1];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeTransportMode {
    Auto,
    Http,
    Sse,
}

impl BridgeTransportMode {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "http" => Ok(Self::Http),
            "sse" => Ok(Self::Sse),
            other => Err(format!("不支持的桥接传输模式: {}", other)),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedBridgeEntry {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedBridgeArgs {
    pub version: u32,
    pub url: reqwest::Url,
    pub mode: BridgeTransportMode,
    pub header_envs: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct BridgeRuntimeConfig {
    pub url: reqwest::Url,
    pub mode: BridgeTransportMode,
    pub headers: HeaderMap,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BridgeScanResult {
    NotBridge,
    Supported {
        transport: String,
        headers: Map<String, Value>,
        version: u32,
    },
    UnsupportedOrInvalid(String),
}

/// Headers controlled by the bridge protocol layer that custom headers must not override.
pub fn is_reserved_bridge_header(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "content-type"
            | "accept"
            | "mcp-session-id"
            | "mcp-protocol-version"
    )
}

pub fn validate_remote_bridge_url(raw: &str) -> Result<reqwest::Url, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("远程 MCP URL 不能为空".into());
    }
    let url = reqwest::Url::parse(trimmed).map_err(|e| format!("远程 MCP URL 无效: {}", e))?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err("远程 MCP 仅支持 http:// 或 https:// 地址".into());
    }
    if url.host_str().map(str::is_empty).unwrap_or(true) {
        return Err("远程 MCP URL 缺少主机名".into());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("远程 MCP URL 不得内嵌用户名或密码".into());
    }
    Ok(url)
}

pub fn header_name_to_env_var(name: &str, used_upper: &mut HashSet<String>) -> String {
    let mut base = String::from("MCP_HEADER_");
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            base.push(ch.to_ascii_uppercase());
        } else {
            base.push('_');
        }
    }
    if used_upper.insert(base.clone()) {
        return base;
    }
    let mut suffix = 2usize;
    loop {
        let candidate = format!("{}_{}", base, suffix);
        if used_upper.insert(candidate.clone()) {
            return candidate;
        }
        suffix += 1;
    }
}

fn is_valid_env_var_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if first.is_ascii_digit() || !(first.is_ascii_alphanumeric() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub fn render_bridge_entry(
    bridge_exe: &Path,
    raw_transport: &str,
    headers_val: &Value,
) -> Result<RenderedBridgeEntry, String> {
    if !bridge_exe.is_absolute() {
        return Err("mcp-bridge 可执行文件路径必须为绝对路径".into());
    }
    let command = bridge_exe
        .to_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| "mcp-bridge 可执行文件路径包含无效 UTF-8 字符".to_string())?
        .to_string();

    let raw_url = extract_http_url(raw_transport);
    let url = validate_remote_bridge_url(&raw_url)?;
    let lower_t = raw_transport.trim().to_ascii_lowercase();
    let explicit_sse = lower_t.starts_with("sse ")
        || lower_t.starts_with("sse:")
        || url.path().trim_end_matches('/').ends_with("/sse");

    let mut validated_headers: Vec<(String, String)> = Vec::new();
    let mut seen_lower = HashSet::new();
    match headers_val {
        Value::Null => {}
        Value::Object(obj) => {
            for (raw_k, raw_v) in obj {
                let k = raw_k.trim();
                if k.is_empty() {
                    return Err("远程 MCP 请求头名称不能为空".into());
                }
                if HeaderName::from_bytes(k.as_bytes()).is_err() {
                    return Err(format!("远程 MCP 请求头名称非法: {}", k));
                }
                if is_reserved_bridge_header(k) {
                    return Err(format!("远程 MCP 不允许覆盖保留请求头: {}", k));
                }
                if !seen_lower.insert(k.to_ascii_lowercase()) {
                    return Err(format!("远程 MCP 请求头名称重复（不区分大小写）: {}", k));
                }
                let val_str = raw_v
                    .as_str()
                    .ok_or_else(|| format!("远程 MCP 请求头「{}」的值必须为字符串", k))?;
                if HeaderValue::from_str(val_str).is_err() {
                    return Err(format!("远程 MCP 请求头「{}」的值包含非法字符", k));
                }
                validated_headers.push((k.to_string(), val_str.to_string()));
            }
        }
        _ => return Err("远程 MCP 的 headers 字段必须为对象".into()),
    }

    // Deterministic order keeps generated entries and fingerprints stable.
    validated_headers.sort_by(|a, b| {
        a.0.to_ascii_lowercase()
            .cmp(&b.0.to_ascii_lowercase())
            .then_with(|| a.0.cmp(&b.0))
    });

    let mut args = vec![
        BRIDGE_SUBCOMMAND.to_string(),
        BRIDGE_VERSION_FLAG.to_string(),
        CURRENT_BRIDGE_VERSION.to_string(),
        "--url".to_string(),
        url.to_string(),
    ];
    if explicit_sse {
        args.push("--transport".to_string());
        args.push("sse".to_string());
    }

    let mut used_env_upper = HashSet::new();
    let mut env = BTreeMap::new();
    for (hdr_name, hdr_val) in validated_headers {
        let env_var = header_name_to_env_var(&hdr_name, &mut used_env_upper);
        args.push("--header-env".to_string());
        args.push(format!("{}={}", hdr_name, env_var));
        env.insert(env_var, hdr_val);
    }

    Ok(RenderedBridgeEntry { command, args, env })
}

pub fn parse_bridge_cli_args(args: &[String]) -> Result<ParsedBridgeArgs, String> {
    let mut version: Option<u32> = None;
    let mut url: Option<reqwest::Url> = None;
    let mut mode: Option<BridgeTransportMode> = None;
    let mut header_envs: Vec<(String, String)> = Vec::new();
    let mut seen_headers = HashSet::new();
    let mut seen_envs = HashSet::new();

    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        match flag {
            BRIDGE_VERSION_FLAG => {
                if version.is_some() {
                    return Err(format!("重复参数: {}", flag));
                }
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| format!("参数 {} 缺少值", flag))?;
                let parsed = val
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|v| *v > 0)
                    .ok_or_else(|| format!("无效的桥接版本号: {}", val))?;
                version = Some(parsed);
                i += 2;
            }
            "--url" => {
                if url.is_some() {
                    return Err("重复参数: --url".into());
                }
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "参数 --url 缺少值".to_string())?;
                url = Some(validate_remote_bridge_url(val)?);
                i += 2;
            }
            "--transport" => {
                if mode.is_some() {
                    return Err("重复参数: --transport".into());
                }
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "参数 --transport 缺少值".to_string())?;
                mode = Some(BridgeTransportMode::parse(val)?);
                i += 2;
            }
            "--header-env" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "参数 --header-env 缺少值".to_string())?;
                let (hdr_raw, env_raw) = val.split_once('=').ok_or_else(|| {
                    format!("--header-env 格式无效（应为 Header=ENV_VAR）: {}", val)
                })?;
                let hdr = hdr_raw.trim();
                if hdr.is_empty() || HeaderName::from_bytes(hdr.as_bytes()).is_err() {
                    return Err(format!("请求头名称非法: {}", hdr_raw));
                }
                if is_reserved_bridge_header(hdr) {
                    return Err(format!("不允许覆盖保留请求头: {}", hdr));
                }
                if !seen_headers.insert(hdr.to_ascii_lowercase()) {
                    return Err(format!("请求头名称重复: {}", hdr));
                }
                let env_name = env_raw.trim();
                if !is_valid_env_var_name(env_name) {
                    return Err(format!("环境变量名称非法: {}", env_raw));
                }
                if !seen_envs.insert(env_name.to_string()) {
                    return Err(format!("环境变量名称重复: {}", env_name));
                }
                header_envs.push((hdr.to_string(), env_name.to_string()));
                i += 2;
            }
            other => return Err(format!("未知或多余的桥接参数: {}", other)),
        }
    }

    let version = version.ok_or_else(|| format!("缺少必要参数: {}", BRIDGE_VERSION_FLAG))?;
    let url = url.ok_or_else(|| "缺少必要参数: --url".to_string())?;

    Ok(ParsedBridgeArgs {
        version,
        url,
        mode: mode.unwrap_or(BridgeTransportMode::Auto),
        header_envs,
    })
}

pub fn resolve_bridge_runtime_config<F>(
    args: &[String],
    mut lookup_env: F,
) -> Result<BridgeRuntimeConfig, String>
where
    F: FnMut(&str) -> Option<String>,
{
    let parsed = parse_bridge_cli_args(args)?;
    if !SUPPORTED_BRIDGE_VERSIONS.contains(&parsed.version) {
        return Err(format!("不支持的桥接版本: {}", parsed.version));
    }

    let mut headers = HeaderMap::new();
    for (hdr_name, env_var) in parsed.header_envs {
        let val =
            lookup_env(&env_var).ok_or_else(|| format!("缺少桥接请求头环境变量: {}", env_var))?;
        let name = HeaderName::from_bytes(hdr_name.as_bytes())
            .map_err(|_| format!("请求头名称非法: {}", hdr_name))?;
        let value = HeaderValue::from_str(&val)
            .map_err(|_| format!("环境变量 {} 对应的请求头值非法", env_var))?;
        headers.insert(name, value);
    }

    Ok(BridgeRuntimeConfig {
        url: parsed.url,
        mode: parsed.mode,
        headers,
    })
}

fn string_args(entry: &Value) -> Option<Vec<String>> {
    let arr = entry.get("args")?.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(item.as_str()?.to_string());
    }
    Some(out)
}

/// Extract `--providerdock-bridge-version <N>` from a `mcp-bridge` entry, even if
/// other flags are from an older or newer schema, for startup self-healing.
pub fn extract_bridge_marker_version(entry: &Value) -> Option<u32> {
    let cmd = entry.get("command").and_then(|v| v.as_str())?.trim();
    if cmd.is_empty() {
        return None;
    }
    let args = string_args(entry)?;
    if args.first().map(String::as_str) != Some(BRIDGE_SUBCOMMAND) {
        return None;
    }
    for pair in args[1..].windows(2) {
        if pair[0] == BRIDGE_VERSION_FLAG {
            if let Ok(ver) = pair[1].trim().parse::<u32>() {
                if ver > 0 {
                    return Some(ver);
                }
            }
        }
    }
    None
}

pub fn inspect_bridge_json_entry(entry: &Value) -> BridgeScanResult {
    let Some(cmd) = entry.get("command").and_then(|v| v.as_str()) else {
        return BridgeScanResult::NotBridge;
    };
    if cmd.trim().is_empty() {
        return BridgeScanResult::NotBridge;
    }
    let Some(raw_args) = entry.get("args").and_then(|v| v.as_array()) else {
        return BridgeScanResult::NotBridge;
    };
    let is_marked_bridge = raw_args.first().and_then(|v| v.as_str()) == Some(BRIDGE_SUBCOMMAND)
        && raw_args
            .iter()
            .any(|v| v.as_str() == Some(BRIDGE_VERSION_FLAG));
    if !is_marked_bridge {
        return BridgeScanResult::NotBridge;
    }

    let Some(args) = string_args(entry) else {
        return BridgeScanResult::UnsupportedOrInvalid("桥接 args 必须全部为字符串".into());
    };
    let parsed = match parse_bridge_cli_args(&args[1..]) {
        Ok(p) => p,
        Err(e) => return BridgeScanResult::UnsupportedOrInvalid(e),
    };
    if !SUPPORTED_BRIDGE_VERSIONS.contains(&parsed.version) {
        return BridgeScanResult::UnsupportedOrInvalid(format!(
            "不支持的桥接版本: {}",
            parsed.version
        ));
    }

    let env_map: Map<String, Value> = match entry.get("env") {
        None => Map::new(),
        Some(Value::Object(obj)) => obj.clone(),
        Some(_) => return BridgeScanResult::UnsupportedOrInvalid("桥接 env 字段必须为对象".into()),
    };

    let mut headers = Map::new();
    for (hdr_name, env_var) in parsed.header_envs {
        let Some(raw_val) = env_map.get(&env_var).and_then(|v| v.as_str()) else {
            return BridgeScanResult::UnsupportedOrInvalid(format!(
                "桥接条目缺少环境变量 {}",
                env_var
            ));
        };
        if HeaderValue::from_str(raw_val).is_err() {
            return BridgeScanResult::UnsupportedOrInvalid(format!(
                "桥接环境变量 {} 的值非法",
                env_var
            ));
        }
        headers.insert(hdr_name, json!(raw_val));
    }

    let transport = if parsed.mode == BridgeTransportMode::Sse
        && !parsed.url.path().trim_end_matches('/').ends_with("/sse")
    {
        format!("sse {}", parsed.url)
    } else {
        parsed.url.to_string()
    };

    BridgeScanResult::Supported {
        transport,
        headers,
        version: parsed.version,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;

    fn test_exe_path() -> PathBuf {
        #[cfg(windows)]
        {
            PathBuf::from(r"C:\Program Files\ProviderDock\ProviderDock.exe")
        }
        #[cfg(not(windows))]
        {
            PathBuf::from("/Applications/ProviderDock.app/Contents/MacOS/ProviderDock")
        }
    }

    #[test]
    fn bridge_config_rejects_missing_env_and_invalid_headers() {
        let exe = test_exe_path();

        // 1. Missing env var fails (must never turn into empty string)
        let args = vec![
            BRIDGE_VERSION_FLAG.to_string(),
            "1".to_string(),
            "--url".to_string(),
            "https://mcp.example.com/mcp".to_string(),
            "--header-env".to_string(),
            "Authorization=MCP_HEADER_AUTHORIZATION".to_string(),
        ];
        let err = resolve_bridge_runtime_config(&args, |_| None).unwrap_err();
        assert!(err.contains("MCP_HEADER_AUTHORIZATION"), "err={}", err);

        // 2. Explicit empty env value is allowed
        let empty_ok = resolve_bridge_runtime_config(&args, |k| {
            (k == "MCP_HEADER_AUTHORIZATION").then(String::new)
        })
        .unwrap();
        assert_eq!(
            empty_ok
                .headers
                .get("authorization")
                .and_then(|v| v.to_str().ok()),
            Some("")
        );

        // 3. Invalid header name/value, reserved header, duplicate header, duplicate single-value flags, unknown flag, URL userinfo
        assert!(render_bridge_entry(
            &exe,
            "https://mcp.example.com/mcp",
            &json!({"Bad Header": "abc"})
        )
        .is_err());
        assert!(render_bridge_entry(
            &exe,
            "https://mcp.example.com/mcp",
            &json!({"X-Test": "line1\nline2"})
        )
        .is_err());
        assert!(render_bridge_entry(
            &exe,
            "https://mcp.example.com/mcp",
            &json!({"Host": "evil.com"})
        )
        .is_err());
        assert!(render_bridge_entry(
            &exe,
            "https://mcp.example.com/mcp",
            &json!({"Authorization": "a", "authorization": "b"})
        )
        .is_err());
        assert!(
            render_bridge_entry(&exe, "https://user:pass@mcp.example.com/mcp", &json!({})).is_err()
        );
        assert!(
            render_bridge_entry(&exe, "https://mcp.example.com/mcp", &json!({"X-Num": 123}))
                .is_err()
        );

        // Duplicate CLI single-value flag & unknown flag
        let dup_url = vec![
            BRIDGE_VERSION_FLAG.to_string(),
            "1".to_string(),
            "--url".to_string(),
            "https://a.example.com".to_string(),
            "--url".to_string(),
            "https://b.example.com".to_string(),
        ];
        assert!(parse_bridge_cli_args(&dup_url).is_err());

        let unknown = vec![
            BRIDGE_VERSION_FLAG.to_string(),
            "1".to_string(),
            "--url".to_string(),
            "https://a.example.com".to_string(),
            "--unknown".to_string(),
        ];
        assert!(parse_bridge_cli_args(&unknown).is_err());

        // 4. Env collision suffix _2 and roundtrip resolution
        let rendered = render_bridge_entry(
            &exe,
            "sse https://mcp.example.com/events",
            &json!({"X-Api-Key": "k1", "X_Api_Key": "k2"}),
        )
        .unwrap();
        let env_lookup: HashMap<String, String> = rendered.env.clone().into_iter().collect();
        assert!(env_lookup.contains_key("MCP_HEADER_X_API_KEY"));
        assert!(env_lookup.contains_key("MCP_HEADER_X_API_KEY_2"));
        let resolved =
            resolve_bridge_runtime_config(&rendered.args[1..], |k| env_lookup.get(k).cloned())
                .unwrap();
        assert_eq!(resolved.mode, BridgeTransportMode::Sse);
        assert_eq!(resolved.headers.get("x-api-key").unwrap(), "k1");
        assert_eq!(resolved.headers.get("x_api_key").unwrap(), "k2");
    }
}
