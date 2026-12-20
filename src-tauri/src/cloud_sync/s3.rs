//! 纯 Rust S3 兼容存储客户端（AWS Signature Version 4 + reqwest），支持腾讯云 COS 与自定义 S3。

use chrono::Utc;
use hmac::{Hmac, Mac};
use reqwest::{Method, StatusCode, Url};
use sha2::{Digest, Sha256};

type HmacSha256 = Hmac<Sha256>;

const MAX_S3_OBJECT_BYTES: usize = 128 * 1024 * 1024;
const MAX_S3_ERROR_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedS3Config {
    pub region: String,
    pub bucket: String,
    pub access_key_id: String,
    pub secret_access_key: String,
    pub endpoint: String,
    pub root_dir: String,
    pub profile: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TargetEndpoint {
    base_url: Url,
    host_header: String,
    virtual_hosted: bool,
    bucket: String,
}

pub struct S3Client {
    cfg: ResolvedS3Config,
    http: reqwest::Client,
    target: TargetEndpoint,
    prefix: String,
}

impl S3Client {
    pub fn new(cfg: ResolvedS3Config) -> Result<Self, String> {
        let bucket = cfg.bucket.trim();
        validate_bucket_name(bucket)?;
        validate_region(cfg.region.trim())?;
        if cfg.access_key_id.trim().is_empty() {
            return Err("请填写 Access Key ID".into());
        }
        if cfg.secret_access_key.trim().is_empty() {
            return Err("请填写 Secret Access Key".into());
        }
        let target = resolve_target_endpoint(&cfg)?;
        let prefix = normalize_prefix_checked(&cfg.root_dir, &cfg.profile)?;
        let http = reqwest::Client::builder()
            .connect_timeout(std::time::Duration::from_secs(15))
            .timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("初始化 HTTP 客户端失败: {}", e.without_url()))?;
        Ok(Self {
            cfg,
            http,
            target,
            prefix,
        })
    }

    pub fn object_key(&self, filename: &str) -> String {
        let name = filename.trim_start_matches('/');
        if self.prefix.is_empty() {
            name.to_string()
        } else {
            format!("{}/{}", self.prefix, name)
        }
    }

    fn signing_region(&self) -> String {
        let r = self.cfg.region.trim();
        if r.is_empty() {
            "us-east-1".to_string()
        } else {
            r.to_string()
        }
    }

    fn build_object_url(&self, key: &str) -> Result<(Url, String), String> {
        let encoded_key = aws_uri_encode(key, false);
        let canonical_uri = if self.target.virtual_hosted {
            format!("/{}", encoded_key.trim_start_matches('/'))
        } else {
            format!(
                "/{}/{}",
                aws_uri_encode(&self.target.bucket, true),
                encoded_key.trim_start_matches('/')
            )
        };
        let full = format!(
            "{}{}",
            self.target.base_url.as_str().trim_end_matches('/'),
            canonical_uri
        );
        let url = Url::parse(&full).map_err(|e| format!("构造 S3 请求 URL 失败: {}", e))?;
        Ok((url, canonical_uri))
    }

    fn build_list_url(&self) -> Result<(Url, String, String), String> {
        let canonical_uri = if self.target.virtual_hosted {
            "/".to_string()
        } else {
            format!("/{}", aws_uri_encode(&self.target.bucket, true))
        };
        let list_prefix = if self.prefix.is_empty() {
            String::new()
        } else {
            format!("{}/", self.prefix)
        };
        let mut params = vec![
            ("list-type".to_string(), "2".to_string()),
            ("max-keys".to_string(), "1".to_string()),
        ];
        if !list_prefix.is_empty() {
            params.push(("prefix".to_string(), list_prefix));
        }
        params.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
        let canonical_query = params
            .iter()
            .map(|(k, v)| format!("{}={}", aws_uri_encode(k, true), aws_uri_encode(v, true)))
            .collect::<Vec<_>>()
            .join("&");

        let full = format!(
            "{}{}?{}",
            self.target.base_url.as_str().trim_end_matches('/'),
            canonical_uri,
            canonical_query
        );
        let url = Url::parse(&full).map_err(|e| format!("构造 S3 列表 URL 失败: {}", e))?;
        Ok((url, canonical_uri, canonical_query))
    }

    fn sign_and_build(
        &self,
        method: Method,
        url: Url,
        canonical_uri: &str,
        canonical_query: &str,
        body: &[u8],
        content_type: Option<&str>,
    ) -> reqwest::RequestBuilder {
        let now = Utc::now();
        let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
        let date_stamp = now.format("%Y%m%d").to_string();
        let region = self.signing_region();
        let payload_hash = sha256_hex(body);

        let authorization = sign_sigv4(
            method.as_str(),
            canonical_uri,
            canonical_query,
            &self.target.host_header,
            &amz_date,
            &date_stamp,
            &region,
            self.cfg.access_key_id.trim(),
            self.cfg.secret_access_key.trim(),
            &payload_hash,
        );

        let mut req = self
            .http
            .request(method, url)
            .header("host", &self.target.host_header)
            .header("x-amz-date", &amz_date)
            .header("x-amz-content-sha256", &payload_hash)
            .header("authorization", authorization);
        if let Some(ct) = content_type {
            req = req.header("content-type", ct);
        }
        req
    }

    /// 测试存储桶连接与凭据权限（ListObjectsV2 max-keys=1）。
    pub async fn test_connection(&self) -> Result<(), String> {
        let (url, canonical_uri, canonical_query) = self.build_list_url()?;
        let resp = self
            .sign_and_build(Method::GET, url, &canonical_uri, &canonical_query, b"", None)
            .send()
            .await
            .map_err(|e| format!("连接 S3 服务失败: {}", e.without_url()))?;

        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let body_bytes = read_s3_bytes_bounded(resp, MAX_S3_ERROR_BYTES)
            .await
            .unwrap_or_default();
        let body = String::from_utf8_lossy(&body_bytes);
        Err(format_s3_error("测试连接失败", status, &body))
    }

    /// 获取对象内容；对象不存在（404）时返回 `Ok(None)`。
    pub async fn get_object(&self, filename: &str) -> Result<Option<Vec<u8>>, String> {
        let key = self.object_key(filename);
        let (url, canonical_uri) = self.build_object_url(&key)?;
        let resp = self
            .sign_and_build(Method::GET, url, &canonical_uri, "", b"", None)
            .send()
            .await
            .map_err(|e| format!("下载 S3 对象 {} 失败: {}", key, e.without_url()))?;

        let status = resp.status();
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            let body_bytes = read_s3_bytes_bounded(resp, MAX_S3_ERROR_BYTES)
                .await
                .unwrap_or_default();
            let body = String::from_utf8_lossy(&body_bytes);
            return Err(format_s3_error(
                &format!("下载 {} 失败", filename),
                status,
                &body,
            ));
        }
        let bytes = read_s3_bytes_bounded(resp, MAX_S3_OBJECT_BYTES).await?;
        Ok(Some(bytes))
    }

    /// 上传或覆盖对象。
    pub async fn put_object(
        &self,
        filename: &str,
        body: Vec<u8>,
        content_type: &str,
    ) -> Result<(), String> {
        let key = self.object_key(filename);
        let (url, canonical_uri) = self.build_object_url(&key)?;
        let resp = self
            .sign_and_build(
                Method::PUT,
                url,
                &canonical_uri,
                "",
                &body,
                Some(content_type),
            )
            .body(body)
            .send()
            .await
            .map_err(|e| format!("上传 S3 对象 {} 失败: {}", key, e.without_url()))?;

        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let err_bytes = read_s3_bytes_bounded(resp, MAX_S3_ERROR_BYTES)
            .await
            .unwrap_or_default();
        let err_body = String::from_utf8_lossy(&err_bytes);
        Err(format_s3_error(
            &format!("上传 {} 失败", filename),
            status,
            &err_body,
        ))
    }
}

fn validate_bucket_name(bucket: &str) -> Result<(), String> {
    if bucket.is_empty() {
        return Err("请填写存储桶 (Bucket)".into());
    }
    if bucket.len() > 63
        || bucket.starts_with('.')
        || bucket.ends_with('.')
        || bucket.starts_with('-')
        || bucket.ends_with('-')
        || bucket.contains("..")
        || !bucket
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-'))
    {
        return Err(format!("存储桶名称无效: {}", bucket));
    }
    Ok(())
}

fn validate_region(region: &str) -> Result<(), String> {
    if region.is_empty() {
        return Ok(());
    }
    if !region
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
    {
        return Err(format!("Region 格式无效: {}", region));
    }
    Ok(())
}

fn validate_prefix_segment(raw: &str, label: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.contains('\\') || trimmed.contains('\0') || trimmed.contains("//") {
        return Err(format!("非法的 {} 路径: {}", label, raw));
    }
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." || seg.chars().any(|c| c.is_control()) {
            return Err(format!("非法的 {} 路径: {}", label, raw));
        }
    }
    Ok(trimmed.to_string())
}

fn normalize_prefix_checked(root_dir: &str, profile: &str) -> Result<String, String> {
    let root = validate_prefix_segment(root_dir, "根目录")?;
    let prof = validate_prefix_segment(profile, "配置名")?;
    Ok(match (root.is_empty(), prof.is_empty()) {
        (true, true) => String::new(),
        (false, true) => root,
        (true, false) => prof,
        (false, false) => format!("{}/{}", root, prof),
    })
}

async fn read_s3_bytes_bounded(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err("S3 响应内容超出安全大小限制".into());
        }
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("读取 S3 响应内容失败: {}", e.without_url()))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err("S3 响应内容超出安全大小限制".into());
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

#[allow(dead_code)]
pub fn normalize_prefix(root_dir: &str, profile: &str) -> String {
    let root = root_dir.trim().trim_matches('/');
    let prof = profile.trim().trim_matches('/');
    match (root.is_empty(), prof.is_empty()) {
        (true, true) => String::new(),
        (false, true) => root.to_string(),
        (true, false) => prof.to_string(),
        (false, false) => format!("{}/{}", root, prof),
    }
}

fn resolve_target_endpoint(cfg: &ResolvedS3Config) -> Result<TargetEndpoint, String> {
    let bucket = cfg.bucket.trim().to_string();
    let region = cfg.region.trim();
    let raw_ep = cfg.endpoint.trim();

    if raw_ep.is_empty() {
        let r = if region.is_empty() { "us-east-1" } else { region };
        let url_str = format!("https://{}.s3.{}.amazonaws.com", bucket, r);
        let base_url = Url::parse(&url_str).map_err(|e| format!("S3 地址无效: {}", e))?;
        let host_header = format_host_header(&base_url)?;
        return Ok(TargetEndpoint {
            base_url,
            host_header,
            virtual_hosted: true,
            bucket,
        });
    }

    let with_scheme = if raw_ep.contains("://") {
        raw_ep.to_string()
    } else {
        format!("https://{}", raw_ep)
    };
    let parsed = Url::parse(with_scheme.trim_end_matches('/'))
        .map_err(|e| format!("Endpoint 格式无效: {}", e))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Endpoint 不允许包含凭据".into());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "Endpoint 缺少主机名".to_string())?;
    // Internal S3-compatible servers (MinIO on the LAN, self-hosted gateways)
    // are legitimate targets: https works anywhere and plain http is allowed
    // for local/private hosts, while public endpoints must use https.
    if parsed.scheme() != "https"
        && !(parsed.scheme() == "http" && crate::net_guard::is_local_network_host(host))
    {
        return Err("S3 Endpoint 必须使用 https://（内网或本地地址允许 http://）".into());
    }
    let host_lower = host.to_ascii_lowercase();
    let bucket_prefix = format!("{}.", bucket.to_ascii_lowercase());

    if let Some(rest) = host_lower.strip_prefix(&bucket_prefix) {
        let known_cloud = rest.starts_with("s3.")
            || rest.ends_with(".amazonaws.com")
            || rest.ends_with(".myqcloud.com")
            || rest.ends_with(".aliyuncs.com")
            || rest.ends_with(".r2.cloudflarestorage.com")
            || rest.ends_with(".backblazeb2.com")
            || rest.ends_with(".digitaloceanspaces.com")
            || rest.ends_with(".wasabisys.com");
        let many_labels = rest.matches('.').count() >= 2;
        if known_cloud || many_labels {
            let base_url = origin_url(&parsed, host)?;
            let host_header = format_host_header(&base_url)?;
            return Ok(TargetEndpoint {
                base_url,
                host_header,
                virtual_hosted: true,
                bucket,
            });
        }
    }

    if host_lower.ends_with(".myqcloud.com") || host_lower.ends_with(".aliyuncs.com") {
        let vhost = format!("{}.{}", bucket, host);
        let base_url = origin_url(&parsed, &vhost)?;
        let host_header = format_host_header(&base_url)?;
        return Ok(TargetEndpoint {
            base_url,
            host_header,
            virtual_hosted: true,
            bucket,
        });
    }

    let base_url = origin_url(&parsed, host)?;
    let host_header = format_host_header(&base_url)?;
    Ok(TargetEndpoint {
        base_url,
        host_header,
        virtual_hosted: false,
        bucket,
    })
}

fn origin_url(parsed: &Url, host: &str) -> Result<Url, String> {
    let origin = match parsed.port() {
        Some(port) => format!("{}://{}:{}", parsed.scheme(), host, port),
        None => format!("{}://{}", parsed.scheme(), host),
    };
    Url::parse(&origin).map_err(|e| format!("Endpoint 主机格式无效: {}", e))
}

fn format_host_header(url: &Url) -> Result<String, String> {
    let host = url
        .host_str()
        .ok_or_else(|| "URL 缺少主机名".to_string())?;
    Ok(match url.port() {
        Some(port) => format!("{}:{}", host, port),
        None => host.to_string(),
    })
}

#[allow(clippy::too_many_arguments)]
fn sign_sigv4(
    method: &str,
    canonical_uri: &str,
    canonical_query: &str,
    host_header: &str,
    amz_date: &str,
    date_stamp: &str,
    region: &str,
    access_key: &str,
    secret_key: &str,
    payload_hash: &str,
) -> String {
    let canonical_headers = format!(
        "host:{}\nx-amz-content-sha256:{}\nx-amz-date:{}\n",
        host_header, payload_hash, amz_date
    );
    let signed_headers = "host;x-amz-content-sha256;x-amz-date";
    let canonical_request = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        method, canonical_uri, canonical_query, canonical_headers, signed_headers, payload_hash
    );

    let scope = format!("{}/{}/s3/aws4_request", date_stamp, region);
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{}\n{}\n{}",
        amz_date,
        scope,
        sha256_hex(canonical_request.as_bytes())
    );

    let k_date = hmac_sha256(format!("AWS4{}", secret_key).as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, b"s3");
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let signature = hex_lower(&hmac_sha256(&k_signing, string_to_sign.as_bytes()));

    format!(
        "AWS4-HMAC-SHA256 Credential={}/{}, SignedHeaders={}, Signature={}",
        access_key, scope, signed_headers, signature
    )
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC accepts any key size");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_lower(&hasher.finalize())
}

fn hex_lower(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn aws_uri_encode(input: &str, encode_slash: bool) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for &b in input.as_bytes() {
        let is_unreserved = matches!(
            b,
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~'
        );
        if is_unreserved || (!encode_slash && b == b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{}>", tag);
    let close = format!("</{}>", tag);
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].trim().to_string())
}

fn format_s3_error(prefix: &str, status: StatusCode, body: &str) -> String {
    let code = extract_xml_tag(body, "Code").unwrap_or_default();
    let msg = extract_xml_tag(body, "Message").unwrap_or_default();
    match (code.is_empty(), msg.is_empty()) {
        (false, false) => format!("{} (HTTP {}: {} - {})", prefix, status.as_u16(), code, msg),
        (false, true) => format!("{} (HTTP {}: {})", prefix, status.as_u16(), code),
        (true, false) => format!("{} (HTTP {}: {})", prefix, status.as_u16(), msg),
        (true, true) => format!("{} (HTTP {})", prefix, status.as_u16()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn sample_cfg(endpoint: &str) -> ResolvedS3Config {
        ResolvedS3Config {
            region: "ap-chengdu".into(),
            bucket: "cc-switch-1253774131".into(),
            access_key_id: "AKIDTEST123".into(),
            secret_access_key: "SKTEST456".into(),
            endpoint: endpoint.into(),
            root_dir: "cc-switch-sync".into(),
            profile: "default".into(),
        }
    }

    #[test]
    fn resolves_tencent_cos_with_and_without_bucket_in_endpoint() {
        // 截图样式：Endpoint 已带 Bucket
        let c1 = S3Client::new(sample_cfg(
            "https://cc-switch-1253774131.cos.ap-chengdu.myqcloud.com",
        ))
        .unwrap();
        let (u1, cu1) = c1.build_object_url(&c1.object_key("meta.json")).unwrap();
        assert_eq!(
            u1.as_str(),
            "https://cc-switch-1253774131.cos.ap-chengdu.myqcloud.com/cc-switch-sync/default/meta.json"
        );
        assert_eq!(cu1, "/cc-switch-sync/default/meta.json");

        // 通用 COS Endpoint：自动拼入 Bucket 形成 virtual-hosted
        let c2 = S3Client::new(sample_cfg("https://cos.ap-chengdu.myqcloud.com")).unwrap();
        let (u2, _) = c2.build_object_url(&c2.object_key("backup.json")).unwrap();
        assert_eq!(
            u2.as_str(),
            "https://cc-switch-1253774131.cos.ap-chengdu.myqcloud.com/cc-switch-sync/default/backup.json"
        );

        // 阿里云 OSS 通用 Endpoint：自动拼入 Bucket 形成 virtual-hosted
        let c_oss = S3Client::new(sample_cfg("https://oss-cn-hangzhou.aliyuncs.com")).unwrap();
        let (u_oss, _) = c_oss.build_object_url(&c_oss.object_key("meta.json")).unwrap();
        assert_eq!(
            u_oss.as_str(),
            "https://cc-switch-1253774131.oss-cn-hangzhou.aliyuncs.com/cc-switch-sync/default/meta.json"
        );

        // 留空 Endpoint：默认 AWS S3
        let c3 = S3Client::new(sample_cfg("")).unwrap();
        let (u3, _) = c3.build_object_url(&c3.object_key("meta.json")).unwrap();
        assert_eq!(
            u3.as_str(),
            "https://cc-switch-1253774131.s3.ap-chengdu.amazonaws.com/cc-switch-sync/default/meta.json"
        );
    }

    #[test]
    fn resolves_custom_minio_path_style_with_port() {
        let mut cfg = sample_cfg("http://127.0.0.1:9000/");
        cfg.bucket = "my-bucket".into();
        let client = S3Client::new(cfg).unwrap();
        let (u, cu) = client
            .build_object_url(&client.object_key("meta.json"))
            .unwrap();
        assert_eq!(
            u.as_str(),
            "http://127.0.0.1:9000/my-bucket/cc-switch-sync/default/meta.json"
        );
        assert_eq!(cu, "/my-bucket/cc-switch-sync/default/meta.json");
        assert_eq!(client.target.host_header, "127.0.0.1:9000");
    }

    #[test]
    fn sigv4_signature_is_deterministic() {
        let auth = sign_sigv4(
            "GET",
            "/my-bucket/test.json",
            "",
            "127.0.0.1:9000",
            "20261212T013827Z",
            "20261212",
            "ap-chengdu",
            "AKIDTEST",
            "SKTEST",
            &sha256_hex(b""),
        );
        assert!(auth.starts_with(
            "AWS4-HMAC-SHA256 Credential=AKIDTEST/20261212/ap-chengdu/s3/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature="
        ));
        assert_eq!(auth.split("Signature=").nth(1).unwrap().len(), 64);
    }

    #[tokio::test]
    async fn mock_s3_server_roundtrip() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let store = std::sync::Arc::new(std::sync::Mutex::new(
            std::collections::HashMap::<String, Vec<u8>>::new(),
        ));
        let store_srv = store.clone();

        let srv = tokio::spawn(async move {
            for _ in 0..4 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = vec![0u8; 8192];
                let n = sock.read(&mut buf).await.unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let mut lines = req.lines();
                let first = lines.next().unwrap_or("");
                let parts: Vec<&str> = first.split_whitespace().collect();
                let method = parts.first().copied().unwrap_or("");
                let target = parts.get(1).copied().unwrap_or("");
                let path = target.split('?').next().unwrap_or(target);

                let has_auth = req.to_ascii_lowercase().contains("authorization: aws4-hmac-sha256");
                assert!(has_auth, "request missing SigV4 authorization");

                let body_idx = req.find("\r\n\r\n").map(|i| i + 4).unwrap_or(n);
                let body_bytes = &buf[body_idx..n];

                let resp = if target.contains("list-type=2") {
                    b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}".to_vec()
                } else if method == "PUT" {
                    store_srv
                        .lock()
                        .unwrap()
                        .insert(path.to_string(), body_bytes.to_vec());
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n".to_vec()
                } else if method == "GET" {
                    match store_srv.lock().unwrap().get(path).cloned() {
                        Some(data) => {
                            let mut r = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                                data.len()
                            )
                            .into_bytes();
                            r.extend_from_slice(&data);
                            r
                        }
                        None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".to_vec(),
                    }
                } else {
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n".to_vec()
                };
                sock.write_all(&resp).await.unwrap();
            }
        });

        let mut cfg = sample_cfg(&format!("http://{}", addr));
        cfg.bucket = "bkt".into();
        let client = S3Client::new(cfg).unwrap();

        client.test_connection().await.unwrap();
        assert!(client.get_object("meta.json").await.unwrap().is_none());
        client
            .put_object("meta.json", b"{\"ok\":true}".to_vec(), "application/json")
            .await
            .unwrap();
        let got = client.get_object("meta.json").await.unwrap().unwrap();
        assert_eq!(got, b"{\"ok\":true}");

        srv.await.unwrap();
    }
}
