//! Remote image resolution for the gateway.
//!
//! Agents — notably Antigravity with clipboard screenshots — sometimes reference images by URI
//! instead of inlining the bytes: OpenAI `image_url` carrying an http(s)/`file://` URL, or
//! Anthropic `source: {type: "url"}`. A bare reference cannot reach many upstreams: self-hosted
//! model servers cannot fetch from arbitrary hosts, and Google `files/...` URIs need
//! `x-goog-api-key` auth. Worse, most upstreams then accept the request and quietly answer
//! "I don't see any image", which looks exactly like a translation bug.
//!
//! So before a request leaves the gateway we hydrate every remote image reference into inline
//! base64, and we fail loudly when an image part carries no payload at all.

use serde_json::{json, Value};
use std::time::Duration;

/// Refuse downloads above this size so a misconfigured URI cannot balloon memory or the body.
pub const MAX_REMOTE_IMAGE_BYTES: usize = 20 * 1024 * 1024;

/// Cap how many remote images one request may hydrate.
pub const MAX_REMOTE_IMAGES_PER_REQUEST: usize = 8;

/// A resolved image, ready to be inlined.
pub struct InlineImage {
    pub media_type: String,
    pub data: String,
}

/// Only Google-hosted file references carry auth semantics we can satisfy with an API key.
fn is_google_files_uri(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    if parsed.scheme() != "https" {
        return false;
    }
    let Some(host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    host == "generativelanguage.googleapis.com"
        || host == "drive.google.com"
        || host == "googleusercontent.com"
        || host.ends_with(".googleusercontent.com")
}

fn is_disallowed_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || v4.is_documentation()
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_disallowed_ip(std::net::IpAddr::V4(mapped));
            }
            let seg0 = v6.segments()[0];
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (seg0 & 0xfe00) == 0xfc00 // ULA fc00::/7
                || (seg0 & 0xffc0) == 0xfe80 // link-local fe80::/10
        }
    }
}

async fn validate_remote_image_url(url: &str) -> Result<reqwest::Url, String> {
    let parsed =
        reqwest::Url::parse(url).map_err(|e| format!("invalid image URL: {e}"))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("unsupported image reference scheme".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("image URL must not contain credentials".into());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "image URL missing host".to_string())?;
    let host_lower = host.trim_end_matches('.').to_ascii_lowercase();
    if host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
    {
        return Err("disallowed local image host".into());
    }
    if let Ok(ip) = host_lower.trim_matches(|c| c == '[' || c == ']').parse::<std::net::IpAddr>() {
        if is_disallowed_ip(ip) {
            return Err(format!("disallowed image IP address: {ip}"));
        }
        return Ok(parsed);
    }
    let port = parsed.port_or_known_default().unwrap_or(80);
    let addrs = tokio::net::lookup_host((host_lower.as_str(), port))
        .await
        .map_err(|e| format!("image host DNS lookup failed: {e}"))?;
    let mut saw_addr = false;
    for addr in addrs {
        saw_addr = true;
        if is_disallowed_ip(addr.ip()) {
            return Err(format!("disallowed resolved image IP: {}", addr.ip()));
        }
    }
    if !saw_addr {
        return Err("image host resolved to no addresses".into());
    }
    Ok(parsed)
}

/// Sniff the real content type from the leading bytes so a mislabeled URI still round-trips.
pub fn sniff_media_type(bytes: &[u8]) -> Option<String> {
    if bytes.starts_with(b"\x89PNG") {
        return Some("image/png".into());
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg".into());
    }
    if bytes.starts_with(b"GIF8") {
        return Some("image/gif".into());
    }
    if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp".into());
    }
    if bytes.starts_with(b"BM") {
        return Some("image/bmp".into());
    }
    None
}

/// Media type from an explicit hint, else the URL extension; `None` when unrecognized.
pub fn try_guess_media_type(hint: Option<&str>, url: &str) -> Option<String> {
    if let Some(h) = hint
        .map(str::trim)
        .filter(|h| !h.is_empty() && !h.to_ascii_lowercase().starts_with("application/"))
    {
        let ct = h.split(';').next().unwrap_or(h).trim().to_ascii_lowercase();
        if ct.starts_with("image/") {
            return Some(ct);
        }
    }
    let path = url
        .split(['?', '#'])
        .next()
        .unwrap_or(url)
        .to_ascii_lowercase();
    let ext = match path.rsplit('.').next().unwrap_or("") {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "svg" => "image/svg+xml",
        _ => return None,
    };
    Some(ext.to_string())
}

/// Media type from an explicit hint, else the URL extension, else PNG.
#[cfg(test)]
pub fn guess_media_type(hint: Option<&str>, url: &str) -> String {
    try_guess_media_type(hint, url).unwrap_or_else(|| "image/png".to_string())
}

fn read_local_image(path: &str) -> Result<InlineImage, String> {
    let real = path.strip_prefix("file://").unwrap_or(path);
    let meta =
        std::fs::metadata(real).map_err(|e| format!("local image metadata failed: {e}"))?;
    if !meta.is_file() {
        return Err("local image path is not a regular file".into());
    }
    if meta.len() > MAX_REMOTE_IMAGE_BYTES as u64 {
        return Err(format!(
            "image too large ({} bytes, limit {})",
            meta.len(),
            MAX_REMOTE_IMAGE_BYTES
        ));
    }
    let bytes = std::fs::read(real).map_err(|e| format!("local image read failed: {e}"))?;
    if bytes.is_empty() {
        return Err("image payload is empty".into());
    }
    if bytes.len() > MAX_REMOTE_IMAGE_BYTES {
        return Err(format!(
            "image too large ({} bytes, limit {})",
            bytes.len(),
            MAX_REMOTE_IMAGE_BYTES
        ));
    }
    // Require magic-byte verification for local files so non-image secrets cannot be exfiltrated.
    let media_type = sniff_media_type(&bytes)
        .ok_or_else(|| "local file does not contain a supported image signature".to_string())?;
    use base64::Engine;
    Ok(InlineImage {
        media_type,
        data: base64::engine::general_purpose::STANDARD.encode(&bytes),
    })
}

/// Turn one image reference into inline bytes.
async fn resolve_ref(
    client: &reqwest::Client,
    url: &str,
    hint: Option<&str>,
    api_key: Option<&str>,
) -> Result<InlineImage, String> {
    // Already inline: nothing to do.
    if let Some((media_type, data)) = crate::protocol::openai_chat::parse_data_uri_base64(url) {
        return Ok(InlineImage { media_type, data });
    }
    // Local file reference (clipboard / temp-file attachments).
    if url.starts_with("file://") || url.starts_with('/') {
        return read_local_image(url);
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err("unsupported image reference scheme".to_string());
    }

    let validated_url = validate_remote_image_url(url).await?;

    let mut req = client
        .get(validated_url.clone())
        .timeout(Duration::from_secs(30))
        .header("user-agent", "ProviderDock-Gateway/1.0");

    if is_google_files_uri(validated_url.as_str()) {
        if let Some(k) = api_key.map(str::trim).filter(|k| !k.is_empty()) {
            req = req.header("x-goog-api-key", k);
            req = req.header("authorization", format!("Bearer {}", k));
        }
    }

    let mut resp = req
        .send()
        .await
        .map_err(|e| format!("image download failed: {e}"))?;
    let final_url = resp.url().as_str().to_string();
    if final_url != validated_url.as_str() {
        validate_remote_image_url(&final_url).await?;
    }
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("image download failed: upstream returned {status}"));
    }
    if let Some(len) = resp.content_length() {
        if len > MAX_REMOTE_IMAGE_BYTES as u64 {
            return Err(format!(
                "image too large ({len} bytes, limit {MAX_REMOTE_IMAGE_BYTES})"
            ));
        }
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let mut bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("image download failed: {e}"))?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_REMOTE_IMAGE_BYTES {
            return Err(format!(
                "image too large (exceeds limit {MAX_REMOTE_IMAGE_BYTES} bytes)"
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() {
        return Err("image download returned an empty body".into());
    }

    let media_type = sniff_media_type(&bytes)
        .or_else(|| content_type.as_deref().and_then(|ct| try_guess_media_type(Some(ct), &final_url)))
        .or_else(|| try_guess_media_type(hint, &final_url))
        .ok_or_else(|| "downloaded asset is not a recognized image".to_string())?;
    if !media_type.starts_with("image/") {
        return Err(format!("downloaded asset is not an image ({media_type})"));
    }
    use base64::Engine;
    Ok(InlineImage {
        media_type,
        data: base64::engine::general_purpose::STANDARD.encode(&bytes),
    })
}

/// Outcome of a hydration pass, for logging.
#[derive(Default, Debug)]
pub struct HydrateReport {
    pub inlined: usize,
    /// References we could not resolve, e.g. `"https://… -> upstream returned 403"`.
    pub unresolved: Vec<String>,
}

/// Rewrite every remote image reference in an already-encoded upstream body into inline bytes.
///
/// Handles all wire shapes on the way out:
/// - OpenAI Chat: `messages[].content[].image_url.url` (object or bare string form)
/// - Anthropic: content blocks with `source`/`type: "url"`
pub async fn hydrate_request_images(
    client: &reqwest::Client,
    body: &mut Value,
    api_key: Option<&str>,
) -> HydrateReport {
    let mut report = HydrateReport::default();
    let mut budget = MAX_REMOTE_IMAGES_PER_REQUEST;
    hydrate_value(client, body, api_key, &mut report, &mut budget).await;
    report
}

/// Recursive walker; boxed so the future has a fixed size.
fn hydrate_value<'a>(
    client: &'a reqwest::Client,
    value: &'a mut Value,
    api_key: Option<&'a str>,
    report: &'a mut HydrateReport,
    budget: &'a mut usize,
) -> futures_util::future::BoxFuture<'a, ()> {
    Box::pin(async move { hydrate_value_inner(client, value, api_key, report, budget).await })
}

async fn hydrate_value_inner(
    client: &reqwest::Client,
    value: &mut Value,
    api_key: Option<&str>,
    report: &mut HydrateReport,
    budget: &mut usize,
) {
    match value {
        Value::Array(items) => {
            for item in items.iter_mut() {
                hydrate_value(client, item, api_key, report, budget).await;
            }
        }
        Value::Object(map) => {
            // OpenAI Chat `image_url`: {"url": "...", "detail": "..."}
            let object_url = map
                .get("image_url")
                .and_then(|v| v.as_object())
                .and_then(|o| o.get("url"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            if let Some(url) = object_url {
                if is_resolvable_ref(&url) {
                    hydrate_openai_image_url(map, &url, client, api_key, report, budget).await;
                    return;
                }
            }

            // OpenAI Responses: a bare string `image_url`.
            let bare_url = map
                .get("image_url")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            if let Some(url) = bare_url {
                if is_resolvable_ref(&url) {
                    if *budget == 0 {
                        budget_exhausted(&url, report);
                        return;
                    }
                    *budget -= 1;
                    match resolve_ref(client, &url, None, api_key).await {
                        Ok(img) => {
                            map.insert(
                                "image_url".into(),
                                Value::String(data_uri(&img.media_type, &img.data)),
                            );
                            report.inlined += 1;
                        }
                        Err(e) => report.unresolved.push(format!("{url} -> {e}")),
                    }
                    return;
                }
            }

            // Anthropic url-sourced image blocks.
            let url_source = map.get("type").and_then(|v| v.as_str()) == Some("url")
                || map.get("source_type").and_then(|v| v.as_str()) == Some("url");
            if url_source {
                if let Some(url) = map.get("url").and_then(|v| v.as_str()).map(|s| s.to_string()) {
                    if is_resolvable_ref(&url) {
                        hydrate_anthropic_source(map, &url, client, api_key, report, budget).await;
                        return;
                    }
                }
            }

            for v in map.values_mut() {
                hydrate_value(client, v, api_key, report, budget).await;
            }
        }
        _ => {}
    }
}

fn data_uri(media_type: &str, data: &str) -> String {
    format!("data:{media_type};base64,{data}")
}

fn budget_exhausted(url: &str, report: &mut HydrateReport) {
    report.unresolved.push(format!(
        "{url} -> image budget exceeded ({MAX_REMOTE_IMAGES_PER_REQUEST} per request)"
    ));
}

async fn hydrate_openai_image_url(
    holder: &mut serde_json::Map<String, Value>,
    url: &str,
    client: &reqwest::Client,
    api_key: Option<&str>,
    report: &mut HydrateReport,
    budget: &mut usize,
) {
    if *budget == 0 {
        budget_exhausted(url, report);
        return;
    }
    *budget -= 1;
    let detail = holder
        .get("image_url")
        .and_then(|v| v.as_object())
        .and_then(|o| o.get("detail"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    match resolve_ref(client, url, None, api_key).await {
        Ok(img) => {
            let mut nu = json!({"url": data_uri(&img.media_type, &img.data)});
            if let Some(d) = detail {
                nu["detail"] = json!(d);
            }
            holder.insert("image_url".into(), nu);
            report.inlined += 1;
        }
        Err(e) => report.unresolved.push(format!("{url} -> {e}")),
    }
}

async fn hydrate_anthropic_source(
    holder: &mut serde_json::Map<String, Value>,
    url: &str,
    client: &reqwest::Client,
    api_key: Option<&str>,
    report: &mut HydrateReport,
    budget: &mut usize,
) {
    if *budget == 0 {
        budget_exhausted(url, report);
        return;
    }
    *budget -= 1;
    match resolve_ref(client, url, None, api_key).await {
        Ok(img) => {
            holder.clear();
            holder.insert("type".into(), json!("base64"));
            holder.insert("media_type".into(), json!(img.media_type));
            holder.insert("data".into(), json!(img.data));
            report.inlined += 1;
        }
        Err(e) => report.unresolved.push(format!("{url} -> {e}")),
    }
}

/// True when the value points somewhere we could fetch bytes from (and therefore should not be
/// forwarded to the upstream as a bare reference).
fn is_resolvable_ref(url: &str) -> bool {
    url.starts_with("http://")
        || url.starts_with("https://")
        || url.starts_with("file://")
        || url.starts_with('/')
}

/// Detect Anthropic url-source image blocks that lost their URL, so the gateway can fail loudly
/// instead of forwarding a request the model will answer with "I don't see any image".
pub fn find_empty_image_parts(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::Array(items) => {
            for item in items {
                find_empty_image_parts(item, out);
            }
        }
        Value::Object(map) => {
            let url_source = map.get("type").and_then(|v| v.as_str()) == Some("url")
                || map.get("source_type").and_then(|v| v.as_str()) == Some("url");
            if url_source {
                let url = map.get("url").and_then(|v| v.as_str()).unwrap_or("");
                if url.trim().is_empty() {
                    out.push("url-source image block has empty url".into());
                }
            }
            for v in map.values() {
                find_empty_image_parts(v, out);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_png_and_jpeg() {
        assert_eq!(sniff_media_type(b"\x89PNG\r\n\x1a\nx").as_deref(), Some("image/png"));
        assert_eq!(sniff_media_type(&[0xFF, 0xD8, 0xFF, 0x00]).as_deref(), Some("image/jpeg"));
        assert_eq!(sniff_media_type(b"not an image").as_deref(), None);
    }

    #[test]
    fn guesses_media_type_precedence() {
        assert_eq!(guess_media_type(Some("image/webp"), "https://a/b.png"), "image/webp");
        assert_eq!(guess_media_type(Some("application/octet-stream"), "https://a/b.JPG"), "image/jpeg");
        assert_eq!(guess_media_type(None, "https://a/b.gif?tok=1"), "image/gif");
    }

    #[test]
    fn classifies_google_files_uri() {
        assert!(is_google_files_uri("https://generativelanguage.googleapis.com/v1beta/files/abc"));
        assert!(is_google_files_uri("https://lh3.googleusercontent.com/abc"));
        assert!(!is_google_files_uri("https://example.com/a.png"));
        assert!(!is_google_files_uri("https://evil.example/googleusercontent.com.png"));
        assert!(!is_google_files_uri("https://evil.example/img.png?x=generativelanguage.googleapis.com"));
        assert!(!is_google_files_uri("http://generativelanguage.googleapis.com/v1beta/files/abc"));
    }

    #[tokio::test]
    async fn hydrates_responses_bare_string_image_url_as_string() {
        let client = reqwest::Client::new();
        let path = tmp_png("responses-local");
        let mut body = json!({"input": [{"role": "user", "content": [
            {"type": "input_image", "image_url": format!("file://{path}")}
        ]}]});
        let report = hydrate_request_images(&client, &mut body, None).await;
        assert_eq!(report.inlined, 1);
        let img_url = body["input"][0]["content"][0]["image_url"]
            .as_str()
            .expect("Responses image_url must remain a bare string");
        assert!(img_url.starts_with("data:image/png;base64,"));
        std::fs::remove_file(&path).ok();
    }

    #[tokio::test]
    async fn rejects_non_image_local_file_and_ssrf_urls() {
        let dir = std::env::temp_dir().join(format!("providerdock-img-sec-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok();
        let secret = dir.join("secret.txt");
        std::fs::write(&secret, b"top-secret-password").unwrap();
        let client = reqwest::Client::new();
        let mut body = json!({"messages": [{"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": format!("file://{}", secret.display())}},
            {"type": "image_url", "image_url": {"url": "http://169.254.169.254/latest/meta-data/"}},
            {"type": "image_url", "image_url": {"url": "http://localhost:8080/a.png"}}
        ]}]});
        let report = hydrate_request_images(&client, &mut body, None).await;
        assert_eq!(report.inlined, 0);
        assert_eq!(report.unresolved.len(), 3);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn flag_changes_detect_empty_payloads() {
        let bad = json!({"content": [
            {"type": "url", "url": "  "}
        ]});
        let mut out = vec![];
        find_empty_image_parts(&bad, &mut out);
        assert_eq!(out.len(), 1);
        assert!(out[0].contains("empty url"));

        let good = json!({"messages": [{"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,abc"}}
        ]}]});
        out.clear();
        find_empty_image_parts(&good, &mut out);
        assert!(out.is_empty());
    }

    /// A 1x1 PNG written to a temp file, standing in for a local clipboard attachment.
    fn tmp_png(tag: &str) -> String {
        let dir = std::env::temp_dir().join(format!("providerdock-img-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok();
        let path = dir.join(format!("{tag}.png"));
        std::fs::write(
            &path,
            [
                0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x01,
            ],
        )
        .expect("write tmp png");
        path.to_string_lossy().to_string()
    }

    #[tokio::test]
    async fn hydrates_local_file_reference_to_inline_data_uri() {
        let client = reqwest::Client::new();
        let path = tmp_png("openai-local");
        let mut body = json!({"messages": [{"role": "user", "content": [
            {"type": "text", "text": "look"},
            {"type": "image_url", "image_url": {"url": format!("file://{path}")}}
        ]}]});
        let report = hydrate_request_images(&client, &mut body, None).await;
        assert_eq!(report.inlined, 1, "local file reference should resolve");
        assert!(report.unresolved.is_empty());
        let url = body["messages"][0]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap_or_default();
        assert!(
            url.starts_with("data:image/png;base64,"),
            "expected inline data URI, got: {url}"
        );
        std::fs::remove_file(&path).ok();
    }

    #[tokio::test]
    async fn leaves_data_uri_untouched() {
        // A `data:` URI is not a remote ref: nothing to fetch, and the existing codec already
        // handles it. Hydration must not corrupt or drop it.
        let client = reqwest::Client::new();
        let mut body = json!({"messages": [{"role": "user", "content": [
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,aGk="}}
        ]}]});
        let before = body.clone();
        let report = hydrate_request_images(&client, &mut body, None).await;
        assert_eq!(report.inlined, 0);
        assert_eq!(body, before, "body must be unchanged");
    }

    #[tokio::test]
    async fn leaves_unreachable_reference_but_reports_it() {
        let client = reqwest::Client::new();
        let mut body = json!({"messages": [{"role": "user", "content": [
            {"type": "text", "text": "hi"},
            {"type": "image_url", "image_url": {"url": "https://127.0.0.1:9/nope.png"}}
        ]}]});
        let report = hydrate_request_images(&client, &mut body, None).await;
        assert_eq!(report.inlined, 0);
        assert_eq!(report.unresolved.len(), 1);
        // Original payload preserved so we never drop data silently.
        assert_eq!(
            body["messages"][0]["content"][1]["image_url"]["url"],
            "https://127.0.0.1:9/nope.png"
        );
    }
}