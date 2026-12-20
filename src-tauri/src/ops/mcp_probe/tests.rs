use super::probe_mcp_server_with_timeout;
use serde_json::json;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[cfg(unix)]
#[tokio::test]
async fn stdio_probe_succeeds_with_initialize_and_skips_noise() {
    let entry = json!({
        "transport": "/bin/sh -c 'read line; echo \"startup log line\"; echo \"{\\\"jsonrpc\\\":\\\"2.0\\\",\\\"id\\\":1,\\\"result\\\":{\\\"protocolVersion\\\":\\\"2025-03-26\\\",\\\"capabilities\\\":{},\\\"serverInfo\\\":{\\\"name\\\":\\\"mock-stdio\\\",\\\"version\\\":\\\"1.2.3\\\"}}}\"'",
    });
    let res = probe_mcp_server_with_timeout(&entry, Duration::from_secs(5)).await;
    assert!(res.ok, "unexpected failure: {:?}", res);
    assert_eq!(res.server_name.as_deref(), Some("mock-stdio"));
    assert_eq!(res.server_version.as_deref(), Some("1.2.3"));
    assert!(res.message.contains("mock-stdio v1.2.3"));
}

#[tokio::test]
async fn stdio_probe_reports_missing_executable_and_early_exit() {
    let missing = json!({
        "transport": "providerdock-definitely-missing-mcp-bin-xyz --stdio"
    });
    let r1 = probe_mcp_server_with_timeout(&missing, Duration::from_secs(3)).await;
    assert!(!r1.ok);
    assert!(
        r1.message.contains("未找到可执行文件"),
        "msg={}",
        r1.message
    );

    #[cfg(unix)]
    {
        let early = json!({
            "transport": "/bin/sh -c 'echo boom >&2; exit 2'"
        });
        let r2 = probe_mcp_server_with_timeout(&early, Duration::from_secs(3)).await;
        assert!(!r2.ok);
        assert!(
            r2.message.contains("boom") || r2.message.contains("退出"),
            "msg={}",
            r2.message
        );
    }
}

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        let n = stream.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            return String::from_utf8_lossy(&buf).to_string();
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let header_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let content_len = header_str
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < header_end + content_len {
        let n = stream.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    String::from_utf8_lossy(&buf).to_string()
}

#[tokio::test]
async fn remote_probe_streamable_http_json_and_auth_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut sock, _) = listener.accept().await.unwrap();
            let req = read_http_request(&mut sock).await;
            let has_auth = req.lines().any(|l| {
                l.to_ascii_lowercase()
                    .starts_with("authorization: bearer good")
            });
            if has_auth {
                let body = json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "result": {
                        "protocolVersion": "2025-03-26",
                        "serverInfo": { "name": "remote-http", "version": "2.0.0" }
                    }
                })
                .to_string();
                let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                let _ = sock.write_all(resp.as_bytes()).await;
            } else {
                let resp =
                    "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        }
    });

    let ok_entry = json!({
        "transport": format!("http://{}/mcp", addr),
        "headers": { "Authorization": "Bearer good" }
    });
    let ok_res = probe_mcp_server_with_timeout(&ok_entry, Duration::from_secs(5)).await;
    assert!(ok_res.ok, "unexpected failure: {:?}", ok_res);
    assert_eq!(ok_res.server_name.as_deref(), Some("remote-http"));

    let bad_entry = json!({
        "transport": format!("http://{}/mcp", addr),
        "headers": { "Authorization": "Bearer wrong" }
    });
    let bad_res = probe_mcp_server_with_timeout(&bad_entry, Duration::from_secs(5)).await;
    srv.abort();
    assert!(!bad_res.ok);
    assert!(bad_res.message.contains("401"), "msg={}", bad_res.message);
}

#[tokio::test]
async fn remote_probe_streamable_http_sse_stream_succeeds_without_waiting_eof() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (done_tx, done_rx) = tokio::sync::oneshot::channel::<()>();
    let srv = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let _req = read_http_request(&mut sock).await;
        let event_payload = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "serverInfo": { "name": "stream-sse", "version": "0.9.1" }
            }
        })
        .to_string();
        let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\nevent: message\ndata: {}\n\n",
                event_payload
            );
        let _ = sock.write_all(head.as_bytes()).await;
        let _ = sock.flush().await;
        // Deliberately keep socket open until test completes to verify incremental read.
        let _ = done_rx.await;
    });

    let entry = json!({ "transport": format!("http://{}/mcp", addr) });
    let res = probe_mcp_server_with_timeout(&entry, Duration::from_secs(3)).await;
    let _ = done_tx.send(());
    srv.abort();
    assert!(res.ok, "unexpected failure: {:?}", res);
    assert_eq!(res.server_name.as_deref(), Some("stream-sse"));
    assert_eq!(res.server_version.as_deref(), Some("0.9.1"));
}

#[tokio::test]
async fn remote_probe_falls_back_to_legacy_sse_on_405() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();

    let srv = tokio::spawn(async move {
        // 1. Streamable POST -> 405
        let (mut s1, _) = listener.accept().await.unwrap();
        let req1 = read_http_request(&mut s1).await;
        assert!(req1.starts_with("POST "), "req1={}", req1);
        let _ = s1
                .write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
        drop(s1);

        // 2. Legacy SSE GET -> keep open & send endpoint event
        let (mut s_sse, _) = listener.accept().await.unwrap();
        let req2 = read_http_request(&mut s_sse).await;
        assert!(req2.starts_with("GET "), "req2={}", req2);
        let _ = s_sse
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\nevent: endpoint\ndata: /messages?session=1\n\n",
                )
                .await;
        let _ = s_sse.flush().await;

        // 3. POST /messages?session=1 -> 202 Accepted, then emit JSON-RPC on s_sse
        let (mut s_post, _) = listener.accept().await.unwrap();
        let req3 = read_http_request(&mut s_post).await;
        assert!(
            req3.starts_with("POST /messages?session=1"),
            "req3={}",
            req3
        );
        let _ = s_post
            .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        drop(s_post);

        let msg = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": { "serverInfo": { "name": "legacy-sse", "version": "3.1.0" } }
        })
        .to_string();
        let ev = format!("event: message\ndata: {}\n\n", msg);
        let _ = s_sse.write_all(ev.as_bytes()).await;
        let _ = s_sse.flush().await;
        let _ = stop_rx.await;
    });

    let entry = json!({ "transport": format!("http://{}/mcp", addr) });
    let res = probe_mcp_server_with_timeout(&entry, Duration::from_secs(5)).await;
    let _ = stop_tx.send(());
    srv.abort();
    assert!(res.ok, "unexpected failure: {:?}", res);
    assert_eq!(res.server_name.as_deref(), Some("legacy-sse"));
    assert_eq!(res.server_version.as_deref(), Some("3.1.0"));
}

#[test]
fn sse_buffer_preserves_split_utf8_and_handles_crlf() {
    use crate::ops::mcp_transport::SseBuffer;

    // 1. 3-byte & 4-byte UTF-8 split across chunks + CRLF split across chunk boundary
    let mut sse = SseBuffer::default();
    let payload = "event: message\r\ndata: {\"msg\":\"你好世界🚀\"}\r\n\r\n";
    let raw = payload.as_bytes();
    // Find positions inside multi-byte UTF-8 chars and between \r and \n
    let cr_pos = raw.windows(2).position(|w| w == b"\r\n").unwrap();
    let hello_pos = payload.find("好").unwrap() + 1;
    let rocket_pos = payload.find("🚀").unwrap() + 2;

    assert!(sse.push_bytes(&raw[..cr_pos + 1]).unwrap().is_empty());
    assert!(sse
        .push_bytes(&raw[cr_pos + 1..hello_pos])
        .unwrap()
        .is_empty());
    assert!(sse
        .push_bytes(&raw[hello_pos..rocket_pos])
        .unwrap()
        .is_empty());
    let events = sse.push_bytes(&raw[rocket_pos..]).unwrap();
    assert_eq!(
        events,
        vec![(
            "message".to_string(),
            "{\"msg\":\"你好世界🚀\"}".to_string()
        )]
    );

    // 2. Standalone CR line endings + multi-line data + BOM
    let mut sse_cr = SseBuffer::default();
    let cr_payload = "\u{feff}: comment\rdata: line1\rdata:line2\r\r";
    let events_cr = sse_cr.push_bytes(cr_payload.as_bytes()).unwrap();
    assert_eq!(
        events_cr,
        vec![("message".to_string(), "line1\nline2".to_string())]
    );

    // 3. Size limit enforced for single line and multi-line event
    let mut sse_small = SseBuffer::with_max_event_bytes(16);
    assert!(sse_small.push_bytes(b"data: 12345678901234567").is_err());

    let mut sse_multi = SseBuffer::with_max_event_bytes(12);
    assert!(sse_multi.push_bytes(b"data: 123456\n").unwrap().is_empty());
    assert!(sse_multi.push_bytes(b"data: 7890123\n").is_err());
}
