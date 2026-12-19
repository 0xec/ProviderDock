use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub struct ParsedHttpRequest {
    pub method: String,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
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
];

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

const MAX_HEADER_BYTES: usize = 256 * 1024;
const MAX_BODY_BYTES: usize = 64 * 1024 * 1024;
const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Read an HTTP/1.1 request from a TCP stream, supporting both `Content-Length`
/// and `Transfer-Encoding: chunked` request bodies.
pub async fn read_http_request(socket: &mut tokio::net::TcpStream) -> Option<ParsedHttpRequest> {
    let mut buf = Vec::new();
    let mut header_end = None;
    let mut content_length = 0usize;
    let mut is_chunked = false;

    loop {
        if let Some(pos) = header_end {
            let body_slice = &buf[pos + 4..];
            if body_slice.len() > MAX_BODY_BYTES {
                return None;
            }
            if is_chunked {
                if let Some(decoded) = try_decode_chunked(body_slice) {
                    return build_request(&buf[..pos], decoded);
                }
            } else if body_slice.len() >= content_length {
                return build_request(&buf[..pos], body_slice[..content_length].to_vec());
            }
        } else if buf.len() > MAX_HEADER_BYTES {
            return None;
        }

        let mut chunk = [0u8; 8192];
        let n = match tokio::time::timeout(READ_TIMEOUT, socket.read(&mut chunk)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => n,
            _ => return None,
        };
        buf.extend_from_slice(&chunk[..n]);

        if header_end.is_none() {
            if let Some(pos) = find_subsequence(&buf, b"\r\n\r\n") {
                header_end = Some(pos);
                let mut expect_continue = false;
                let head = String::from_utf8_lossy(&buf[..pos]);
                for line in head.split('\n').skip(1) {
                    if let Some((k, v)) = line.split_once(':') {
                        let k_low = k.trim().to_lowercase();
                        let v_trim = v.trim();
                        if k_low == "content-length" {
                            match v_trim.parse::<usize>() {
                                Ok(n) if n <= MAX_BODY_BYTES => content_length = n,
                                _ => return None,
                            }
                        } else if k_low == "transfer-encoding"
                            && v_trim.to_lowercase().contains("chunked")
                        {
                            is_chunked = true;
                        } else if k_low == "expect"
                            && v_trim.eq_ignore_ascii_case("100-continue")
                        {
                            expect_continue = true;
                        }
                    }
                }
                if expect_continue {
                    let _ = socket.write_all(b"HTTP/1.1 100 Continue\r\n\r\n").await;
                    let _ = socket.flush().await;
                }
            }
        }
    }

    // Premature EOF: only accept if the full request body was received.
    let pos = header_end?;
    let body_slice = &buf[pos + 4..];
    if is_chunked {
        let decoded = try_decode_chunked(body_slice)?;
        build_request(&buf[..pos], decoded)
    } else if body_slice.len() >= content_length {
        build_request(&buf[..pos], body_slice[..content_length].to_vec())
    } else {
        None
    }
}

fn build_request(head_bytes: &[u8], body: Vec<u8>) -> Option<ParsedHttpRequest> {
    let head = String::from_utf8_lossy(head_bytes);
    let mut lines = head.split('\n');
    let first = lines.next()?.trim();
    let parts: Vec<&str> = first.split_whitespace().collect();
    if parts.len() < 2 {
        return None;
    }
    let method = parts[0].to_string();
    let path = parts[1].to_string();

    let mut headers = vec![];
    for line in lines {
        let line = line.trim();
        if let Some((k, v)) = line.split_once(':') {
            let name = k.trim().to_lowercase();
            if EXCLUDED_FORWARD_HEADERS.contains(&name.as_str()) {
                continue;
            }
            headers.push((name, v.trim().to_string()));
        }
    }

    Some(ParsedHttpRequest {
        method,
        path,
        headers,
        body,
    })
}

/// Attempt to decode an HTTP/1.1 chunked body. Returns `Some(bytes)` once the terminal `0\r\n\r\n` chunk is present.
pub fn try_decode_chunked(raw: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        let crlf = find_subsequence(&raw[i..], b"\r\n")?;
        let size_line = String::from_utf8_lossy(&raw[i..i + crlf]);
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16).ok()?;
        i = i.checked_add(crlf)?.checked_add(2)?;
        if size == 0 {
            // Ensure trailing CRLF (or trailers ending in CRLFCRLF) is received.
            let tail = raw.get(i..)?;
            if tail.starts_with(b"\r\n") || find_subsequence(tail, b"\r\n\r\n").is_some() {
                return Some(out);
            }
            return None;
        }
        let end = i.checked_add(size)?;
        let next = end.checked_add(2)?;
        if raw.len() < next {
            return None;
        }
        if out.len().saturating_add(size) > MAX_BODY_BYTES {
            return None;
        }
        out.extend_from_slice(&raw[i..end]);
        i = next;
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
}
