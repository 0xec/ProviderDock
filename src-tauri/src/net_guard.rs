//! Shared SSRF guard: reject loopback, private, link-local, multicast, and
//! other non-global-unicast destinations, including hostnames that resolve to
//! them.

use std::net::IpAddr;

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

/// True for hosts that address a local/private network: loopback, private, or
/// link-local IP literals (v4 and v6), or names that can only be local
/// (`localhost`, `.local`/`.lan`/`.internal`/`.home.arpa` suffixes, and
/// single-label names without a public TLD). Plain `http://` is allowed for
/// these hosts — LAN servers commonly lack TLS — while public endpoints must
/// use https.
pub(crate) fn is_local_network_host(host: &str) -> bool {
    let lower = host
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if let Ok(ip) = lower.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                v4.is_loopback() || v4.is_private() || v4.is_link_local()
            }
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
            }
        };
    }
    lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".lan")
        || lower.ends_with(".internal")
        || lower.ends_with(".home.arpa")
        // Single-label hostnames (`http://nas:5000`) cannot be public internet
        // domains, so they are treated as LAN/intranet names.
        || !lower.contains('.')
}

/// Validate an HTTP(S) endpoint URL: credentials are forbidden and plain
/// `http://` is only allowed for local/private hosts (LAN servers, local
/// proxies, mock servers); public endpoints must use https.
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
        if !is_local_network_host(host) {
            return Err(format!(
                "{} 必须使用 https://（内网或本地地址允许 http://）",
                label
            ));
        }
    }
    Ok(())
}

/// Return a URL string with userinfo, query parameters, and fragment stripped
/// so logs never leak credentials or signed URL tokens.
pub(crate) fn sanitize_reqwest_url(url: &reqwest::Url) -> String {
    let mut cleaned = url.clone();
    let _ = cleaned.set_username("");
    let _ = cleaned.set_password(None);
    cleaned.set_query(None);
    cleaned.set_fragment(None);
    cleaned.to_string()
}

/// Parse and sanitize an arbitrary URL string for safe logging; falls back to
/// stripping `?` and `#` suffixes when the input is not a full URL (e.g. paths).
pub(crate) fn sanitize_url_for_log(url: &str) -> String {
    if let Ok(parsed) = reqwest::Url::parse(url) {
        return sanitize_reqwest_url(&parsed);
    }
    url.split(['?', '#']).next().unwrap_or(url).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_validation_requires_https_for_public_allows_local_http() {
        assert!(validate_http_endpoint_url("https://api.example.com/v1", "Endpoint").is_ok());
        // Internal hosts are legitimate endpoints: https works anywhere, and
        // plain http is allowed for loopback/private/local names.
        assert!(validate_http_endpoint_url("https://192.168.1.5/v1", "Endpoint").is_ok());
        assert!(validate_http_endpoint_url("http://127.0.0.1:8080/v1", "Endpoint").is_ok());
        assert!(validate_http_endpoint_url("http://localhost:8080/v1", "Endpoint").is_ok());
        assert!(validate_http_endpoint_url("http://192.168.1.5:8080/v1", "Endpoint").is_ok());
        assert!(validate_http_endpoint_url("http://10.0.0.8/v1", "Endpoint").is_ok());
        assert!(validate_http_endpoint_url("http://nas.local:5000/v1", "Endpoint").is_ok());
        assert!(validate_http_endpoint_url("http://nas:5000/v1", "Endpoint").is_ok());
        assert!(validate_http_endpoint_url("http://[fd00::1]/v1", "Endpoint").is_ok());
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
}
