//! Shared SSRF guard: reject loopback, private, link-local, multicast, and
//! other non-global-unicast destinations, including hostnames that resolve to
//! them.

use std::net::{IpAddr, SocketAddr, ToSocketAddrs};

/// True when `ip` is not a public unicast address suitable for outbound fetches.
pub(crate) fn is_disallowed_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            let cgnat = octets[0] == 100 && (octets[1] & 0xC0) == 64; // 100.64.0.0/10
            let ietf_proto = octets[0] == 192 && octets[1] == 0 && octets[2] == 0; // 192.0.0.0/24
            let benchmark = octets[0] == 198 && (octets[1] == 18 || octets[1] == 19); // 198.18.0.0/15
            let reserved = octets[0] >= 240; // 240.0.0.0/4
            octets[0] == 0 // 0.0.0.0/8
                || v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_documentation()
                || cgnat
                || ietf_proto
                || benchmark
                || reserved
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_disallowed_ip(IpAddr::V4(mapped));
            }
            if let Some(compat) = v6.to_ipv4() {
                return is_disallowed_ip(IpAddr::V4(compat));
            }
            let segs = v6.segments();
            // NAT64 well-known (64:ff9b::/96) and local-use (64:ff9b:1::/48)
            if segs[0] == 0x0064 && segs[1] == 0xff9b {
                return true;
            }
            // Only permit global unicast 2000::/3, excluding Teredo (2001::/32),
            // documentation (2001:db8::/32), and 6to4 (2002::/16).
            if (segs[0] & 0xe000) != 0x2000 {
                return true;
            }
            if segs[0] == 0x2001 && (segs[1] == 0x0000 || segs[1] == 0x0db8) {
                return true;
            }
            if segs[0] == 0x2002 {
                return true;
            }
            false
        }
    }
}

/// True for hostnames that refer to local or private networks by name.
pub(crate) fn is_disallowed_hostname(host: &str) -> bool {
    let lower = host
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    lower.is_empty()
        || lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower.ends_with(".lan")
        || lower.ends_with(".home.arpa")
}

/// Synchronously resolve `host` and reject if the name or any resolved address
/// is local/private. Returns the validated addresses for optional pinning.
/// Blocking: call from a blocking context (never on the async reactor).
pub(crate) fn resolve_public_host(host: &str, port: u16) -> Result<Vec<SocketAddr>, String> {
    if is_disallowed_hostname(host) {
        return Err("不允许访问本地或内网主机".into());
    }
    let lower = host
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if let Ok(ip) = lower.parse::<IpAddr>() {
        if is_disallowed_ip(ip) {
            return Err(format!("不允许访问受限地址: {}", ip));
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let addrs: Vec<SocketAddr> = (lower.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| format!("解析主机 {} 失败: {}", lower, e))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("主机 {} 未解析到任何地址", lower));
    }
    for addr in &addrs {
        if is_disallowed_ip(addr.ip()) {
            return Err(format!("主机 {} 解析到受限地址 {}", lower, addr.ip()));
        }
    }
    Ok(addrs)
}

/// True when `host` (already lowercased, brackets stripped) is a loopback host.
pub(crate) fn is_loopback_host(host: &str) -> bool {
    matches!(
        host.trim()
            .trim_matches(|c| c == '[' || c == ']')
            .trim_end_matches('.')
            .to_ascii_lowercase()
            .as_str(),
        "localhost" | "127.0.0.1" | "::1"
    )
}

/// Validate an HTTP(S) endpoint URL: credentials are forbidden and plain
/// `http://` is only allowed for loopback hosts (local proxies / mock servers).
/// Empty input is accepted (callers treat it as "use provider default").
pub(crate) fn validate_http_endpoint_url(raw: &str, label: &str) -> Result<(), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let parsed =
        reqwest::Url::parse(trimmed).map_err(|e| format!("{} URL 无效: {}", label, e))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("{} 仅支持 http:// 或 https://", label));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(format!("{} URL 不允许包含用户名/密码凭据", label));
    }
    if parsed.scheme() == "http" {
        let host = parsed.host_str().unwrap_or("");
        if !is_loopback_host(host) {
            return Err(format!(
                "{} 必须使用 https://（仅本地回环地址允许 http://）",
                label
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_validation_requires_https_except_loopback() {
        assert!(validate_http_endpoint_url("https://api.example.com/v1", "Endpoint").is_ok());
        assert!(validate_http_endpoint_url("http://127.0.0.1:8080/v1", "Endpoint").is_ok());
        assert!(validate_http_endpoint_url("http://localhost:8080/v1", "Endpoint").is_ok());
        assert!(validate_http_endpoint_url("http://api.example.com/v1", "Endpoint").is_err());
        assert!(validate_http_endpoint_url("https://u:p@api.example.com/v1", "Endpoint").is_err());
        assert!(validate_http_endpoint_url("ftp://api.example.com", "Endpoint").is_err());
    }

    #[test]
    fn rejects_non_public_ranges() {
        for raw in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "198.18.0.1",
            "192.0.0.1",
            "224.0.0.1",
            "255.255.255.255",
            "0.0.0.0",
            "::1",
            "::",
            "fc00::1",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "64:ff9b::7f00:1",
            "2002:7f00:1::",
        ] {
            let ip: IpAddr = raw.parse().unwrap();
            assert!(is_disallowed_ip(ip), "{raw} should be rejected");
        }
        for raw in ["1.1.1.1", "8.8.8.8", "140.82.112.3", "2606:4700:4700::1111"] {
            let ip: IpAddr = raw.parse().unwrap();
            assert!(!is_disallowed_ip(ip), "{raw} should be allowed");
        }
    }

    #[test]
    fn rejects_local_hostnames() {
        assert!(is_disallowed_hostname("localhost"));
        assert!(is_disallowed_hostname("foo.localhost"));
        assert!(is_disallowed_hostname("printer.local"));
        assert!(is_disallowed_hostname("metadata.google.internal"));
        assert!(!is_disallowed_hostname("github.com"));
    }
}
