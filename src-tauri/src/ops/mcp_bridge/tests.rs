use super::*;
use crate::agents::mcp_bridge_config::BridgeTransportMode;
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::oneshot;
use reqwest::header::HeaderName;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

async fn read_http_request(stream: &mut tokio::net::TcpStream) -> (String, String) {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            return (String::from_utf8_lossy(&buf).to_string(), String::new());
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
    let body = String::from_utf8_lossy(
        &buf[header_end
            ..header_end.min(buf.len())
                + content_len.min(buf.len().saturating_sub(header_end))],
    )
    .to_string();
    (header_str, body)
}

fn make_config(
    url: String,
    mode: BridgeTransportMode,
    headers: Vec<(&str, &str)>,
) -> BridgeRuntimeConfig {
    let mut hm = HeaderMap::new();
    for (k, v) in headers {
        hm.insert(
            HeaderName::from_bytes(k.as_bytes()).unwrap(),
            HeaderValue::from_str(v).unwrap(),
        );
    }
    BridgeRuntimeConfig {
        url: reqwest::Url::parse(&url).unwrap(),
        mode,
        headers: hm,
    }
}

async fn read_json_line(reader: &mut BufReader<tokio::io::DuplexStream>) -> Value {
    let mut line = String::new();
    let n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
        .await
        .expect("timeout waiting for stdout line")
        .expect("stdout read failed");
    assert!(n > 0, "unexpected EOF waiting for stdout line");
    serde_json::from_str(line.trim())
        .unwrap_or_else(|e| panic!("invalid JSON line `{}`: {}", line, e))
}

#[tokio::test]
async fn bridge_streamable_http_json_and_session_id() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let srv = tokio::spawn(async move {
        // 1. initialize -> returns session id + protocolVersion 2025-03-26
        let (mut s1, _) = listener.accept().await.unwrap();
        let (h1, b1) = read_http_request(&mut s1).await;
        assert!(h1
            .to_ascii_lowercase()
            .contains("authorization: bearer secret-tok"));
        let req1: Value = serde_json::from_str(&b1).unwrap();
        assert_eq!(req1["method"], "initialize");
        let resp1 = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "serverInfo": { "name": "test-srv", "version": "1.0.0" }
            }
        })
        .to_string();
        let raw1 = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: sess-xyz\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            resp1.len(),
            resp1
        );
        s1.write_all(raw1.as_bytes()).await.unwrap();

        // 2. notifications/initialized -> 202 Accepted (must produce NO stdout output)
        let (mut s2, _) = listener.accept().await.unwrap();
        let (h2, b2) = read_http_request(&mut s2).await;
        let h2_low = h2.to_ascii_lowercase();
        assert!(h2_low.contains("mcp-session-id: sess-xyz"), "h2={}", h2);
        assert!(
            h2_low.contains("mcp-protocol-version: 2025-03-26"),
            "h2={}",
            h2
        );
        let req2: Value = serde_json::from_str(&b2).unwrap();
        assert_eq!(req2["method"], "notifications/initialized");
        s2.write_all(
            b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();

        // 3. tools/list -> carries session id & protocol version & custom header
        let (mut s3, _) = listener.accept().await.unwrap();
        let (h3, _b3) = read_http_request(&mut s3).await;
        let h3_low = h3.to_ascii_lowercase();
        assert!(h3_low.contains("mcp-session-id: sess-xyz"), "h3={}", h3);
        assert!(
            h3_low.contains("mcp-protocol-version: 2025-03-26"),
            "h3={}",
            h3
        );
        let resp3 = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "result": { "tools": [{ "name": "search" }] }
        })
        .to_string();
        let raw3 = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            resp3.len(),
            resp3
        );
        s3.write_all(raw3.as_bytes()).await.unwrap();
    });

    let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
    let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
    let cfg = make_config(
        format!("http://{}/mcp", addr),
        BridgeTransportMode::Auto,
        vec![("Authorization", "Bearer secret-tok")],
    );
    let bridge = tokio::spawn(run_bridge_with_io(cfg, stdin_rx, stdout_tx));
    let mut out_reader = BufReader::new(stdout_rx);

    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n")
        .await
        .unwrap();
    let r1 = read_json_line(&mut out_reader).await;
    assert_eq!(r1["id"], 1);
    assert_eq!(r1["result"]["protocolVersion"], "2025-03-26");

    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
        .await
        .unwrap();
    // Give notification a moment before next request
    tokio::time::sleep(Duration::from_millis(40)).await;
    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n")
        .await
        .unwrap();
    let r2 = read_json_line(&mut out_reader).await;
    // Next line must be id: 2 directly (202 notification produced nothing)
    assert_eq!(r2["id"], 2);
    assert_eq!(r2["result"]["tools"][0]["name"], "search");

    drop(stdin_tx);
    bridge.await.unwrap().unwrap();
    srv.await.unwrap();
}

#[tokio::test]
async fn bridge_streamable_http_sse_response() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (hold_tx, hold_rx) = oneshot::channel::<()>();

    let srv = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let _ = read_http_request(&mut sock).await;
        let head = b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\n";
        sock.write_all(head).await.unwrap();

        let note = json!({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progress": 50}}).to_string();
        sock.write_all(format!("event: message\ndata: {}\n\n", note).as_bytes())
            .await
            .unwrap();
        sock.flush().await.unwrap();

        tokio::time::sleep(Duration::from_millis(30)).await;
        let res = json!({"jsonrpc": "2.0", "id": 10, "result": {"ok": true}}).to_string();
        sock.write_all(format!("event: message\ndata: {}\n\n", res).as_bytes())
            .await
            .unwrap();
        sock.flush().await.unwrap();
        let _ = hold_rx.await;
    });

    let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
    let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
    let cfg = make_config(
        format!("http://{}/mcp", addr),
        BridgeTransportMode::Http,
        vec![],
    );
    let bridge = tokio::spawn(run_bridge_with_io(cfg, stdin_rx, stdout_tx));
    let mut out_reader = BufReader::new(stdout_rx);

    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":10,\"method\":\"tools/call\",\"params\":{}}\n")
        .await
        .unwrap();

    let msg1 = read_json_line(&mut out_reader).await;
    assert_eq!(msg1["method"], "notifications/progress");
    let msg2 = read_json_line(&mut out_reader).await;
    assert_eq!(msg2["id"], 10);
    assert_eq!(msg2["result"]["ok"], true);

    let _ = hold_tx.send(());
    drop(stdin_tx);
    bridge.await.unwrap().unwrap();
    srv.abort();
}

#[tokio::test]
async fn bridge_auto_fallback_only_before_session() {
    // Case A: First initialize hits 405 -> falls back to Legacy SSE
    let listener_a = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_a = listener_a.local_addr().unwrap();
    let (stop_a, stop_a_rx) = oneshot::channel::<()>();

    let srv_a = tokio::spawn(async move {
        let (mut s1, _) = listener_a.accept().await.unwrap();
        let (h1, _) = read_http_request(&mut s1).await;
        assert!(h1.starts_with("POST "));
        s1.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        drop(s1);

        let (mut s_sse, _) = listener_a.accept().await.unwrap();
        let (h2, _) = read_http_request(&mut s_sse).await;
        assert!(h2.starts_with("GET "));
        s_sse
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /msg?s=1\n\n")
            .await
            .unwrap();

        let (mut s_post, _) = listener_a.accept().await.unwrap();
        let (h3, _) = read_http_request(&mut s_post).await;
        assert!(h3.starts_with("POST /msg?s=1"));
        s_post
            .write_all(
                b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        let init_res =
            json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": "2024-11-05"}})
                .to_string();
        s_sse
            .write_all(format!("event: message\ndata: {}\n\n", init_res).as_bytes())
            .await
            .unwrap();
        let _ = stop_a_rx.await;
    });

    let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
    let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
    let cfg_a = make_config(
        format!("http://{}/mcp", addr_a),
        BridgeTransportMode::Auto,
        vec![],
    );
    let bridge_a = tokio::spawn(run_bridge_with_io(cfg_a, stdin_rx, stdout_tx));
    let mut out_a = BufReader::new(stdout_rx);
    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
        .await
        .unwrap();
    let r_a = read_json_line(&mut out_a).await;
    assert_eq!(r_a["id"], 1);
    assert_eq!(r_a["result"]["protocolVersion"], "2024-11-05");
    let _ = stop_a.send(());
    drop(stdin_tx);
    bridge_a.await.unwrap().unwrap();
    srv_a.abort();

    // Case B: Session established via Streamable HTTP; subsequent 404 must NOT fall back to GET SSE
    let listener_b = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_b = listener_b.local_addr().unwrap();
    let get_called = Arc::new(AtomicBool::new(false));
    let get_called_srv = get_called.clone();

    let srv_b = tokio::spawn(async move {
        let (mut s1, _) = listener_b.accept().await.unwrap();
        let _ = read_http_request(&mut s1).await;
        let body1 =
            json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": "2025-03-26"}})
                .to_string();
        s1.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: sid-1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body1.len(),
                body1
            )
            .as_bytes(),
        )
        .await
        .unwrap();

        let (mut s2, _) = listener_b.accept().await.unwrap();
        let (h2, _) = read_http_request(&mut s2).await;
        if h2.starts_with("GET ") {
            get_called_srv.store(true, Ordering::SeqCst);
        }
        s2.write_all(
            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
    });

    let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
    let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
    let cfg_b = make_config(
        format!("http://{}/mcp", addr_b),
        BridgeTransportMode::Auto,
        vec![],
    );
    let bridge_b = tokio::spawn(run_bridge_with_io(cfg_b, stdin_rx, stdout_tx));
    let mut out_b = BufReader::new(stdout_rx);

    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
        .await
        .unwrap();
    let _ = read_json_line(&mut out_b).await;

    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n")
        .await
        .unwrap();
    let r_b = read_json_line(&mut out_b).await;
    assert_eq!(r_b["id"], 2);
    assert_eq!(r_b["error"]["code"], -32000);
    assert!(!get_called.load(Ordering::SeqCst));

    drop(stdin_tx);
    bridge_b.await.unwrap().unwrap();
    srv_b.await.unwrap();
}

#[tokio::test]
async fn bridge_legacy_sse_relative_endpoint_and_same_origin() {
    // 1. Cross-origin endpoint must be rejected
    let listener_bad = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_bad = listener_bad.local_addr().unwrap();
    let srv_bad = tokio::spawn(async move {
        let (mut s, _) = listener_bad.accept().await.unwrap();
        let _ = read_http_request(&mut s).await;
        s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: http://evil.example.com/post\n\n")
            .await
            .unwrap();
    });
    let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
    let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
    let cfg_bad = make_config(
        format!("http://{}/sse", addr_bad),
        BridgeTransportMode::Sse,
        vec![],
    );
    let bridge_bad = tokio::spawn(run_bridge_with_io(cfg_bad, stdin_rx, stdout_tx));
    let mut out_bad = BufReader::new(stdout_rx);
    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
        .await
        .unwrap();
    let err_resp = read_json_line(&mut out_bad).await;
    assert_eq!(err_resp["error"]["code"], -32000);
    assert!(err_resp["error"]["message"]
        .as_str()
        .unwrap()
        .contains("跨域"));
    drop(stdin_tx);
    bridge_bad.await.unwrap().unwrap();
    srv_bad.await.unwrap();

    // 2. Relative endpoint works, deduplicates POST + SSE, and fails pending requests on stream close
    let listener_ok = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr_ok = listener_ok.local_addr().unwrap();
    let srv_ok = tokio::spawn(async move {
        let (mut s_sse, _) = listener_ok.accept().await.unwrap();
        let _ = read_http_request(&mut s_sse).await;
        s_sse
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: ../messages?id=abc\n\n")
            .await
            .unwrap();

        // Request 1: server returns JSON directly on POST AND also echoes on GET SSE (must deduplicate!)
        let (mut s_p1, _) = listener_ok.accept().await.unwrap();
        let (h1, _) = read_http_request(&mut s_p1).await;
        assert!(h1.starts_with("POST /messages?id=abc"), "h1={}", h1);
        let res1 = json!({"jsonrpc": "2.0", "id": 1, "result": {"from": "post"}}).to_string();
        s_p1.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                res1.len(),
                res1
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let dup1 =
            json!({"jsonrpc": "2.0", "id": 1, "result": {"from": "sse-dup"}}).to_string();
        s_sse
            .write_all(format!("event: message\ndata: {}\n\n", dup1).as_bytes())
            .await
            .unwrap();

        // Request 2: POST 202 accepted, then SSE stream drops before response -> pending request must fail immediately
        let (mut s_p2, _) = listener_ok.accept().await.unwrap();
        let _ = read_http_request(&mut s_p2).await;
        s_p2.write_all(
            b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(40)).await;
        drop(s_sse);
    });

    let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
    let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
    let cfg_ok = make_config(
        format!("http://{}/v1/sse", addr_ok),
        BridgeTransportMode::Sse,
        vec![],
    );
    let bridge_ok = tokio::spawn(run_bridge_with_io(cfg_ok, stdin_rx, stdout_tx));
    let mut out_ok = BufReader::new(stdout_rx);

    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
        .await
        .unwrap();
    let r1 = read_json_line(&mut out_ok).await;
    assert_eq!(r1["id"], 1);
    assert_eq!(r1["result"]["from"], "post");

    tokio::time::sleep(Duration::from_millis(40)).await;
    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n")
        .await
        .unwrap();
    let r2 = read_json_line(&mut out_ok).await;
    // Must NOT be duplicate id:1, must be failure for id:2
    assert_eq!(r2["id"], 2);
    assert_eq!(r2["error"]["code"], -32000);

    drop(stdin_tx);
    bridge_ok.await.unwrap().unwrap();
    srv_ok.await.unwrap();
}

#[tokio::test]
async fn bridge_rejects_cross_origin_redirect() {
    let target_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target_addr = target_listener.local_addr().unwrap();
    let target_hit = Arc::new(AtomicBool::new(false));
    let target_hit_srv = target_hit.clone();
    let target_srv = tokio::spawn(async move {
        if let Ok((mut s, _)) = target_listener.accept().await {
            target_hit_srv.store(true, Ordering::SeqCst);
            let _ = s
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await;
        }
    });

    let origin_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin_addr = origin_listener.local_addr().unwrap();
    let origin_srv = tokio::spawn(async move {
        let (mut s, _) = origin_listener.accept().await.unwrap();
        let _ = read_http_request(&mut s).await;
        let resp = format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{}/steal\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            target_addr
        );
        s.write_all(resp.as_bytes()).await.unwrap();
    });

    let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
    let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
    let cfg = make_config(
        format!("http://{}/mcp", origin_addr),
        BridgeTransportMode::Http,
        vec![("Authorization", "Bearer top-secret")],
    );
    let bridge = tokio::spawn(run_bridge_with_io(cfg, stdin_rx, stdout_tx));
    let mut out_reader = BufReader::new(stdout_rx);

    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
        .await
        .unwrap();
    let r1 = read_json_line(&mut out_reader).await;
    assert_eq!(r1["id"], 1);
    assert_eq!(r1["error"]["code"], -32000);
    assert!(
        !target_hit.load(Ordering::SeqCst),
        "cross-origin redirect target must never be contacted"
    );

    drop(stdin_tx);
    bridge.await.unwrap().unwrap();
    origin_srv.await.unwrap();
    target_srv.abort();
}

#[tokio::test]
async fn bridge_returns_jsonrpc_error_on_http_401() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut s, _) = listener.accept().await.unwrap();
            let _ = read_http_request(&mut s).await;
            s.write_all(
                b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();
        }
    });

    let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
    let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
    let cfg = make_config(
        format!("http://{}/mcp", addr),
        BridgeTransportMode::Auto,
        vec![],
    );
    let bridge = tokio::spawn(run_bridge_with_io(cfg, stdin_rx, stdout_tx));
    let mut out_reader = BufReader::new(stdout_rx);

    // Notification must NOT emit any stdout output on 401
    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/ping\"}\n")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(40)).await;

    // Request with id MUST return -32000 error
    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":\"req-401\",\"method\":\"initialize\"}\n")
        .await
        .unwrap();
    let r = read_json_line(&mut out_reader).await;
    assert_eq!(r["id"], "req-401");
    assert_eq!(r["error"]["code"], -32000);
    assert!(r["error"]["message"].as_str().unwrap().contains("401"));

    drop(stdin_tx);
    bridge.await.unwrap().unwrap();
    srv.await.unwrap();
}

#[tokio::test]
async fn bridge_concurrent_requests_and_cancellation() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let srv = tokio::spawn(async move {
        // Request 0: initialize (fast) -> transitions out of Undecided
        let (mut s0, _) = listener.accept().await.unwrap();
        let _ = read_http_request(&mut s0).await;
        let b0 =
            json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": "2025-03-26"}})
                .to_string();
        s0.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                b0.len(),
                b0
            )
            .as_bytes(),
        )
        .await
        .unwrap();

        // Accept concurrent connections for slow (id=2), fast (id=3), and cancel notification
        for _ in 0..3 {
            let (mut sock, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let (_h, body) = read_http_request(&mut sock).await;
                let Ok(val) = serde_json::from_str::<Value>(&body) else {
                    return;
                };
                let id = val.get("id").cloned();
                if id == Some(json!(2)) {
                    tokio::time::sleep(Duration::from_millis(220)).await;
                    let resp = json!({"jsonrpc": "2.0", "id": 2, "result": {"slow": true}})
                        .to_string();
                    let _ = sock
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                resp.len(),
                                resp
                            )
                            .as_bytes(),
                        )
                        .await;
                } else if id == Some(json!(3)) {
                    let resp = json!({"jsonrpc": "2.0", "id": 3, "result": {"fast": true}})
                        .to_string();
                    let _ = sock
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                resp.len(),
                                resp
                            )
                            .as_bytes(),
                        )
                        .await;
                } else {
                    let _ = sock
                        .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                }
            });
        }
    });

    let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
    let (stdout_tx, stdout_rx) = tokio::io::duplex(4096);
    let cfg = make_config(
        format!("http://{}/mcp", addr),
        BridgeTransportMode::Auto,
        vec![],
    );
    let bridge = tokio::spawn(run_bridge_with_io(cfg, stdin_rx, stdout_tx));
    let mut out_reader = BufReader::new(stdout_rx);

    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
        .await
        .unwrap();
    assert_eq!(read_json_line(&mut out_reader).await["id"], 1);

    // Send slow id=2, then fast id=3 immediately -> id=3 must return BEFORE id=2
    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\"}\n")
        .await
        .unwrap();
    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/list\"}\n")
        .await
        .unwrap();
    let r3 = read_json_line(&mut out_reader).await;
    assert_eq!(r3["id"], 3);
    assert_eq!(r3["result"]["fast"], true);

    // Cancel id=2 before its 220ms response returns -> late response must NEVER be emitted
    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":2}}\n")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(280)).await;

    drop(stdin_tx);
    bridge.await.unwrap().unwrap();
    let mut leftover = String::new();
    out_reader.read_to_string(&mut leftover).await.unwrap();
    assert!(
        leftover.trim().is_empty(),
        "cancelled request leaked output: {}",
        leftover
    );
    srv.await.unwrap();
}

#[tokio::test]
async fn bridge_exits_cleanly_on_stdin_eof_and_broken_stdout() {
    // 1. Stdin EOF cancels open Legacy SSE & hanging request and exits cleanly with Ok(())
    let listener1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr1 = listener1.local_addr().unwrap();
    let (sse_dropped_tx, sse_dropped_rx) = oneshot::channel::<()>();

    let srv1 = tokio::spawn(async move {
        let (mut s_sse, _) = listener1.accept().await.unwrap();
        let _ = read_http_request(&mut s_sse).await;
        s_sse
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: /msg\n\n")
            .await
            .unwrap();

        let (mut s_post, _) = listener1.accept().await.unwrap();
        let _ = read_http_request(&mut s_post).await;
        s_post
            .write_all(
                b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await
            .unwrap();

        let mut buf = [0u8; 64];
        let _ = s_sse.read(&mut buf).await;
        let _ = sse_dropped_tx.send(());
    });

    let (mut stdin_tx, stdin_rx) = tokio::io::duplex(4096);
    let (stdout_tx, _stdout_rx) = tokio::io::duplex(4096);
    let cfg1 = make_config(
        format!("http://{}/sse", addr1),
        BridgeTransportMode::Sse,
        vec![],
    );
    let bridge1 = tokio::spawn(run_bridge_with_io(cfg1, stdin_rx, stdout_tx));
    stdin_tx
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(stdin_tx);
    let res1 = tokio::time::timeout(Duration::from_secs(2), bridge1)
        .await
        .expect("bridge hung after stdin EOF")
        .unwrap();
    assert!(
        res1.is_ok(),
        "expected Ok(()) on stdin EOF, got: {:?}",
        res1
    );
    let _ = tokio::time::timeout(Duration::from_secs(2), sse_dropped_rx)
        .await
        .expect("background SSE connection was not cancelled on EOF");
    srv1.abort();

    // 2. Broken stdout exits promptly with Err
    let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let srv2 = tokio::spawn(async move {
        let (mut s, _) = listener2.accept().await.unwrap();
        let _ = read_http_request(&mut s).await;
        let body = json!({"jsonrpc": "2.0", "id": 1, "result": {}}).to_string();
        let _ = s
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .as_bytes(),
            )
            .await;
    });

    let (mut stdin_tx2, stdin_rx2) = tokio::io::duplex(4096);
    let (stdout_tx2, stdout_rx2) = tokio::io::duplex(4096);
    drop(stdout_rx2); // break stdout pipe
    let cfg2 = make_config(
        format!("http://{}/mcp", addr2),
        BridgeTransportMode::Http,
        vec![],
    );
    let bridge2 = tokio::spawn(run_bridge_with_io(cfg2, stdin_rx2, stdout_tx2));
    stdin_tx2
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n")
        .await
        .unwrap();
    let res2 = tokio::time::timeout(Duration::from_secs(2), bridge2)
        .await
        .expect("bridge hung on broken stdout")
        .unwrap();
    assert!(res2.is_err(), "expected Err on broken stdout");
    srv2.abort();

    // 3. Oversized frame returns -32700 and continues processing next valid frame
    let listener3 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr3 = listener3.local_addr().unwrap();
    let srv3 = tokio::spawn(async move {
        let (mut s, _) = listener3.accept().await.unwrap();
        let _ = read_http_request(&mut s).await;
        let body = json!({"jsonrpc": "2.0", "id": 9, "result": {"ok": true}}).to_string();
        let _ = s
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .as_bytes(),
            )
            .await;
    });
    let (mut stdin_tx3, stdin_rx3) = tokio::io::duplex(4096);
    let (stdout_tx3, stdout_rx3) = tokio::io::duplex(4096);
    let cfg3 = make_config(
        format!("http://{}/mcp", addr3),
        BridgeTransportMode::Http,
        vec![],
    );
    let bridge3 = tokio::spawn(run_bridge_with_io_and_limits(
        cfg3,
        stdin_rx3,
        stdout_tx3,
        Duration::from_secs(5),
        64,
    ));
    let mut out3 = BufReader::new(stdout_rx3);
    let big = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":8,\"method\":\"{}\"}}\n",
        "x".repeat(100)
    );
    stdin_tx3.write_all(big.as_bytes()).await.unwrap();
    let err3 = read_json_line(&mut out3).await;
    assert_eq!(err3["error"]["code"], -32700);
    stdin_tx3
        .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":9,\"method\":\"ping\"}\n")
        .await
        .unwrap();
    let ok3 = read_json_line(&mut out3).await;
    assert_eq!(ok3["id"], 9);
    assert_eq!(ok3["result"]["ok"], true);
    drop(stdin_tx3);
    bridge3.await.unwrap().unwrap();
    srv3.await.unwrap();
}
