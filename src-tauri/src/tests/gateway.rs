use crate::agents;
use crate::gateway::http::try_decode_chunked;
use crate::gateway::router::resolve_route;
use crate::model::*;
use serde_json::{json, Value};

#[test]
fn router_resolves_claude_desktop_alias_with_1m_suffix() {
    let sub = SubscriptionAccount {
        id: "sub_ds".into(),
        provider_id: "deepseek".into(),
        name: "DS".into(),
        endpoint: "https://api.deepseek.com/v1".into(),
        models: vec![ModelSpec::new("deepseek-chat", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "claude-desktop".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_ds".into(),
            model_id: "deepseek-chat".into(),
        }],
        default_binding: AgentBinding::default(),
        lock_auxiliary_model: true,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let cd = agents::registry().get("claude-desktop").unwrap();
    let route = resolve_route(
        &[sub],
        &[plan],
        cd.as_ref(),
        "claude-desktop",
        "claude-sonnet-5-5[1m]",
    );
    assert!(route.found);
    assert_eq!(route.model_id, "deepseek-chat");
    assert_eq!(route.provider.unwrap().id(), "deepseek");
    assert!(!route.probe_redirected);
}

#[test]
fn router_resolves_disambiguated_duplicate_models_across_subscriptions() {
    let subs = vec![
        SubscriptionAccount {
            id: "sub_zhipu".into(),
            provider_id: "glm".into(),
            name: "Zhipu".into(),
            endpoint: "https://open.bigmodel.cn/api/paas/v4".into(),
            models: vec![ModelSpec::new("glm-5.3", 200, 16, &["text"], &[])],
            ..Default::default()
        },
        SubscriptionAccount {
            id: "sub_or".into(),
            provider_id: "custom".into(),
            name: "OpenRouter".into(),
            endpoint: "https://openrouter.ai/api/v1".into(),
            models: vec![
                ModelSpec::new("glm-5.3", 200, 16, &["text"], &[]),
                ModelSpec::new("glm-5.4", 200, 16, &["text"], &[]),
            ],
            ..Default::default()
        },
    ];
    let plan = AgentConfigPlan {
        agent_id: "dsh".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding {
                sub_id: "sub_zhipu".into(),
                model_id: "glm-5.3".into(),
            },
            AgentBinding {
                sub_id: "sub_or".into(),
                model_id: "glm-5.3".into(),
            },
            AgentBinding {
                sub_id: "sub_or".into(),
                model_id: "glm-5.4".into(),
            },
        ],
        default_binding: AgentBinding {
            sub_id: "sub_zhipu".into(),
            model_id: "glm-5.3".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let dsh = agents::registry().get("dsh").unwrap();

    let r1 = resolve_route(&subs, std::slice::from_ref(&plan), dsh.as_ref(), "dsh", "glm-5.3@zhipu");
    assert!(r1.found);
    assert_eq!(r1.sub.unwrap().id, "sub_zhipu");
    assert_eq!(r1.model_id, "glm-5.3");

    let r2 = resolve_route(
        &subs,
        std::slice::from_ref(&plan),
        dsh.as_ref(),
        "dsh",
        "glm-5.3@openrouter",
    );
    assert!(r2.found);
    assert_eq!(r2.sub.unwrap().id, "sub_or");
    assert_eq!(r2.model_id, "glm-5.3");

    let r3 = resolve_route(&subs, std::slice::from_ref(&plan), dsh.as_ref(), "dsh", "glm-5.4");
    assert!(r3.found);
    assert_eq!(r3.sub.unwrap().id, "sub_or");
    assert_eq!(r3.model_id, "glm-5.4");

    let local = dsh
        .handle_local_endpoint("GET", "/v1/models", &[], &subs, Some(&plan))
        .expect("local /v1/models response");
    let body: Value = serde_json::from_slice(&local.body).unwrap();
    let ids: Vec<&str> = body["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["glm-5.3@zhipu", "glm-5.3@openrouter", "glm-5.4"]);
}


#[test]
fn http_chunked_request_body_decoder_handles_multi_chunk() {
    let chunked = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
    let decoded = try_decode_chunked(chunked).unwrap();
    assert_eq!(decoded, b"hello world");

    // Incomplete chunked body returns None
    assert!(try_decode_chunked(b"5\r\nhel").is_none());
}


// =========================================================================
// 4. End-to-End Local HTTP Gateway Integration Tests
// =========================================================================

async fn serve_single_mock_request(
    mut sock: tokio::net::TcpStream,
    response_status: &str,
    content_type: &str,
    response_body: &str,
) -> (String, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf = Vec::new();
    let mut header_end = None;
    let mut cl = 0usize;
    loop {
        let mut tmp = [0u8; 4096];
        let n = sock.read(&mut tmp).await.unwrap();
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if header_end.is_none() {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = Some(pos);
                let head = String::from_utf8_lossy(&buf[..pos]);
                for l in head.split('\n') {
                    if let Some(rest) = l.trim().to_lowercase().strip_prefix("content-length:") {
                        cl = rest.trim().parse().unwrap_or(0);
                    }
                }
            }
        }
        if let Some(pos) = header_end {
            if buf.len() >= pos + 4 + cl {
                break;
            }
        }
    }
    let pos = header_end.unwrap_or(0);
    let req_head = String::from_utf8_lossy(&buf[..pos]).to_string();
    let req_body = String::from_utf8_lossy(&buf[pos + 4..]).to_string();

    let resp = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        response_status,
        content_type,
        response_body.len(),
        response_body
    );
    let _ = sock.write_all(resp.as_bytes()).await;
    let _ = sock.shutdown().await;
    (req_head, req_body)
}

async fn start_mock_upstream(
    response_status: &'static str,
    content_type: &'static str,
    response_body: String,
) -> (u16, tokio::sync::oneshot::Receiver<(String, String)>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (sock, _) = listener.accept().await.unwrap();
        let captured =
            serve_single_mock_request(sock, response_status, content_type, &response_body).await;
        let _ = tx.send(captured);
    });
    (port, rx)
}

async fn start_mock_upstream_multi(
    expected_requests: usize,
    response_status: &'static str,
    content_type: &'static str,
    response_body: String,
) -> (u16, tokio::sync::mpsc::UnboundedReceiver<(String, String)>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        for _ in 0..expected_requests {
            let (sock, _) = listener.accept().await.unwrap();
            let captured =
                serve_single_mock_request(sock, response_status, content_type, &response_body)
                    .await;
            let _ = tx.send(captured);
        }
    });
    (port, rx)
}

async fn send_to_gateway_pipeline(app: crate::state::AppState, raw_http: &[u8]) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app_clone = app.clone();
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let req = crate::gateway::http::read_http_request(&mut sock)
            .await
            .unwrap();
        crate::gateway::pipeline::handle_request(
            sock,
            req,
            app_clone.clone(),
            app_clone.models_dev.clone(),
            app_clone.gateway.http_client.clone(),
        )
        .await;
    });

    let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
    client.write_all(raw_http).await.unwrap();
    client.flush().await.unwrap();
    let mut out = Vec::new();
    client.read_to_end(&mut out).await.unwrap();
    let _ = server.await;
    String::from_utf8_lossy(&out).to_string()
}

#[tokio::test]
async fn e2e_gateway_codex_responses_to_anthropic_upstream() {
    let anth_reply = json!({
        "id": "msg_e2e_1",
        "type": "message",
        "role": "assistant",
        "model": "claude-sonnet-4",
        "content": [{"type": "text", "text": "Hello from Anthropic"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 12, "output_tokens": 8}
    })
    .to_string();
    let (up_port, up_rx) = start_mock_upstream("200 OK", "application/json", anth_reply).await;

    let sub = SubscriptionAccount {
        id: "sub_anth".into(),
        provider_id: "custom".into(),
        name: "Custom Anth".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", up_port),
        api_key: "sk-anth-secret".into(),
        models: vec![ModelSpec::new("claude-sonnet-4", 200, 16, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "codex".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_anth".into(),
            model_id: "claude-sonnet-4".into(),
        }],
        default_binding: AgentBinding::default(),
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    let body = json!({
        "model": "claude-sonnet-4",
        "instructions": "Be brief",
        "input": "Say hi",
        "stream": false
    })
    .to_string();
    let raw_req = format!(
        "POST /route/codex/v1/responses HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body
    );

    let resp_text = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    let (up_head, up_body) = up_rx.await.unwrap();

    // Upstream received translated Anthropic `/v1/messages` request!
    assert!(up_head.starts_with("POST /v1/messages "));
    assert!(up_head.to_lowercase().contains("x-api-key: sk-anth-secret"));
    let up_json: Value = serde_json::from_str(&up_body).unwrap();
    assert_eq!(up_json["system"], "Be brief");
    assert_eq!(up_json["messages"][0]["role"], "user");

    // Client received translated OpenAI Responses JSON!
    let resp_body = resp_text.split("\r\n\r\n").nth(1).unwrap();
    let resp_json: Value = serde_json::from_str(resp_body).unwrap();
    assert_eq!(resp_json["object"], "response");
    assert_eq!(resp_json["status"], "completed");
    assert_eq!(
        resp_json["output"][0]["content"][0]["text"],
        "Hello from Anthropic"
    );
}

#[tokio::test]
async fn e2e_health_probe_keeps_resolved_binding_instead_of_default() {
    let anth_reply = json!({
        "id": "msg_health_1",
        "type": "message",
        "role": "assistant",
        "model": "model-b",
        "content": [{"type": "text", "text": "ok"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 3, "output_tokens": 1}
    })
    .to_string();
    let (up_port, up_rx) = start_mock_upstream("200 OK", "application/json", anth_reply).await;

    // 默认绑定指向一个已关闭的端口：若健康检查被改道，请求会在那里失败。
    let closed_port = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };

    let default_sub = SubscriptionAccount {
        id: "sub_default".into(),
        provider_id: "custom".into(),
        name: "Default".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", closed_port),
        api_key: "sk-default".into(),
        models: vec![ModelSpec::new("model-a", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let probe_sub = SubscriptionAccount {
        id: "sub_probe".into(),
        provider_id: "custom".into(),
        name: "Probe".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", up_port),
        api_key: "sk-probe".into(),
        models: vec![ModelSpec::new("model-b", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "claude-desktop".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding {
                sub_id: "sub_default".into(),
                model_id: "model-a".into(),
            },
            AgentBinding {
                sub_id: "sub_default".into(),
                model_id: "model-a".into(),
            },
            AgentBinding {
                sub_id: "sub_probe".into(),
                model_id: "model-b".into(),
            },
        ],
        default_binding: AgentBinding {
            sub_id: "sub_default".into(),
            model_id: "model-a".into(),
        },
        lock_auxiliary_model: true,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![default_sub, probe_sub], vec![plan]);

    // Claude Desktop 健康检查：索引 2 的别名 claude-haiku-5-5 对应 sub_probe/model-b。
    let body = json!({
        "model": "claude-haiku-5-5",
        "max_tokens": 1,
        "messages": [{"role": "user", "content": "."}]
    })
    .to_string();
    let raw_req = format!(
        "POST /route/claude-desktop/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body
    );
    let resp_text = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;

    let (up_head, up_body) = tokio::time::timeout(std::time::Duration::from_secs(5), up_rx)
        .await
        .expect("health probe should reach the resolved binding, not the default")
        .unwrap();
    assert!(up_head.starts_with("POST /v1/messages "));
    let up_json: Value = serde_json::from_str(&up_body).unwrap();
    assert_eq!(up_json["model"], "model-b");
    assert_eq!(up_json["max_tokens"], 1);

    assert!(resp_text.starts_with("HTTP/1.1 200"));
    let resp_body = resp_text.split("\r\n\r\n").nth(1).unwrap();
    let resp_json: Value = serde_json::from_str(resp_body).unwrap();
    assert_eq!(resp_json["content"][0]["text"], "ok");
}

#[tokio::test]
async fn e2e_claude_desktop_api_hello_probe_is_answered_locally() {
    // Point the subscription at a closed port: a forwarded probe would fail with 502.
    let closed_port = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };
    let sub = SubscriptionAccount {
        id: "sub_closed".into(),
        provider_id: "custom".into(),
        name: "OpenCode".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", closed_port),
        api_key: "sk-test".into(),
        models: vec![ModelSpec::new(
            "deepseek-v4.1-flash",
            128,
            8,
            &["text"],
            &[],
        )],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "claude-desktop".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_closed".into(),
            model_id: "deepseek-v4.1-flash".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub_closed".into(),
            model_id: "deepseek-v4.1-flash".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    let raw_req =
        "HEAD /route/claude-desktop/api/hello HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n";
    let resp = send_to_gateway_pipeline(app.clone(), raw_req.as_bytes()).await;
    assert!(resp.starts_with("HTTP/1.1 200 OK"), "got: {resp}");
    assert!(
        resp.ends_with("\r\n\r\n"),
        "HEAD probe must have an empty body: {resp}"
    );
    let logs = app.db.lock().unwrap().load_usage_logs(10).unwrap();
    assert!(
        logs.is_empty(),
        "probe must not be recorded in usage logs: {logs:?}"
    );

    let cd = agents::registry().get("claude-desktop").unwrap();
    let get_resp = cd
        .handle_local_endpoint("GET", "/api/hello?probe=1", &[], &app.subs(), None)
        .expect("GET /api/hello handled locally");
    assert_eq!(get_resp.status, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&get_resp.body).unwrap()["status"],
        "ok"
    );
}

#[tokio::test]
async fn e2e_gateway_anthropic_client_to_openai_chat_streaming() {
    let chat_sse = concat!(
        "data: {\"id\":\"chat_e2e\",\"model\":\"deepseek-chat\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hi \"}}]}\n\n",
        "data: {\"id\":\"chat_e2e\",\"model\":\"deepseek-chat\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"there!\"},\"finish_reason\":\"stop\"}]}\n\n",
        "data: {\"id\":\"chat_e2e\",\"model\":\"deepseek-chat\",\"choices\":[],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":5}}\n\n",
        "data: [DONE]\n\n"
    )
    .to_string();
    let (up_port, up_rx) = start_mock_upstream("200 OK", "text/event-stream", chat_sse).await;

    let sub = SubscriptionAccount {
        id: "sub_sf".into(),
        provider_id: "stepfun".into(), // OpenAI Chat only
        name: "StepFun".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", up_port),
        api_key: "sk-sf-key".into(),
        models: vec![ModelSpec::new("step-2-16k", 16, 4, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "claude".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_sf".into(),
            model_id: "step-2-16k".into(),
        }],
        default_binding: AgentBinding::default(),
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    let body = json!({
        "model": "step-2-16k",
        "max_tokens": 512,
        "stream": true,
        "messages": [{"role": "user", "content": "hello"}]
    })
    .to_string();
    // Also test chunked incoming HTTP request body!
    let raw_req = format!(
        "POST /route/claude/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
        body.len(),
        body
    );

    let resp_text = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    let (up_head, up_body) = up_rx.await.unwrap();

    assert!(up_head.starts_with("POST /v1/chat/completions "));
    let up_json: Value = serde_json::from_str(&up_body).unwrap();
    assert_eq!(up_json["stream"], true);
    assert_eq!(up_json["stream_options"]["include_usage"], true);

    assert!(resp_text.contains("Content-Type: text/event-stream"));
    assert!(resp_text.contains("event: message_start"));
    assert!(resp_text.contains("\"text\":\"Hi \""));
    assert!(resp_text.contains("\"text\":\"there!\""));
    assert!(resp_text.contains("event: message_stop"));
}

#[tokio::test]
async fn e2e_gateway_same_protocol_anthropic_fast_path_lossless() {
    let anth_reply = json!({
        "id": "msg_pass",
        "type": "message",
        "role": "assistant",
        "model": "claude-sonnet-4",
        "content": [{"type": "text", "text": "Lossless!"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 5, "output_tokens": 2}
    })
    .to_string();
    let (up_port, up_rx) = start_mock_upstream("200 OK", "application/json", anth_reply).await;

    let sub = SubscriptionAccount {
        id: "sub_anth_pass".into(),
        provider_id: "custom".into(),
        name: "Anthropic Direct".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", up_port),
        api_key: "sk-direct".into(),
        models: vec![ModelSpec::new("claude-sonnet-4", 200, 16, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "claude".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_anth_pass".into(),
            model_id: "claude-sonnet-4".into(),
        }],
        default_binding: AgentBinding::default(),
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    let body = json!({
        "model": "claude-sonnet-4[1m]",
        "max_tokens": 1024,
        "system": [{"type": "text", "text": "sys", "cache_control": {"type": "ephemeral", "ttl": "1h"}}],
        "messages": [{"role": "user", "content": "ping"}],
        "vendor_beta_extension": {"preserve": "yes"}
    })
    .to_string();
    let raw_req = format!(
        "POST /route/claude/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body
    );

    let resp_text = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    let (_up_head, up_body) = up_rx.await.unwrap();
    let up_json: Value = serde_json::from_str(&up_body).unwrap();

    // Model was normalized & rewritten, while unknown/beta fields survived losslessly!
    assert_eq!(up_json["model"], "claude-sonnet-4");
    assert_eq!(up_json["system"][0]["cache_control"]["ttl"], "1h");
    assert_eq!(up_json["vendor_beta_extension"]["preserve"], "yes");
    assert!(resp_text.contains("Lossless!"));
}

#[tokio::test]
async fn gateway_antigravity_openai_stream_with_image_to_openai_chat() {
    let upstream_sse = concat!(
        "data: {\"id\":\"chatcmpl-1\",\"model\":\"Qwen-Next\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"It is a red square.\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-1\",\"model\":\"Qwen-Next\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":5}}\n\n",
        "data: [DONE]\n\n"
    );
    let (up_port, up_rx) =
        start_mock_upstream("200 OK", "text/event-stream", upstream_sse.to_string()).await;

    let sub = SubscriptionAccount {
        id: "custom_test".into(),
        provider_id: "custom".into(),
        name: "Funde".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", up_port),
        api_key: "sk-test".into(),
        models: vec![ModelSpec::new("Qwen-Next", 200, 16, &["text", "image"], &[])],
        ..Default::default()
    };

    let plan = AgentConfigPlan {
        agent_id: "antigravity".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "custom_test".into(),
            model_id: "Qwen-Next".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "custom_test".into(),
            model_id: "Qwen-Next".into(),
        },
        lock_auxiliary_model: true,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    // Simulate a clipboard screenshot: a local file carried as a file:// image_url reference,
    // which the gateway must hydrate into an inline data URI before forwarding.
    let img_path = std::env::temp_dir().join(format!("antigravity-shot-{}.png", std::process::id()));
    std::fs::write(&img_path, [0x89u8, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]).unwrap();
    let img_url = format!("file://{}", img_path.to_string_lossy());

    let body = json!({
        "model": "Qwen-Next",
        "stream": true,
        "messages": [{
            "role": "user",
            "content": [
                {"type": "text", "text": "What is in this image?"},
                {"type": "image_url", "image_url": {"url": img_url}}
            ]
        }]
    })
    .to_string();
    let raw_req = format!(
        "POST /route/antigravity/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body
    );

    let resp_text = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    let (_up_head, up_body) = up_rx.await.unwrap();
    let up_json: Value = serde_json::from_str(&up_body).unwrap();

    assert_eq!(up_json["model"], "Qwen-Next");
    assert_eq!(up_json["stream"], true);
    assert_eq!(up_json["messages"][0]["content"][1]["type"], "image_url");
    // The file:// reference must have been hydrated into an inline data URI before forwarding.
    let up_url = up_json["messages"][0]["content"][1]["image_url"]["url"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    assert!(
        up_url.starts_with("data:image/png;base64,"),
        "expected hydrated data URI, got: {up_url}"
    );
    assert!(resp_text.contains("It is a red square."));
}


#[tokio::test]
async fn gateway_pi_route_chat_and_responses() {
    // 1. OpenAI Chat Completions 透传与用量落库
    let chat_reply = json!({
        "id": "chatcmpl_pi",
        "object": "chat.completion",
        "model": "qwen3.8-27b",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "ok-chat"},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 120, "completion_tokens": 18}
    })
    .to_string();
    let (chat_port, chat_rx) = start_mock_upstream("200 OK", "application/json", chat_reply).await;

    // 2. OpenAI Responses 透传与用量落库
    let resp_reply = json!({
        "id": "resp_pi",
        "object": "response",
        "status": "completed",
        "model": "gpt-5",
        "output": [{
            "type": "message",
            "role": "assistant",
            "content": [{"type": "output_text", "text": "ok-responses"}]
        }],
        "usage": {"input_tokens": 80, "output_tokens": 12}
    })
    .to_string();
    let (resp_port, resp_rx) = start_mock_upstream("200 OK", "application/json", resp_reply).await;

    let sub_chat = SubscriptionAccount {
        id: "pi_chat".into(),
        provider_id: "custom".into(),
        name: "Pi Chat".into(),
        protocol: "openai-completions".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", chat_port),
        api_key: "sk-pi-chat".into(),
        models: vec![ModelSpec::new("qwen3.8-27b", 235, 10, &["text"], &[])],
        ..Default::default()
    };
    let sub_resp = SubscriptionAccount {
        id: "pi_resp".into(),
        provider_id: "custom".into(),
        name: "Pi Resp".into(),
        protocol: "openai-responses".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", resp_port),
        api_key: "sk-pi-resp".into(),
        models: vec![ModelSpec::new("gpt-5", 400, 128, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "pi".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding {
                sub_id: "pi_chat".into(),
                model_id: "qwen3.8-27b".into(),
            },
            AgentBinding {
                sub_id: "pi_resp".into(),
                model_id: "gpt-5".into(),
            },
        ],
        default_binding: AgentBinding {
            sub_id: "pi_chat".into(),
            model_id: "qwen3.8-27b".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub_chat, sub_resp], vec![plan]);

    let chat_body = json!({
        "model": "qwen3.8-27b",
        "messages": [{"role": "user", "content": "hi"}],
        "tools": [{"type": "function", "function": {"name": "read", "parameters": {"type": "object"}}}]
    })
    .to_string();
    let chat_raw = format!(
        "POST /route/pi/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Session-Id: ses-pi-chat\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        chat_body.len(),
        chat_body
    );
    let chat_res = send_to_gateway_pipeline(app.clone(), chat_raw.as_bytes()).await;
    let (_head1, up1) = chat_rx.await.unwrap();
    let up1_json: Value = serde_json::from_str(&up1).unwrap();
    assert_eq!(up1_json["model"], "qwen3.8-27b");
    assert!(chat_res.contains("ok-chat"));

    let resp_body = json!({
        "model": "gpt-5",
        "input": "hi",
        "tools": [{"type": "function", "name": "read", "parameters": {"type": "object"}}]
    })
    .to_string();
    let resp_raw = format!(
        "POST /route/pi/v1/responses HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Session-Id: ses-pi-resp\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        resp_body.len(),
        resp_body
    );
    let resp_res = send_to_gateway_pipeline(app.clone(), resp_raw.as_bytes()).await;
    let (_head2, up2) = resp_rx.await.unwrap();
    let up2_json: Value = serde_json::from_str(&up2).unwrap();
    assert_eq!(up2_json["model"], "gpt-5");
    assert!(resp_res.contains("ok-responses"));

    let logs = app.db.lock().unwrap().load_usage_logs(50).unwrap();
    let pi_logs: Vec<_> = logs
        .iter()
        .filter(|r| r.get("agent").and_then(|v| v.as_str()) == Some("pi"))
        .collect();
    assert_eq!(pi_logs.len(), 2, "两条 /route/pi 请求都应落库: {:?}", logs);
}

#[tokio::test]
async fn e2e_claude_desktop_same_session_model_switch_routes_and_records_new_model() {
    let reply_a = json!({
        "id": "msg_a",
        "type": "message",
        "role": "assistant",
        "model": "qwen4-35b-a3b-fp8",
        "content": [{"type": "text", "text": "from model A"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 10, "output_tokens": 4}
    })
    .to_string();
    let reply_b = json!({
        "id": "msg_b",
        "type": "message",
        "role": "assistant",
        "model": "step-5",
        "content": [{"type": "text", "text": "from model B"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 14, "output_tokens": 6}
    })
    .to_string();
    let (port_a, rx_a) = start_mock_upstream("200 OK", "application/json", reply_a).await;
    let (port_b, rx_b) = start_mock_upstream("200 OK", "application/json", reply_b).await;

    let sub_a = SubscriptionAccount {
        id: "sub_a".into(),
        provider_id: "custom".into(),
        name: "Sub A".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", port_a),
        api_key: "sk-a".into(),
        models: vec![ModelSpec::new("qwen4-35b-a3b-fp8", 200, 16, &["text"], &[])],
        ..Default::default()
    };
    let sub_b = SubscriptionAccount {
        id: "sub_b".into(),
        provider_id: "custom".into(),
        name: "Sub B".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", port_b),
        api_key: "sk-b".into(),
        models: vec![ModelSpec::new("step-5", 200, 16, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "claude-desktop".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding {
                sub_id: "sub_a".into(),
                model_id: "qwen4-35b-a3b-fp8".into(),
            },
            AgentBinding {
                sub_id: "sub_b".into(),
                model_id: "step-5".into(),
            },
        ],
        default_binding: AgentBinding {
            sub_id: "sub_a".into(),
            model_id: "qwen4-35b-a3b-fp8".into(),
        },
        lock_auxiliary_model: true,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub_a, sub_b], vec![plan]);

    // 第 1 轮：选择 index 0 (claude-sonnet-5-5 -> qwen4-35b-a3b-fp8)
    let body1 = json!({
        "model": "claude-sonnet-5-5",
        "max_tokens": 128,
        "messages": [{"role": "user", "content": "same first user prompt"}]
    })
    .to_string();
    let req1 = format!(
        "POST /route/claude-desktop/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body1.len(),
        body1
    );
    let resp1 = send_to_gateway_pipeline(app.clone(), req1.as_bytes()).await;
    assert!(resp1.contains("from model A"));
    let (_, up1) = tokio::time::timeout(std::time::Duration::from_secs(5), rx_a)
        .await
        .expect("turn 1 should reach upstream A")
        .unwrap();
    let up1_json: Value = serde_json::from_str(&up1).unwrap();
    assert_eq!(up1_json["model"], "qwen4-35b-a3b-fp8");

    // 第 2 轮：同一会话（相同首条 user 消息，messages.len() == 3，无 tools 且 < 4KB），切到 index 1 (claude-opus-5-5 -> step-5)
    let body2 = json!({
        "model": "claude-opus-5-5",
        "max_tokens": 128,
        "messages": [
            {"role": "user", "content": "same first user prompt"},
            {"role": "assistant", "content": "from model A"},
            {"role": "user", "content": "switch to model B"}
        ]
    })
    .to_string();
    let req2 = format!(
        "POST /route/claude-desktop/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body2.len(),
        body2
    );
    let resp2 = send_to_gateway_pipeline(app.clone(), req2.as_bytes()).await;
    assert!(resp2.contains("from model B"));
    let (_, up2) = tokio::time::timeout(std::time::Duration::from_secs(5), rx_b)
        .await
        .expect("turn 2 should reach upstream B")
        .unwrap();
    let up2_json: Value = serde_json::from_str(&up2).unwrap();
    assert_eq!(up2_json["model"], "step-5");

    let logs = app.db.lock().unwrap().load_usage_logs(50).unwrap();
    let models: Vec<&str> = logs
        .iter()
        .filter(|r| r.get("agent").and_then(|v| v.as_str()) == Some("claude-desktop"))
        .filter_map(|r| r.get("model").and_then(|v| v.as_str()))
        .collect();
    assert_eq!(models.len(), 2, "unexpected usage logs: {:?}", logs);
    assert!(models.contains(&"qwen4-35b-a3b-fp8"));
    assert!(models.contains(&"step-5"));
}

#[tokio::test]
async fn e2e_claude_desktop_single_turn_toolless_probe_redirects_to_default() {
    let default_reply = json!({
        "id": "msg_def",
        "type": "message",
        "role": "assistant",
        "model": "model-default",
        "content": [{"type": "text", "text": "Title: Test"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 8, "output_tokens": 3}
    })
    .to_string();
    let (up_port, up_rx) = start_mock_upstream("200 OK", "application/json", default_reply).await;

    // index 2 (claude-haiku-5-5) 指向已关闭端口，若未改道至 default_binding 则请求失败。
    let closed_port = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };

    let default_sub = SubscriptionAccount {
        id: "sub_default".into(),
        provider_id: "custom".into(),
        name: "Default".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", up_port),
        api_key: "sk-default".into(),
        models: vec![ModelSpec::new("model-default", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let haiku_sub = SubscriptionAccount {
        id: "sub_haiku".into(),
        provider_id: "custom".into(),
        name: "Haiku".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", closed_port),
        api_key: "sk-haiku".into(),
        models: vec![ModelSpec::new("model-haiku", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "claude-desktop".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding {
                sub_id: "sub_default".into(),
                model_id: "model-default".into(),
            },
            AgentBinding {
                sub_id: "sub_default".into(),
                model_id: "model-default".into(),
            },
            AgentBinding {
                sub_id: "sub_haiku".into(),
                model_id: "model-haiku".into(),
            },
        ],
        default_binding: AgentBinding {
            sub_id: "sub_default".into(),
            model_id: "model-default".into(),
        },
        lock_auxiliary_model: true,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![default_sub, haiku_sub], vec![plan]);

    let body = json!({
        "model": "claude-haiku-5-5",
        "max_tokens": 64,
        "messages": [{"role": "user", "content": "Generate a concise title for this conversation."}]
    })
    .to_string();
    let raw_req = format!(
        "POST /route/claude-desktop/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body
    );
    let resp_text = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    assert!(resp_text.starts_with("HTTP/1.1 200"));
    let (_, up_body) = tokio::time::timeout(std::time::Duration::from_secs(5), up_rx)
        .await
        .expect("single-turn toolless probe should redirect to default_binding")
        .unwrap();
    let up_json: Value = serde_json::from_str(&up_body).unwrap();
    assert_eq!(up_json["model"], "model-default");
}

#[tokio::test]
async fn e2e_opencode_same_session_header_model_switch_is_not_locked() {
    let reply_a = json!({
        "id": "chat_oc_a",
        "object": "chat.completion",
        "model": "model-a",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "oc-A"}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 2}
    })
    .to_string();
    let reply_b = json!({
        "id": "chat_oc_b",
        "object": "chat.completion",
        "model": "model-b",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "oc-B"}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 12, "completion_tokens": 3}
    })
    .to_string();
    let (port_a, rx_a) = start_mock_upstream("200 OK", "application/json", reply_a).await;
    let (port_b, rx_b) = start_mock_upstream("200 OK", "application/json", reply_b).await;

    let sub_a = SubscriptionAccount {
        id: "sub_oc_a".into(),
        provider_id: "custom".into(),
        name: "OC A".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", port_a),
        api_key: "sk-oc-a".into(),
        models: vec![ModelSpec::new("model-a", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let sub_b = SubscriptionAccount {
        id: "sub_oc_b".into(),
        provider_id: "custom".into(),
        name: "OC B".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", port_b),
        api_key: "sk-oc-b".into(),
        models: vec![ModelSpec::new("model-b", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "opencode".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding {
                sub_id: "sub_oc_a".into(),
                model_id: "model-a".into(),
            },
            AgentBinding {
                sub_id: "sub_oc_b".into(),
                model_id: "model-b".into(),
            },
        ],
        default_binding: AgentBinding {
            sub_id: "sub_oc_a".into(),
            model_id: "model-a".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub_a, sub_b], vec![plan]);

    let tools = json!([{"type": "function", "function": {"name": "read", "parameters": {"type": "object"}}}]);
    let body1 = json!({
        "model": "model-a",
        "messages": [{"role": "user", "content": "hi"}],
        "tools": tools
    })
    .to_string();
    let req1 = format!(
        "POST /route/opencode/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nX-OpenCode-Session: oc-ses-switch-1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body1.len(),
        body1
    );
    let resp1 = send_to_gateway_pipeline(app.clone(), req1.as_bytes()).await;
    assert!(resp1.contains("oc-A"));
    let (_, up1) = tokio::time::timeout(std::time::Duration::from_secs(5), rx_a)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&up1).unwrap()["model"],
        "model-a"
    );

    let body2 = json!({
        "model": "model-b",
        "messages": [
            {"role": "user", "content": "hi"},
            {"role": "assistant", "content": "oc-A"},
            {"role": "user", "content": "now use model-b"}
        ],
        "tools": tools
    })
    .to_string();
    let req2 = format!(
        "POST /route/opencode/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nX-OpenCode-Session: oc-ses-switch-1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body2.len(),
        body2
    );
    let resp2 = send_to_gateway_pipeline(app, req2.as_bytes()).await;
    assert!(resp2.contains("oc-B"));
    let (_, up2) = tokio::time::timeout(std::time::Duration::from_secs(5), rx_b)
        .await
        .expect("OpenCode same-session model switch must not be locked")
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&up2).unwrap()["model"],
        "model-b"
    );
}

#[tokio::test]
async fn e2e_antigravity_toolless_small_probe_redirects_to_default_while_model_switch_passes() {
    let reply_a = json!({
        "id": "chat_ag_a",
        "object": "chat.completion",
        "model": "model-a",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "ag-A"}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 2}
    })
    .to_string();
    let reply_b = json!({
        "id": "chat_ag_b",
        "object": "chat.completion",
        "model": "model-b",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "ag-B"}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 12, "completion_tokens": 3}
    })
    .to_string();
    let (port_a, mut rx_a) =
        start_mock_upstream_multi(2, "200 OK", "application/json", reply_a).await;
    let (port_b, rx_b) = start_mock_upstream("200 OK", "application/json", reply_b).await;

    let sub_a = SubscriptionAccount {
        id: "sub_ag_a".into(),
        provider_id: "custom".into(),
        name: "AG A".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", port_a),
        api_key: "sk-ag-a".into(),
        models: vec![ModelSpec::new("model-a", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let sub_b = SubscriptionAccount {
        id: "sub_ag_b".into(),
        provider_id: "custom".into(),
        name: "AG B".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", port_b),
        api_key: "sk-ag-b".into(),
        models: vec![ModelSpec::new("model-b", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "antigravity".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding {
                sub_id: "sub_ag_a".into(),
                model_id: "model-a".into(),
            },
            AgentBinding {
                sub_id: "sub_ag_b".into(),
                model_id: "model-b".into(),
            },
        ],
        default_binding: AgentBinding {
            sub_id: "sub_ag_a".into(),
            model_id: "model-a".into(),
        },
        lock_auxiliary_model: true,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub_a, sub_b], vec![plan]);

    let tools = json!([{"type": "function", "function": {"name": "read", "parameters": {"type": "object"}}}]);

    // 第 1 轮：主对话使用 model-a（带 tools）
    let body1 = json!({
        "model": "model-a",
        "messages": [{"role": "user", "content": "same first message"}],
        "tools": tools
    })
    .to_string();
    let req1 = format!(
        "POST /route/antigravity/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body1.len(),
        body1
    );
    let resp1 = send_to_gateway_pipeline(app.clone(), req1.as_bytes()).await;
    assert!(resp1.contains("ag-A"));
    let (_, up1) = tokio::time::timeout(std::time::Duration::from_secs(5), rx_a.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&up1).unwrap()["model"],
        "model-a"
    );

    // 第 2 轮：同会话切到 model-b（带 tools）-> 正常切换到 model-b
    let body2 = json!({
        "model": "model-b",
        "messages": [
            {"role": "user", "content": "same first message"},
            {"role": "assistant", "content": "ag-A"},
            {"role": "user", "content": "switch to model-b"}
        ],
        "tools": tools
    })
    .to_string();
    let req2 = format!(
        "POST /route/antigravity/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body2.len(),
        body2
    );
    let resp2 = send_to_gateway_pipeline(app.clone(), req2.as_bytes()).await;
    assert!(resp2.contains("ag-B"));
    let (_, up2) = tokio::time::timeout(std::time::Duration::from_secs(5), rx_b)
        .await
        .expect("Antigravity same-session model switch must pass")
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&up2).unwrap()["model"],
        "model-b"
    );

    // 第 3 轮：单轮无 tools、小请求、指定 model-b 的后台探针 -> 改道至 default_binding (model-a)
    let body3 = json!({
        "model": "model-b",
        "messages": [{"role": "user", "content": "generate a title"}]
    })
    .to_string();
    let req3 = format!(
        "POST /route/antigravity/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body3.len(),
        body3
    );
    let resp3 = send_to_gateway_pipeline(app, req3.as_bytes()).await;
    assert!(resp3.contains("ag-A"));
    let (_, up3) = tokio::time::timeout(std::time::Duration::from_secs(5), rx_a.recv())
        .await
        .expect("Antigravity toolless small probe should redirect to default_binding")
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&up3).unwrap()["model"],
        "model-a"
    );
}

#[tokio::test]
async fn e2e_claude_desktop_set_model_probe_keeps_target_when_default_rate_limited() {
    let err_429 = json!({
        "type": "error",
        "error": {"type": "rate_limit_error", "message": "5h quota exhausted"}
    })
    .to_string();
    let title_reply = json!({
        "id": "msg_def_title",
        "type": "message",
        "role": "assistant",
        "model": "glm-5.4",
        "content": [{"type": "text", "text": "Title"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 12, "output_tokens": 3}
    })
    .to_string();

    // 默认绑定端口：第 1 次用于接收重定向过来的 title 后台任务（若 set_model 探针误改道过来，
    // 它会先吃掉 429 并导致断言失败！）。这里先只启动一个固定返回 429 的单次 mock 用来抓误改道，
    // 并通过额外独立测试验证正常标题生成会改道到默认绑定。
    let (port_429, mut rx_429) =
        start_mock_upstream_multi(1, "429 Too Many Requests", "application/json", err_429).await;

    let target_reply = json!({
        "id": "chat_oc_53",
        "object": "chat.completion",
        "model": "glm-5.3",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "ok"},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 27, "completion_tokens": 1}
    })
    .to_string();
    let (port_target, rx_target) =
        start_mock_upstream("200 OK", "application/json", target_reply).await;

    let sub_default = SubscriptionAccount {
        id: "sub_zhipu".into(),
        provider_id: "custom".into(),
        name: "GLM Zhipu".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", port_429),
        api_key: "sk-zhipu".into(),
        models: vec![ModelSpec::new("glm-5.4", 1000, 64, &["text"], &[])],
        ..Default::default()
    };
    let sub_target = SubscriptionAccount {
        id: "sub_ocgo".into(),
        provider_id: "custom".into(),
        name: "OpenCode Go".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", port_target),
        api_key: "sk-ocgo".into(),
        models: vec![ModelSpec::new("glm-5.3", 1000, 64, &["text"], &[])],
        ..Default::default()
    };

    // 7 个绑定使 OpenCode Go / glm-5.3 处于索引 6 -> 别名 claude-sonnet-5-5-providerdock-6
    let plan = AgentConfigPlan {
        agent_id: "claude-desktop".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding { sub_id: "sub_zhipu".into(), model_id: "glm-5.4".into() },
            AgentBinding { sub_id: "sub_zhipu".into(), model_id: "glm-5.4".into() },
            AgentBinding { sub_id: "sub_zhipu".into(), model_id: "glm-5.4".into() },
            AgentBinding { sub_id: "sub_zhipu".into(), model_id: "glm-5.4".into() },
            AgentBinding { sub_id: "sub_zhipu".into(), model_id: "glm-5.4".into() },
            AgentBinding { sub_id: "sub_zhipu".into(), model_id: "glm-5.4".into() },
            AgentBinding { sub_id: "sub_ocgo".into(), model_id: "glm-5.3".into() },
        ],
        default_binding: AgentBinding {
            sub_id: "sub_zhipu".into(),
            model_id: "glm-5.4".into(),
        },
        lock_auxiliary_model: true,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub_default.clone(), sub_target], vec![plan.clone()]);

    // 1. 模拟 Claude Desktop 切换模型时的 set_model 校验探测（max_tokens=1, stream=false, content-block 数组 + system 计费头）
    let probe_body = json!({
        "model": "claude-sonnet-5-5-providerdock-6",
        "max_tokens": 1,
        "stream": false,
        "system": [{"type": "text", "text": "x-anthropic-billing-header: cc_version=2.1.345"}],
        "messages": [{"role": "user", "content": [{"type": "text", "text": "quota"}]}]
    })
    .to_string();
    let probe_req = format!(
        "POST /route/claude-desktop/v1/messages?beta=true HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        probe_body.len(),
        probe_body
    );
    let probe_resp = send_to_gateway_pipeline(app, probe_req.as_bytes()).await;
    assert!(
        probe_resp.starts_with("HTTP/1.1 200"),
        "expected set_model probe to succeed on target binding, got: {probe_resp}"
    );
    let (_up_head, up_body) = tokio::time::timeout(std::time::Duration::from_secs(5), rx_target)
        .await
        .expect("set_model probe should reach target OpenCode Go upstream")
        .unwrap();
    let up_json: Value = serde_json::from_str(&up_body).unwrap();
    assert_eq!(up_json["model"], "glm-5.3");
    assert_eq!(up_json["max_tokens"], 1);
    assert!(
        rx_429.try_recv().is_err(),
        "rate-limited default binding must NOT receive the set_model probe"
    );

    // 2. 同时验证普通无工具单轮后台任务（如 claude-haiku-5-5 标题生成，max_tokens=64）仍按方案 A 改道到默认绑定
    let (port_title, rx_title) =
        start_mock_upstream("200 OK", "application/json", title_reply).await;
    let sub_def_title = SubscriptionAccount {
        id: "sub_zhipu".into(),
        provider_id: "custom".into(),
        name: "GLM Zhipu".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", port_title),
        api_key: "sk-zhipu".into(),
        models: vec![ModelSpec::new("glm-5.4", 1000, 64, &["text"], &[])],
        ..Default::default()
    };
    let closed_port = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let sub_haiku = SubscriptionAccount {
        id: "sub_haiku".into(),
        provider_id: "custom".into(),
        name: "Haiku".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", closed_port),
        api_key: "sk-h".into(),
        models: vec![ModelSpec::new("haiku-model", 200, 8, &["text"], &[])],
        ..Default::default()
    };
    let plan2 = AgentConfigPlan {
        agent_id: "claude-desktop".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding { sub_id: "sub_zhipu".into(), model_id: "glm-5.4".into() },
            AgentBinding { sub_id: "sub_zhipu".into(), model_id: "glm-5.4".into() },
            AgentBinding { sub_id: "sub_haiku".into(), model_id: "haiku-model".into() },
        ],
        default_binding: AgentBinding {
            sub_id: "sub_zhipu".into(),
            model_id: "glm-5.4".into(),
        },
        lock_auxiliary_model: true,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app2 = crate::state::AppInner::new_in_memory(vec![sub_def_title, sub_haiku], vec![plan2]);
    let title_body = json!({
        "model": "claude-haiku-5-5",
        "max_tokens": 64,
        "messages": [{"role": "user", "content": "Generate a short title"}]
    })
    .to_string();
    let title_req = format!(
        "POST /route/claude-desktop/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        title_body.len(),
        title_body
    );
    let title_resp = send_to_gateway_pipeline(app2, title_req.as_bytes()).await;
    assert!(title_resp.starts_with("HTTP/1.1 200"));
    let (_, up_title) = tokio::time::timeout(std::time::Duration::from_secs(5), rx_title)
        .await
        .expect("title background task should still redirect to default_binding")
        .unwrap();
    assert_eq!(serde_json::from_str::<Value>(&up_title).unwrap()["model"], "glm-5.4");
}

#[tokio::test]
async fn e2e_antigravity_openai_availability_probe_keeps_target_binding() {
    let reply_b = json!({
        "id": "chat_ag_probe",
        "object": "chat.completion",
        "model": "model-b",
        "choices": [{"index": 0, "message": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 1}
    })
    .to_string();
    let (port_b, rx_b) = start_mock_upstream("200 OK", "application/json", reply_b).await;

    let closed_port = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };

    let sub_a = SubscriptionAccount {
        id: "sub_ag_a".into(),
        provider_id: "custom".into(),
        name: "AG A".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", closed_port),
        api_key: "sk-a".into(),
        models: vec![ModelSpec::new("model-a", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let sub_b = SubscriptionAccount {
        id: "sub_ag_b".into(),
        provider_id: "custom".into(),
        name: "AG B".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", port_b),
        api_key: "sk-b".into(),
        models: vec![ModelSpec::new("model-b", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "antigravity".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding { sub_id: "sub_ag_a".into(), model_id: "model-a".into() },
            AgentBinding { sub_id: "sub_ag_b".into(), model_id: "model-b".into() },
        ],
        default_binding: AgentBinding { sub_id: "sub_ag_a".into(), model_id: "model-a".into() },
        lock_auxiliary_model: true,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub_a, sub_b], vec![plan]);

    let body = json!({
        "model": "model-b",
        "max_completion_tokens": 1,
        "messages": [
            {"role": "system", "content": "health"},
            {"role": "user", "content": "ping"}
        ]
    })
    .to_string();
    let raw_req = format!(
        "POST /route/antigravity/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(),
        body
    );
    let resp = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    assert!(resp.starts_with("HTTP/1.1 200"), "got: {resp}");
    let (_, up) = tokio::time::timeout(std::time::Duration::from_secs(5), rx_b)
        .await
        .expect("OpenAI availability probe should stay on model-b")
        .unwrap();
    assert_eq!(serde_json::from_str::<Value>(&up).unwrap()["model"], "model-b");
}

// =========================================================================
// Thinking tier mapping: end-to-end gateway rewrites
// =========================================================================

fn chat_reply_for_thinking_test() -> String {
    json!({
        "id": "chatcmpl_thinking",
        "object": "chat.completion",
        "model": "glm-5.4",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "ok"},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 12, "completion_tokens": 8}
    })
    .to_string()
}

#[tokio::test]
async fn e2e_antigravity_thinking_mapping_rewrites_extra_to_model_max() {
    let (up_port, up_rx) =
        start_mock_upstream("200 OK", "application/json", chat_reply_for_thinking_test()).await;
    let sub = SubscriptionAccount {
        id: "sub_glm".into(),
        provider_id: "custom".into(),
        name: "GLM".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", up_port),
        api_key: "sk-test".into(),
        models: vec![ModelSpec::new(
            "glm-5.4",
            128,
            16,
            &["text"],
            &["none", "low", "high", "max"],
        )],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "antigravity".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_glm".into(),
            model_id: "glm-5.4".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub_glm".into(),
            model_id: "glm-5.4".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: crate::model::ThinkingFallbackDirection::Up,
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    // Antigravity 为 PassthroughIdentity，保持请求原样透传。
    let body = json!({
        "model": "glm-5.4",
        "messages": [{"role": "user", "content": "hi"}],
        "reasoning_effort": "xhigh",
        "stream": false,
    })
    .to_string();
    let raw_req = format!(
        "POST /route/antigravity/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(), body
    );
    let resp = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    assert!(resp.contains("200 OK"), "{}", resp);
    let (_, up_body) = up_rx.await.unwrap();
    let up: Value = serde_json::from_str(&up_body).unwrap();
    assert_eq!(up["reasoning_effort"], "xhigh");
    assert_eq!(up["model"], "glm-5.4");
}

#[tokio::test]
async fn e2e_antigravity_thinking_mapping_absent_keeps_body_unchanged() {
    let (up_port, up_rx) =
        start_mock_upstream("200 OK", "application/json", chat_reply_for_thinking_test()).await;
    let sub = SubscriptionAccount {
        id: "sub_glm".into(),
        provider_id: "custom".into(),
        name: "GLM".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", up_port),
        api_key: "sk-test".into(),
        models: vec![ModelSpec::new(
            "glm-5.4",
            128,
            16,
            &["text"],
            &["none", "low", "high", "max"],
        )],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "antigravity".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_glm".into(),
            model_id: "glm-5.4".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub_glm".into(),
            model_id: "glm-5.4".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: crate::model::ThinkingFallbackDirection::Up,
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    // 未携带思考字段时保持原样，不注入任何参数。
    let body = json!({
        "model": "glm-5.4",
        "messages": [{"role": "user", "content": "hi"}],
        "stream": false,
    })
    .to_string();
    let raw_req = format!(
        "POST /route/antigravity/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(), body
    );
    let resp = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    assert!(resp.contains("200 OK"), "{}", resp);
    let (_, up_body) = up_rx.await.unwrap();
    let up: Value = serde_json::from_str(&up_body).unwrap();
    assert!(up.get("reasoning_effort").is_none());
}

#[tokio::test]
async fn e2e_antigravity_variant_suffix_is_normalized_before_routing() {
    let (up_port, up_rx) =
        start_mock_upstream("200 OK", "application/json", chat_reply_for_thinking_test()).await;
    let sub = SubscriptionAccount {
        id: "sub_glm".into(),
        provider_id: "custom".into(),
        name: "GLM".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", up_port),
        api_key: "sk-test".into(),
        models: vec![ModelSpec::new(
            "glm-5.4",
            128,
            16,
            &["text"],
            &["none", "low", "high", "max"],
        )],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "antigravity".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_glm".into(),
            model_id: "glm-5.4".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub_glm".into(),
            model_id: "glm-5.4".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: crate::model::ThinkingFallbackDirection::Up,
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    // 内置模型变体名 glm-5.4-xhigh：路由先剥离后缀匹配裸 ID，思考档位从后缀识别。
    let body = json!({
        "model": "glm-5.4-xhigh",
        "messages": [{"role": "user", "content": "hi"}],
        "stream": false,
    })
    .to_string();
    let raw_req = format!(
        "POST /route/antigravity/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(), body
    );
    let resp = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    assert!(resp.contains("200 OK"), "{}", resp);
    let (_, up_body) = up_rx.await.unwrap();
    let up: Value = serde_json::from_str(&up_body).unwrap();
    assert_eq!(up["model"], "glm-5.4");
    assert!(up.get("reasoning_effort").is_none());
}

#[tokio::test]
async fn e2e_claude_desktop_anthropic_to_chat_mapping_survives_translation() {
    let (up_port, up_rx) =
        start_mock_upstream("200 OK", "application/json", chat_reply_for_thinking_test()).await;
    let sub = SubscriptionAccount {
        id: "sub_glm".into(),
        provider_id: "custom".into(),
        name: "GLM".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", up_port),
        api_key: "sk-test".into(),
        models: vec![ModelSpec::new(
            "glm-5.4",
            128,
            16,
            &["text"],
            &["none", "low", "high", "max"],
        )],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "claude-desktop".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_glm".into(),
            model_id: "glm-5.4".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub_glm".into(),
            model_id: "glm-5.4".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: crate::model::ThinkingFallbackDirection::Up,
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    // Claude Desktop 内部别名 + Anthropic thinking budget（High=16384），跨协议到 OpenAI Chat。
    let body = json!({
        "model": "claude-sonnet-5-5",
        "max_tokens": 4096,
        "messages": [{"role": "user", "content": "hi"}],
        "thinking": {"type": "enabled", "budget_tokens": 16384},
        "stream": false,
    })
    .to_string();
    let raw_req = format!(
        "POST /route/claude-desktop/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(), body
    );
    let resp = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    assert!(resp.contains("200 OK"), "{}", resp);
    let (_, up_body) = up_rx.await.unwrap();
    let up: Value = serde_json::from_str(&up_body).unwrap();
    assert_eq!(up["reasoning_effort"], "high");
    assert_eq!(up["model"], "glm-5.4");
}

#[tokio::test]
async fn e2e_opencode_auto_fallback_direction_up_and_down() {
    use crate::model::ThinkingFallbackDirection;
    for (dir, req_effort, expected) in [
        (ThinkingFallbackDirection::Up, "medium", "high"),
        (ThinkingFallbackDirection::Up, "xhigh", "max"),
        (ThinkingFallbackDirection::Down, "medium", "low"),
        (ThinkingFallbackDirection::Down, "xhigh", "high"),
    ] {
        let (up_port, up_rx) =
            start_mock_upstream("200 OK", "application/json", chat_reply_for_thinking_test()).await;
        let sub = SubscriptionAccount {
            id: "sub_glm".into(),
            provider_id: "custom".into(),
            name: "GLM".into(),
            protocol: "OpenAI Chat".into(),
            endpoint: format!("http://127.0.0.1:{}/v1", up_port),
            api_key: "sk-test".into(),
            models: vec![ModelSpec::new(
                "glm-5.4",
                128,
                16,
                &["text"],
                &["none", "low", "high", "max"],
            )],
            ..Default::default()
        };
        let plan = AgentConfigPlan {
            agent_id: "opencode".into(),
            enabled: true,
            route_mode: "proxy".into(),
            gateway_port: 18080,
            bindings: vec![AgentBinding {
                sub_id: "sub_glm".into(),
                model_id: "glm-5.4".into(),
            }],
            default_binding: AgentBinding {
                sub_id: "sub_glm".into(),
                model_id: "glm-5.4".into(),
            },
            lock_auxiliary_model: false,
            env: Default::default(),
            thinking_fallback_direction: dir,
        };
        let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);
        let body = json!({
            "model": "glm-5.4",
            "messages": [{"role": "user", "content": "hi"}],
            "reasoning_effort": req_effort,
            "stream": false,
        })
        .to_string();
        let raw_req = format!(
            "POST /route/opencode/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
            body.len(), body
        );
        let resp = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
        assert!(resp.contains("200 OK"), "{}", resp);
        let (_, up_body) = up_rx.await.unwrap();
        let up: Value = serde_json::from_str(&up_body).unwrap();
        assert_eq!(
            up["reasoning_effort"], expected,
            "dir={:?} req={}", dir, req_effort
        );
    }
}

#[tokio::test]
async fn e2e_anthropic_exact_match_preserves_native_payload() {
    let anth_reply = json!({
        "id": "msg_exact",
        "type": "message",
        "role": "assistant",
        "model": "glm-5.4",
        "content": [{"type": "text", "text": "ok"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 8, "output_tokens": 2}
    })
    .to_string();
    let (up_port, up_rx) =
        start_mock_upstream("200 OK", "application/json", anth_reply).await;
    let sub = SubscriptionAccount {
        id: "sub_glm".into(),
        provider_id: "custom".into(),
        name: "GLM".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", up_port),
        api_key: "sk-test".into(),
        models: vec![ModelSpec::new(
            "glm-5.4",
            128,
            16,
            &["text"],
            &["none", "low", "high"],
        )],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "claude-desktop".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_glm".into(),
            model_id: "glm-5.4".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub_glm".into(),
            model_id: "glm-5.4".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: crate::model::ThinkingFallbackDirection::Up,
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    // 精确命中 high：透传时不得改写原生 adaptive / output_config.effort。
    let body = json!({
        "model": "claude-sonnet-5-5",
        "max_tokens": 8192,
        "messages": [{"role": "user", "content": "hi"}],
        "output_config": {"effort": "high"},
        "thinking": {"type": "adaptive"},
        "stream": false,
    })
    .to_string();
    let raw_req = format!(
        "POST /route/claude-desktop/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(), body
    );
    let resp = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    assert!(resp.contains("200 OK"), "{}", resp);
    let (_, up_body) = up_rx.await.unwrap();
    let up: Value = serde_json::from_str(&up_body).unwrap();
    assert_eq!(up["thinking"]["type"], "adaptive");
    assert_eq!(up["output_config"]["effort"], "high");
}

#[tokio::test]
async fn e2e_anthropic_explicit_off_mapping_removes_thinking() {
    let anth_reply = json!({
        "id": "msg_off",
        "type": "message",
        "role": "assistant",
        "model": "glm-5.4",
        "content": [{"type": "text", "text": "ok"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 8, "output_tokens": 2}
    })
    .to_string();
    let (up_port, up_rx) =
        start_mock_upstream("200 OK", "application/json", anth_reply).await;
    let sub = SubscriptionAccount {
        id: "sub_glm".into(),
        provider_id: "custom".into(),
        name: "GLM".into(),
        protocol: "Anthropic".into(),
        endpoint: format!("http://127.0.0.1:{}", up_port),
        api_key: "sk-test".into(),
        models: vec![ModelSpec::new(
            "glm-5.4",
            128,
            16,
            &["text"],
            &["none", "low", "high"],
        )],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "claude-desktop".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_glm".into(),
            model_id: "glm-5.4".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub_glm".into(),
            model_id: "glm-5.4".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: crate::model::ThinkingFallbackDirection::Up,
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    // output_config.effort 明确关闭，但 thinking 仍声称 enabled：关闭映射必须清理两者。
    let body = json!({
        "model": "claude-sonnet-5-5",
        "max_tokens": 8192,
        "messages": [{"role": "user", "content": "hi"}],
        "output_config": {"effort": "none"},
        "thinking": {"type": "enabled", "budget_tokens": 8192},
        "stream": false,
    })
    .to_string();
    let raw_req = format!(
        "POST /route/claude-desktop/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(), body
    );
    let resp = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    assert!(resp.contains("200 OK"), "{}", resp);
    let (_, up_body) = up_rx.await.unwrap();
    let up: Value = serde_json::from_str(&up_body).unwrap();
    assert!(up.get("thinking").is_none(), "thinking must be removed: {}", up_body);
    assert!(up.pointer("/output_config/effort").is_none());
}

#[tokio::test]
async fn e2e_antigravity_custom_model_id_ending_in_high_is_not_stripped() {
    let (up_port, up_rx) = start_mock_upstream(
        "200 OK",
        "application/json",
        chat_reply_for_thinking_test(),
    )
    .await;
    let sub = SubscriptionAccount {
        id: "sub_custom".into(),
        provider_id: "custom".into(),
        name: "Custom".into(),
        protocol: "OpenAI Chat".into(),
        endpoint: format!("http://127.0.0.1:{}/v1", up_port),
        api_key: "sk-test".into(),
        models: vec![ModelSpec::new(
            "acme-chat-high",
            128,
            16,
            &["text"],
            &["none", "low", "high"],
        )],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "antigravity".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_custom".into(),
            model_id: "acme-chat-high".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub_custom".into(),
            model_id: "acme-chat-high".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: crate::model::ThinkingFallbackDirection::Up,
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    // 模型 ID 本身以 -high 结尾，且请求带 High 档：不能把 ID 误剥成 acme-chat。
    let body = json!({
        "model": "acme-chat-high",
        "messages": [{"role": "user", "content": "hi"}],
        "reasoning_effort": "high",
        "stream": false,
    })
    .to_string();
    let raw_req = format!(
        "POST /route/antigravity/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        body.len(), body
    );
    let resp = send_to_gateway_pipeline(app, raw_req.as_bytes()).await;
    assert!(resp.contains("200 OK"), "{}", resp);
    let (_, up_body) = up_rx.await.unwrap();
    let up: Value = serde_json::from_str(&up_body).unwrap();
    assert_eq!(up["model"], "acme-chat-high");
    assert_eq!(up["reasoning_effort"], "high");
}

#[tokio::test]
async fn gateway_command_provider_always_sends_commandcode_session_id() {
    let resp_body = r#"{"id":"cmpl-1","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":1,"total_tokens":4}}"#.to_string();
    let (port, mut rx) =
        start_mock_upstream_multi(3, "200 OK", "application/json", resp_body).await;

    let sub = SubscriptionAccount {
        id: "sub_cmd".into(),
        provider_id: "command".into(),
        name: "Command Code".into(),
        protocol: "OpenAI".into(),
        endpoint: format!("http://127.0.0.1:{}/provider/v1", port),
        api_key: "cmd_test".into(),
        models: vec![ModelSpec::new("gpt-5-codex", 200, 32, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "pi".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![AgentBinding {
            sub_id: "sub_cmd".into(),
            model_id: "gpt-5-codex".into(),
        }],
        default_binding: AgentBinding {
            sub_id: "sub_cmd".into(),
            model_id: "gpt-5-codex".into(),
        },
        lock_auxiliary_model: false,
        env: Default::default(),
        thinking_fallback_direction: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![sub], vec![plan]);

    // Turn 1 & Turn 2 without any client session header: gateway derives a stable session ID.
    let turn1 = json!({
        "model": "gpt-5-codex",
        "messages": [{"role": "user", "content": "hello world"}]
    })
    .to_string();
    let req1 = format!(
        "POST /route/pi/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        turn1.len(),
        turn1
    );
    let resp1 = send_to_gateway_pipeline(app.clone(), req1.as_bytes()).await;
    assert!(resp1.starts_with("HTTP/1.1 200"), "got: {resp1}");
    let (head1, _) = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();

    let turn2 = json!({
        "model": "gpt-5-codex",
        "messages": [
            {"role": "user", "content": "hello world"},
            {"role": "assistant", "content": "ok"},
            {"role": "user", "content": "follow up"}
        ]
    })
    .to_string();
    let req2 = format!(
        "POST /route/pi/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        turn2.len(),
        turn2
    );
    let resp2 = send_to_gateway_pipeline(app.clone(), req2.as_bytes()).await;
    assert!(resp2.starts_with("HTTP/1.1 200"), "got: {resp2}");
    let (head2, _) = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();

    let extract_hdr = |head: &str| -> Option<String> {
        head.lines().find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.trim().eq_ignore_ascii_case("commandcode-session-id") {
                Some(v.trim().to_string())
            } else {
                None
            }
        })
    };
    let sid1 = extract_hdr(&head1).expect("CommandCode-Session-Id missing on turn 1");
    let sid2 = extract_hdr(&head2).expect("CommandCode-Session-Id missing on turn 2");
    assert_eq!(sid1, sid2, "session ID should remain stable across turns");
    assert!(sid1.starts_with("ses_"));

    // Turn with explicit CommandCode-Session-Id header: preserved upstream.
    let req3 = format!(
        "POST /route/pi/v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nCommandCode-Session-Id: explicit-cmd-ses-99\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
        turn1.len(),
        turn1
    );
    let resp3 = send_to_gateway_pipeline(app, req3.as_bytes()).await;
    assert!(resp3.starts_with("HTTP/1.1 200"), "got: {resp3}");
    let (head3, _) = tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        extract_hdr(&head3).as_deref(),
        Some("explicit-cmd-ses-99")
    );
}

#[tokio::test]
async fn gateway_enforces_auth_origin_host_content_type_and_path_traversal() {
    let app = crate::state::AppInner::new_in_memory(vec![], vec![]);
    app.gateway.set_expected_auth_token(Some("secret-gw-token".into()));

    // Missing token -> 401
    let r_no_tok = send_to_gateway_pipeline(
        app.clone(),
        b"GET /route/claude/v1/models HTTP/1.1\r\nHost: 127.0.0.1:18080\r\n\r\n",
    )
    .await;
    assert!(r_no_tok.starts_with("HTTP/1.1 401"), "got: {r_no_tok}");

    // Wrong token -> 401
    let r_bad_tok = send_to_gateway_pipeline(
        app.clone(),
        b"GET /route/claude/v1/models HTTP/1.1\r\nHost: 127.0.0.1:18080\r\nAuthorization: Bearer wrong\r\n\r\n",
    )
    .await;
    assert!(r_bad_tok.starts_with("HTTP/1.1 401"), "got: {r_bad_tok}");

    // Valid Bearer token -> passes auth gate (reaches /v1/models local handler -> 200)
    let r_ok_bearer = send_to_gateway_pipeline(
        app.clone(),
        b"GET /route/claude/v1/models HTTP/1.1\r\nHost: 127.0.0.1:18080\r\nAuthorization: Bearer secret-gw-token\r\n\r\n",
    )
    .await;
    assert!(r_ok_bearer.starts_with("HTTP/1.1 200"), "got: {r_ok_bearer}");

    // Valid x-api-key -> passes auth gate
    let r_ok_apikey = send_to_gateway_pipeline(
        app.clone(),
        b"GET /route/claude/v1/models HTTP/1.1\r\nHost: localhost:18080\r\nx-api-key: secret-gw-token\r\n\r\n",
    )
    .await;
    assert!(r_ok_apikey.starts_with("HTTP/1.1 200"), "got: {r_ok_apikey}");

    // Origin header -> 403
    let r_origin = send_to_gateway_pipeline(
        app.clone(),
        b"GET /route/claude/v1/models HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://evil.example\r\nAuthorization: Bearer secret-gw-token\r\n\r\n",
    )
    .await;
    assert!(r_origin.starts_with("HTTP/1.1 403"), "got: {r_origin}");

    // DNS rebinding Host header -> 403
    let r_host = send_to_gateway_pipeline(
        app.clone(),
        b"GET /route/claude/v1/models HTTP/1.1\r\nHost: rebind.attacker.example:18080\r\nAuthorization: Bearer secret-gw-token\r\n\r\n",
    )
    .await;
    assert!(r_host.starts_with("HTTP/1.1 403"), "got: {r_host}");

    // CORS simple Content-Type: text/plain -> 415
    let r_ct = send_to_gateway_pipeline(
        app.clone(),
        b"POST /route/claude/v1/messages HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: text/plain\r\nAuthorization: Bearer secret-gw-token\r\nContent-Length: 2\r\n\r\n{}",
    )
    .await;
    assert!(r_ct.starts_with("HTTP/1.1 415"), "got: {r_ct}");

    // Path traversal -> 400
    let r_trav = send_to_gateway_pipeline(
        app.clone(),
        b"GET /route/custom/../../admin HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer secret-gw-token\r\n\r\n",
    )
    .await;
    assert!(r_trav.starts_with("HTTP/1.1 400"), "got: {r_trav}");

    // Health endpoint remains unauthenticated
    let r_health = send_to_gateway_pipeline(
        app,
        b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
    )
    .await;
    assert!(r_health.starts_with("HTTP/1.1 200"), "got: {r_health}");
}

#[tokio::test]
async fn gateway_api_key_setting_toggles_auth_verification() {
    let app = crate::state::AppInner::new_in_memory(vec![], vec![]);

    // Configure an API key -> missing token must return 401, matching token returns 200.
    let msg_set = crate::ops::settings::set_gateway_api_key(&app, "  sk-pd-test-key  ");
    assert!(msg_set.starts_with('✓'), "unexpected toast: {msg_set}");
    assert_eq!(
        crate::ops::settings::get_settings(&app)["gatewayApiKey"],
        serde_json::json!("sk-pd-test-key")
    );

    let r_unauth = send_to_gateway_pipeline(
        app.clone(),
        b"GET /route/claude/v1/models HTTP/1.1\r\nHost: 127.0.0.1:18080\r\n\r\n",
    )
    .await;
    assert!(r_unauth.starts_with("HTTP/1.1 401"), "got: {r_unauth}");

    let r_auth = send_to_gateway_pipeline(
        app.clone(),
        b"GET /route/claude/v1/models HTTP/1.1\r\nHost: 127.0.0.1:18080\r\nAuthorization: Bearer sk-pd-test-key\r\n\r\n",
    )
    .await;
    assert!(r_auth.starts_with("HTTP/1.1 200"), "got: {r_auth}");

    // Leave blank -> API key verification disabled.
    let msg_clear = crate::ops::settings::set_gateway_api_key(&app, "   ");
    assert!(msg_clear.starts_with('✓'), "unexpected toast: {msg_clear}");
    assert_eq!(
        crate::ops::settings::get_settings(&app)["gatewayApiKey"],
        serde_json::json!("")
    );

    let r_open = send_to_gateway_pipeline(
        app,
        b"GET /route/claude/v1/models HTTP/1.1\r\nHost: 127.0.0.1:18080\r\n\r\n",
    )
    .await;
    assert!(r_open.starts_with("HTTP/1.1 200"), "got: {r_open}");
}

#[tokio::test]
async fn gateway_allow_lan_controls_bind_addr_and_private_host_headers() {
    let app = crate::state::AppInner::new_in_memory(vec![], vec![]);
    assert!(!app.gateway.allow_lan());
    assert_eq!(app.gateway.bind_addr(), "127.0.0.1");

    // Disabled by default: LAN Host header is rejected with 403.
    let r_blocked = send_to_gateway_pipeline(
        app.clone(),
        b"GET /route/claude/v1/models HTTP/1.1\r\nHost: 192.168.1.25:18080\r\n\r\n",
    )
    .await;
    assert!(r_blocked.starts_with("HTTP/1.1 403"), "got: {r_blocked}");

    // Enable LAN access via setting.
    let msg = crate::ops::settings::set_setting_value(&app, "gatewayAllowLan", "true");
    assert!(msg.is_empty(), "unexpected error: {msg}");
    assert!(app.gateway.allow_lan());
    assert_eq!(app.gateway.bind_addr(), "0.0.0.0");

    // Private IPv4 and .local mDNS Host headers are allowed.
    let r_lan_ip = send_to_gateway_pipeline(
        app.clone(),
        b"GET /route/claude/v1/models HTTP/1.1\r\nHost: 192.168.1.25:18080\r\n\r\n",
    )
    .await;
    assert!(r_lan_ip.starts_with("HTTP/1.1 200"), "got: {r_lan_ip}");

    let r_mdns = send_to_gateway_pipeline(
        app.clone(),
        b"GET /route/claude/v1/models HTTP/1.1\r\nHost: mac-studio.local:18080\r\n\r\n",
    )
    .await;
    assert!(r_mdns.starts_with("HTTP/1.1 200"), "got: {r_mdns}");

    // External DNS rebinding domain remains blocked even when LAN is enabled.
    let r_rebind = send_to_gateway_pipeline(
        app,
        b"GET /route/claude/v1/models HTTP/1.1\r\nHost: rebind.attacker.example:18080\r\n\r\n",
    )
    .await;
    assert!(r_rebind.starts_with("HTTP/1.1 403"), "got: {r_rebind}");
}
