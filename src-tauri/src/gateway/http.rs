use std::collections::HashSet;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub struct ParsedHttpRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub host: Option<String>,
    pub origin: Option<String>,
    pub content_type: Option<String>,
    pub auth_token: Option<String>,
}

const EXCLUDED_FORWARD_HEADERS: &[&str] = &[
    "authorization",
    "connection",
    "content-length",
    "content-type",
    "cookie",
    "host",
    "keep-alive",
    "proxy-authorization",
    "proxy-authenticate",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "x-api-key",
    "x-goog-api-key",
];

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

const MAX_HEADER_BYTES: usize = 256 * 1024;
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
const HEADER_DEADLINE: Duration = Duration::from_secs(15);
const BODY_DEADLINE: Duration = Duration::from_secs(120);
const READ_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
enum BodyFraming {
    ContentLength(usize),
    Chunked,
}

/// Parsed request head (line + headers) plus any body bytes that arrived in the
/// same read. Security preflight runs on this before the body is read.
pub struct HttpHead {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub host: Option<String>,
    pub origin: Option<String>,
    pub content_type: Option<String>,
    pub auth_token: Option<String>,
    framing: BodyFraming,
    expect_continue: bool,
    prebuffered: Vec<u8>,
}

impl HttpHead {
    /// True when the request framing declares a non-empty body.
    pub fn declares_body(&self) -> bool {
        match self.framing {
            BodyFraming::ContentLength(n) => n > 0,
            BodyFraming::Chunked => true,
        }
    }

    pub fn into_request(self, body: Vec<u8>) -> ParsedHttpRequest {
        ParsedHttpRequest {
            method: self.method,
            path: self.path,
            headers: self.headers,
            body,
            host: self.host,
            origin: self.origin,
            content_type: self.content_type,
            auth_token: self.auth_token,
        }
    }
}

enum ChunkState {
    SizeLine,
    Data(usize),
    DataCrlf,
    Trailers,
    Done,
}

struct IncrementalChunkDecoder {
    state: ChunkState,
    cursor: usize,
    out: Vec<u8>,
}

impl IncrementalChunkDecoder {
    fn new() -> Self {
        Self {
            state: ChunkState::SizeLine,
            cursor: 0,
            out: Vec::new(),
        }
    }

    /// Feed newly buffered body bytes incrementally in O(N) total time.
    /// Returns `Ok(true)` when the terminal chunk and CRLF/trailers are complete.
    fn advance(&mut self, buf: &[u8]) -> Result<bool, ()> {
        loop {
            match self.state {
                ChunkState::SizeLine => {
                    let slice = &buf[self.cursor..];
                    let Some(crlf) = find_subsequence(slice, b"\r\n") else {
                        return Ok(false);
                    };
                    let size_line = std::str::from_utf8(&slice[..crlf]).map_err(|_| ())?;
                    let size_hex = size_line.split(';').next().unwrap_or("").trim();
                    if size_hex.is_empty() || !size_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return Err(());
                    }
                    let size = usize::from_str_radix(size_hex, 16).map_err(|_| ())?;
                    self.cursor = self.cursor.checked_add(crlf).and_then(|v| v.checked_add(2)).ok_or(())?;
                    if size == 0 {
                        self.state = ChunkState::Trailers;
                    } else {
                        if self.out.len().saturating_add(size) > MAX_BODY_BYTES {
                            return Err(());
                        }
                        self.state = ChunkState::Data(size);
                    }
                }
                ChunkState::Data(remaining) => {
                    let avail = buf.len().saturating_sub(self.cursor);
                    if avail < remaining {
                        return Ok(false);
                    }
                    let end = self.cursor.checked_add(remaining).ok_or(())?;
                    self.out.extend_from_slice(&buf[self.cursor..end]);
                    self.cursor = end;
                    self.state = ChunkState::DataCrlf;
                }
                ChunkState::DataCrlf => {
                    let avail = buf.len().saturating_sub(self.cursor);
                    if avail < 2 {
                        return Ok(false);
                    }
                    if &buf[self.cursor..self.cursor + 2] != b"\r\n" {
                        return Err(());
                    }
                    self.cursor += 2;
                    self.state = ChunkState::SizeLine;
                }
                ChunkState::Trailers => {
                    let tail = &buf[self.cursor..];
                    if tail.starts_with(b"\r\n") {
                        self.cursor += 2;
                        self.state = ChunkState::Done;
                        return Ok(true);
                    }
                    if let Some(pos) = find_subsequence(tail, b"\r\n\r\n") {
                        self.cursor += pos + 4;
                        self.state = ChunkState::Done;
                        return Ok(true);
                    }
                    return Ok(false);
                }
                ChunkState::Done => return Ok(true),
            }
        }
    }
}

/// Read and parse only the request line + headers. Callers validate Host/Origin/
/// Content-Type/auth on the returned head before reading any body bytes.
pub async fn read_head(socket: &mut tokio::net::TcpStream) -> Option<HttpHead> {
    let mut buf = Vec::new();
    let deadline = Instant::now() + HEADER_DEADLINE;
    loop {
        if let Some(pos) = find_subsequence(&buf, b"\r\n\r\n") {
            let fields = parse_head_block(&buf[..pos])?;
            if buf.len() - (pos + 4) > MAX_BODY_BYTES {
                return None;
            }
            return Some(HttpHead {
                method: fields.method,
                path: fields.path,
                headers: fields.headers,
                host: fields.host,
                origin: fields.origin,
                content_type: fields.content_type,
                auth_token: fields.auth_token,
                framing: fields.framing,
                expect_continue: fields.expect_continue,
                prebuffered: buf[pos + 4..].to_vec(),
            });
        }
        if buf.len() > MAX_HEADER_BYTES {
            return None;
        }
        let now = Instant::now();
        if now >= deadline {
            return None;
        }
        let wait_dur = (deadline - now).min(READ_IDLE_TIMEOUT);
        let mut chunk = [0u8; 8192];
        let n = match tokio::time::timeout(wait_dur, socket.read(&mut chunk)).await {
            Ok(Ok(0)) => return None,
            Ok(Ok(n)) => n,
            _ => return None,
        };
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// Read the request body according to the framing parsed in [`read_head`].
pub async fn read_body(socket: &mut tokio::net::TcpStream, head: &HttpHead) -> Option<Vec<u8>> {
    let deadline = Instant::now() + BODY_DEADLINE;
    if head.expect_continue {
        let _ = socket.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await;
        let _ = socket.flush().await;
    }
    match head.framing {
        BodyFraming::ContentLength(need) => {
            let mut body = head.prebuffered.clone();
            if body.len() >= need {
                body.truncate(need);
                return Some(body);
            }
            while body.len() < need {
                let now = Instant::now();
                if now >= deadline {
                    return None;
                }
                let wait_dur = (deadline - now).min(READ_IDLE_TIMEOUT);
                let mut chunk = [0u8; 8192];
                let n = match tokio::time::timeout(wait_dur, socket.read(&mut chunk)).await {
                    Ok(Ok(0)) => break,
                    Ok(Ok(n)) => n,
                    _ => return None,
                };
                let take = n.min(need - body.len());
                body.extend_from_slice(&chunk[..take]);
            }
            if body.len() >= need {
                body.truncate(need);
                Some(body)
            } else {
                None
            }
        }
        BodyFraming::Chunked => {
            let mut decoder = IncrementalChunkDecoder::new();
            let mut raw = head.prebuffered.clone();
            loop {
                match decoder.advance(&raw) {
                    Ok(true) => return Some(decoder.out),
                    Ok(false) => {}
                    Err(()) => return None,
                }
                // Bound raw chunked bytes (framing overhead included) to avoid
                // unbounded buffering of tiny chunks or trailers.
                if raw.len() > MAX_BODY_BYTES.saturating_mul(2) {
                    return None;
                }
                let now = Instant::now();
                if now >= deadline {
                    return None;
                }
                let wait_dur = (deadline - now).min(READ_IDLE_TIMEOUT);
                let mut chunk = [0u8; 8192];
                let n = match tokio::time::timeout(wait_dur, socket.read(&mut chunk)).await {
                    Ok(Ok(0)) => return None,
                    Ok(Ok(n)) => n,
                    _ => return None,
                };
                raw.extend_from_slice(&chunk[..n]);
            }
        }
    }
}

/// Read a complete HTTP/1.1 request (head + body) from a TCP stream, supporting
/// both `Content-Length` and incremental `Transfer-Encoding: chunked` bodies.
#[cfg_attr(not(test), allow(dead_code))]
pub async fn read_http_request(socket: &mut tokio::net::TcpStream) -> Option<ParsedHttpRequest> {
    let head = read_head(socket).await?;
    let body = read_body(socket, &head).await?;
    Some(head.into_request(body))
}

struct ParsedHeadFields {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    host: Option<String>,
    origin: Option<String>,
    content_type: Option<String>,
    auth_token: Option<String>,
    framing: BodyFraming,
    expect_continue: bool,
}

fn parse_head_block(head_bytes: &[u8]) -> Option<ParsedHeadFields> {
    let head = std::str::from_utf8(head_bytes).ok()?;
    // Reject bare LF/CR inside header block (RFC 9112 smuggling defense).
    for line in head.split("\r\n") {
        if line.contains('\n') || line.contains('\r') {
            return None;
        }
    }
    let mut content_length: Option<usize> = None;
    let mut is_chunked = false;
    let mut expect_continue = false;
    for line in head.split("\r\n").skip(1) {
        let (k, v) = line.split_once(':')?;
        if k.is_empty() || k.bytes().any(|b| b.is_ascii_whitespace()) {
            return None;
        }
        let k_low = k.to_ascii_lowercase();
        let v_trim = v.trim();
        if k_low == "content-length" {
            if content_length.is_some() {
                return None;
            }
            match v_trim.parse::<usize>() {
                Ok(n) if n <= MAX_BODY_BYTES => content_length = Some(n),
                _ => return None,
            }
        } else if k_low == "transfer-encoding" {
            if is_chunked {
                return None;
            }
            if v_trim.eq_ignore_ascii_case("chunked") {
                is_chunked = true;
            } else {
                return None;
            }
        } else if k_low == "expect" && v_trim.eq_ignore_ascii_case("100-continue") {
            expect_continue = true;
        }
    }
    // Reject ambiguous CL + TE framing (RFC 9112 §6.1).
    if is_chunked && content_length.is_some() {
        return None;
    }
    let framing = if is_chunked {
        BodyFraming::Chunked
    } else {
        BodyFraming::ContentLength(content_length.unwrap_or(0))
    };

    let mut lines = head.split("\r\n");
    let first = lines.next()?.trim();
    let parts: Vec<&str> = first.split_whitespace().collect();
    if parts.len() < 2 {
        return None;
    }
    let method = parts[0].to_string();
    let path = parts[1].to_string();

    let mut raw_headers: Vec<(String, String)> = Vec::new();
    let mut dynamic_hop: HashSet<String> = HashSet::new();
    let mut host: Option<String> = None;
    let mut origin: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut auth_token: Option<String> = None;

    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let name = k.to_ascii_lowercase();
            let val = v.trim().to_string();
            match name.as_str() {
                "connection" => {
                    for tok in val.split(',') {
                        let t = tok.trim().to_ascii_lowercase();
                        if !t.is_empty() {
                            dynamic_hop.insert(t);
                        }
                    }
                }
                "host" => {
                    if host.is_some() {
                        return None;
                    }
                    host = Some(val.clone());
                }
                "origin" => {
                    if origin.is_some() {
                        return None;
                    }
                    origin = Some(val.clone());
                }
                "content-type" => {
                    if content_type.is_some() {
                        return None;
                    }
                    content_type = Some(val.clone());
                }
                "authorization" if auth_token.is_none() => {
                    auth_token = extract_bearer_or_raw(&val);
                }
                "x-api-key" | "x-goog-api-key" if auth_token.is_none() => {
                    let trimmed = val.trim();
                    if !trimmed.is_empty() {
                        auth_token = Some(trimmed.to_string());
                    }
                }
                _ => {}
            }
            raw_headers.push((name, val));
        }
    }

    let headers = raw_headers
        .into_iter()
        .filter(|(name, _)| {
            !EXCLUDED_FORWARD_HEADERS.contains(&name.as_str()) && !dynamic_hop.contains(name)
        })
        .collect();

    Some(ParsedHeadFields {
        method,
        path,
        headers,
        host,
        origin,
        content_type,
        auth_token,
        framing,
        expect_continue,
    })
}

fn extract_bearer_or_raw(val: &str) -> Option<String> {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed
        .as_bytes()
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"bearer "))
    {
        let tok = trimmed[7..].trim();
        if tok.is_empty() {
            None
        } else {
            Some(tok.to_string())
        }
    } else {
        Some(trimmed.to_string())
    }
}

/// Attempt to decode an HTTP/1.1 chunked body. Returns `Some(bytes)` once the terminal `0\r\n\r\n` chunk is present.
#[cfg(test)]
pub fn try_decode_chunked(raw: &[u8]) -> Option<Vec<u8>> {
    let mut dec = IncrementalChunkDecoder::new();
    match dec.advance(raw) {
        Ok(true) => Some(dec.out),
        _ => None,
    }
}

pub fn status_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        _ if status >= 400 => "Error",
        _ => "OK",
    }
}

pub async fn write_simple(
    socket: &mut tokio::net::TcpStream,
    status: u16,
    body: &[u8],
    content_type: &str,
) {
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        status,
        status_phrase(status),
        content_type,
        body.len()
    );
    let _ = socket.write_all(head.as_bytes()).await;
    let _ = socket.write_all(body).await;
    let _ = socket.flush().await;
    let _ = socket.shutdown().await;
}

pub async fn write_chunked_head(
    socket: &mut tokio::net::TcpStream,
    status: u16,
    content_type: &str,
) {
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        status,
        status_phrase(status),
        content_type
    );
    let _ = socket.write_all(head.as_bytes()).await;
}

pub async fn write_chunk(socket: &mut tokio::net::TcpStream, data: &[u8]) -> bool {
    if data.is_empty() {
        return true;
    }
    let framed = format!("{:x}\r\n", data.len());
    if socket.write_all(framed.as_bytes()).await.is_err() {
        return false;
    }
    if socket.write_all(data).await.is_err() {
        return false;
    }
    socket.write_all(b"\r\n").await.is_ok()
}

pub async fn finish_chunked(socket: &mut tokio::net::TcpStream) {
    let _ = socket.write_all(b"0\r\n\r\n").await;
    let _ = socket.flush().await;
    let _ = socket.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_decoder_validates_terminal_crlf_and_trailers() {
        assert_eq!(try_decode_chunked(b"5\r\nhello\r\n0\r\n\r\n"), Some(b"hello".to_vec()));
        assert_eq!(
            try_decode_chunked(b"5\r\nhello\r\n0\r\nX-Trailer: 1\r\n\r\n"),
            Some(b"hello".to_vec())
        );
        assert!(try_decode_chunked(b"5\r\nhello\r\n0\r\nxx").is_none());
        assert!(try_decode_chunked(b"5\r\nhello\r\n0\r\nX-Trailer: 1\r\n").is_none());
    }

    #[tokio::test]
    async fn read_http_request_rejects_invalid_content_length() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            read_http_request(&mut sock).await
        });
        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        client
            .write_all(b"POST /v1/messages HTTP/1.1\r\nHost: localhost\r\nContent-Length: abc\r\n\r\n{}")
            .await
            .unwrap();
        drop(client);
        assert!(srv.await.unwrap().is_none());
    }

    #[tokio::test]
    async fn read_http_request_rejects_smuggling_and_strips_dynamic_hop_headers() {
        async fn parse_raw(raw: &'static [u8]) -> Option<ParsedHttpRequest> {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let srv = tokio::spawn(async move {
                let (mut sock, _) = listener.accept().await.unwrap();
                read_http_request(&mut sock).await
            });
            let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
            client.write_all(raw).await.unwrap();
            drop(client);
            srv.await.unwrap()
        }

        // Reject CL + TE
        assert!(parse_raw(
            b"POST /v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
        ).await.is_none());

        // Reject duplicate Content-Length
        assert!(parse_raw(
            b"POST /v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\nContent-Length: 2\r\n\r\n{}"
        ).await.is_none());

        // Reject bare LF inside header block
        assert!(parse_raw(
            b"POST /v1/messages HTTP/1.1\r\nHost: 127.0.0.1\nX-Injected: 1\r\n\r\n"
        ).await.is_none());

        // Reject bad chunk data terminator (not CRLF)
        assert!(try_decode_chunked(b"5\r\nhelloXX0\r\n\r\n").is_none());

        // Strip dynamic hop-by-hop header listed in Connection
        let req = parse_raw(
            b"GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close, X-Custom-Hop\r\nX-Custom-Hop: drop\r\nX-Keep: ok\r\nAuthorization: Bearer tok-123\r\n\r\n"
        ).await.expect("valid request");
        assert_eq!(req.auth_token.as_deref(), Some("tok-123"));
        assert!(!req.headers.iter().any(|(k, _)| k == "x-custom-hop"));
        assert!(req.headers.iter().any(|(k, v)| k == "x-keep" && v == "ok"));
    }
}
