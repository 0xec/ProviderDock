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
        env: Default::default(),
    };
    let cd = agents::registry().get("claude-desktop").unwrap();
    let route = resolve_route(
        &[sub],
        &[plan],
        cd.as_ref(),
        "claude-desktop",
        "claude-sonnet-4-5[1m]",
        None,
        None,
        0,
    );
    assert!(route.found);
    assert_eq!(route.model_id, "deepseek-chat");
    assert_eq!(route.provider.unwrap().id(), "deepseek");
    assert!(!route.session_redirected);
}

#[test]
fn session_lock_redirects_background_model_to_locked_binding() {
    use crate::gateway::session_lock::SessionModelLock;
    let sub_a = SubscriptionAccount {
        id: "sub_a".into(),
        provider_id: "deepseek".into(),
        name: "A".into(),
        endpoint: "https://api.deepseek.com/v1".into(),
        models: vec![ModelSpec::new("model-a", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let sub_b = SubscriptionAccount {
        id: "sub_b".into(),
        provider_id: "glm".into(),
        name: "B".into(),
        endpoint: "https://open.bigmodel.cn/api/paas/v4".into(),
        models: vec![ModelSpec::new("hy4-flash", 128, 8, &["text"], &[])],
        ..Default::default()
    };
    let plan = AgentConfigPlan {
        agent_id: "antigravity".into(),
        enabled: true,
        route_mode: "proxy".into(),
        gateway_port: 18080,
        bindings: vec![
            AgentBinding { sub_id: "sub_a".into(), model_id: "model-a".into() },
            AgentBinding { sub_id: "sub_b".into(), model_id: "hy4-flash".into() },
        ],
        default_binding: AgentBinding { sub_id: "sub_a".into(), model_id: "model-a".into() },
        env: Default::default(),
    };
    let ag = agents::registry().get("antigravity").unwrap();
    let mut lock = SessionModelLock::default();

    // 会话首条请求（主对话，model-a）：锁定 model-a。
    let r1 = resolve_route(
        &[sub_a.clone(), sub_b.clone()],
        std::slice::from_ref(&plan),
        ag.as_ref(),
        "antigravity",
        "model-a",
        Some(&mut lock),
        Some("ses_x"),
        1000,
    );
    assert!(r1.found && !r1.session_redirected);
    assert_eq!(r1.model_id, "model-a");

    // 同会话第二条请求携带 hy4-flash（后台征用）：改道回锁定的 model-a。
    let r2 = resolve_route(
        &[sub_a.clone(), sub_b.clone()],
        std::slice::from_ref(&plan),
        ag.as_ref(),
        "antigravity",
        "hy4-flash",
        Some(&mut lock),
        Some("ses_x"),
        1001,
    );
    assert!(r2.found && r2.session_redirected);
    assert_eq!(r2.model_id, "model-a");
    assert_eq!(r2.original_model, "hy4-flash");
    assert_eq!(r2.sub.unwrap().id, "sub_a");

    // 新会话（后台通道独立会话）首条 hy4-flash：正常按绑定解析，不改道。
    let r3 = resolve_route(
        &[sub_a, sub_b],
        &[plan],
        ag.as_ref(),
        "antigravity",
        "hy4-flash",
        Some(&mut lock),
        Some("ses_y"),
        1002,
    );
    assert!(r3.found && !r3.session_redirected);
    assert_eq!(r3.model_id, "hy4-flash");
    assert_eq!(r3.sub.unwrap().id, "sub_b");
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

async fn start_mock_upstream(
    response_status: &'static str,
    content_type: &'static str,
    response_body: String,
) -> (u16, tokio::sync::oneshot::Receiver<(String, String)>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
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
                        if let Some(rest) = l.trim().to_lowercase().strip_prefix("content-length:")
                        {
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
        let _ = tx.send((req_head, req_body));

        let resp = format!(
            "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            response_status,
            content_type,
            response_body.len(),
            response_body
        );
        let _ = sock.write_all(resp.as_bytes()).await;
        let _ = sock.shutdown().await;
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
        env: Default::default(),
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
        env: Default::default(),
    };
    let app = crate::state::AppInner::new_in_memory(vec![default_sub, probe_sub], vec![plan]);

    // Claude Desktop 健康检查：索引 2 的别名 claude-haiku-4-5 对应 sub_probe/model-b。
    let body = json!({
        "model": "claude-haiku-4-5",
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
        env: Default::default(),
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
        env: Default::default(),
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
        env: Default::default(),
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
        env: Default::default(),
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

