use crate::model::*;
use crate::protocol::{self, codec_for, SseParser};
use crate::providers;
use serde_json::{json, Value};

// =========================================================================
// 3. Protocol IR & Bidirectional Codecs (3x3 Request / Response / Stream)
// =========================================================================

#[test]
fn codec_openai_chat_to_anthropic_and_back_with_tools_and_images() {
    let chat = codec_for(WireProtocol::OpenAiChat);
    let anth = codec_for(WireProtocol::Anthropic);

    let chat_req = json!({
        "model": "claude-sonnet-4",
        "stream": true,
        "max_tokens": 2048,
        "reasoning_effort": "medium",
        "messages": [
            {"role": "system", "content": "You are helpful."},
            {"role": "user", "content": [
                {"type": "text", "text": "Inspect this image"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,iVBORw0KGgo="}}
            ]},
            {"role": "assistant", "content": null, "tool_calls": [{
                "id": "call_1",
                "type": "function",
                "function": {"name": "read_file", "arguments": "{\"path\":\"README.md\"}"}
            }]},
            {"role": "tool", "tool_call_id": "call_1", "content": "Hello world"}
        ],
        "tools": [{
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a file",
                "parameters": {"type": "object", "properties": {"path": {"type": "string"}}}
            }
        }],
        "tool_choice": "auto"
    });

    let ir = chat.decode_request(&chat_req).unwrap();
    assert_eq!(ir.system.len(), 1);
    assert_eq!(ir.tools.len(), 1);
    assert_eq!(ir.messages.len(), 3);

    let anth_req = anth.encode_request(&ir).unwrap();
    assert_eq!(anth_req["system"], "You are helpful.");
    assert_eq!(anth_req["thinking"]["type"], "enabled");
    // Client's explicit max_tokens (2048) is preserved; the thinking budget is
    // clamped below it instead of raising max_tokens above the client limit.
    assert_eq!(anth_req["max_tokens"], 2048);
    assert_eq!(anth_req["thinking"]["budget_tokens"], 2047);
    assert_eq!(anth_req["tools"][0]["name"], "read_file");
    assert!(anth_req["tools"][0]["input_schema"].is_object());

    // Non-streaming Anthropic response -> Canonical -> OpenAI Chat response
    let anth_resp = json!({
        "id": "msg_123",
        "type": "message",
        "role": "assistant",
        "model": "claude-sonnet-4",
        "content": [
            {"type": "thinking", "thinking": "Let me check...", "signature": "sig_xyz"},
            {"type": "text", "text": "Done!"},
            {"type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {"path": "a.rs"}}
        ],
        "stop_reason": "tool_use",
        "usage": {"input_tokens": 100, "output_tokens": 40, "cache_read_input_tokens": 20}
    });
    let ir_resp = anth.decode_response(&anth_resp).unwrap();
    let chat_resp = chat.encode_response(&ir_resp).unwrap();
    assert_eq!(chat_resp["choices"][0]["message"]["content"], "Done!");
    assert_eq!(
        chat_resp["choices"][0]["message"]["reasoning_content"],
        "Let me check..."
    );
    assert_eq!(
        chat_resp["choices"][0]["message"]["tool_calls"][0]["function"]["name"],
        "read_file"
    );
    assert_eq!(chat_resp["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(chat_resp["usage"]["prompt_tokens"], 120);
    assert_eq!(chat_resp["usage"]["completion_tokens"], 40);
}

#[test]
fn codec_openai_responses_to_anthropic_and_back() {
    let responses = codec_for(WireProtocol::OpenAiResponses);
    let anth = codec_for(WireProtocol::Anthropic);

    let resp_req = json!({
        "model": "gpt-5-codex",
        "instructions": "Be concise.",
        "stream": false,
        "max_output_tokens": 4096,
        "reasoning": {"effort": "high"},
        "input": [
            {"type": "message", "role": "user", "content": [{"type": "input_text", "text": "Run tests"}]},
            {"type": "function_call", "call_id": "fc_1", "name": "shell", "arguments": "{\"cmd\":\"cargo test\"}"},
            {"type": "function_call_output", "call_id": "fc_1", "output": "ok"}
        ],
        "tools": [
            {"type": "function", "name": "shell", "description": "Run shell", "parameters": {"type": "object"}}
        ]
    });

    let ir = responses.decode_request(&resp_req).unwrap();
    assert_eq!(ir.system[0].text, "Be concise.");
    assert_eq!(ir.tools[0].name, "shell");

    let anth_req = anth.encode_request(&ir).unwrap();
    assert_eq!(anth_req["system"], "Be concise.");
    assert_eq!(anth_req["tools"][0]["name"], "shell");
    assert_eq!(anth_req["messages"][1]["content"][0]["type"], "tool_use");
    assert_eq!(anth_req["messages"][2]["content"][0]["type"], "tool_result");

    // Reject stateful previous_response_id on cross-protocol decode
    let stateful_err = responses.decode_request(&json!({
        "model": "gpt-5",
        "previous_response_id": "resp_prev_123",
        "input": "continue"
    }));
    assert!(stateful_err.is_err());
    assert_eq!(stateful_err.unwrap_err().status, 400);
}

#[test]
fn passthrough_fast_path_preserves_vendor_extensions_losslessly() {
    let anth = codec_for(WireProtocol::Anthropic);
    let mut raw = json!({
        "model": "claude-sonnet-4-5",
        "max_tokens": 8192,
        "thinking": {"type": "enabled", "budget_tokens": 4096},
        "system": [{"type": "text", "text": "sys", "cache_control": {"type": "ephemeral", "ttl": "1h"}}],
        "messages": [{"role": "user", "content": [{"type": "text", "text": "hi", "cache_control": {"type": "ephemeral"}}]}],
        "custom_beta_field": {"keep": true}
    });
    let modified = anth.patch_passthrough_request(&mut raw, "claude-sonnet-4", Some(16000));
    assert!(modified);
    assert_eq!(raw["model"], "claude-sonnet-4");
    assert_eq!(raw["system"][0]["cache_control"]["ttl"], "1h");
    assert_eq!(raw["custom_beta_field"]["keep"], true);

    let responses = codec_for(WireProtocol::OpenAiResponses);
    let mut raw_resp = json!({
        "model": "gpt-5-codex",
        "previous_response_id": "resp_prev_999",
        "reasoning": {"effort": "high", "encrypted_content": "enc_abc"},
        "input": "next step"
    });
    let mod_resp = responses.patch_passthrough_request(&mut raw_resp, "gpt-5-codex", None);
    assert!(!mod_resp);
    assert_eq!(raw_resp["previous_response_id"], "resp_prev_999");
    assert_eq!(raw_resp["reasoning"]["encrypted_content"], "enc_abc");
}

fn pipe_sse(from: WireProtocol, to: WireProtocol, model: &str, raw_sse: &[u8]) -> String {
    let mut parser = SseParser::default();
    let mut dec = codec_for(from).create_stream_decoder(model);
    let mut enc = codec_for(to).create_stream_encoder(model);
    let mut out = Vec::new();
    // Feed in tiny 13-byte slices to stress-test chunk boundary handling!
    for slice in raw_sse.chunks(13) {
        for (ev, data) in parser.push_bytes(slice) {
            for ce in dec.push_sse_event(ev.as_deref(), &data) {
                for frame in enc.encode_event(&ce) {
                    out.extend_from_slice(&frame);
                }
            }
        }
    }
    for (ev, data) in parser.flush() {
        for ce in dec.push_sse_event(ev.as_deref(), &data) {
            for frame in enc.encode_event(&ce) {
                out.extend_from_slice(&frame);
            }
        }
    }
    for ce in dec.finish() {
        for frame in enc.encode_event(&ce) {
            out.extend_from_slice(&frame);
        }
    }
    for frame in enc.finish() {
        out.extend_from_slice(&frame);
    }
    String::from_utf8(out).unwrap()
}

#[test]
fn streaming_cross_protocol_all_pairs() {
    let chat_sse = concat!(
        "data: {\"id\":\"chatcmpl_1\",\"model\":\"m1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"reasoning_content\":\"hmm \"}}]}\n\n",
        "data: {\"id\":\"chatcmpl_1\",\"model\":\"m1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Hello \"}}]}\n\n",
        "data: {\"id\":\"chatcmpl_1\",\"model\":\"m1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"ls\",\"arguments\":\"{\\\"dir\\\":\"}}]}}]}\n\n",
        "data: {\"id\":\"chatcmpl_1\",\"model\":\"m1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\".\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"id\":\"chatcmpl_1\",\"model\":\"m1\",\"choices\":[],\"usage\":{\"prompt_tokens\":50,\"completion_tokens\":25}}\n\n",
        "data: [DONE]\n\n"
    );

    // 1. OpenAI Chat SSE -> Anthropic SSE
    let to_anth = pipe_sse(
        WireProtocol::OpenAiChat,
        WireProtocol::Anthropic,
        "m1",
        chat_sse.as_bytes(),
    );
    assert!(to_anth.contains("event: message_start"));
    assert!(to_anth.contains("\"thinking_delta\""));
    assert!(to_anth.contains("\"text_delta\""));
    assert!(to_anth.contains("\"type\":\"tool_use\""));
    assert!(to_anth.contains("\"input_json_delta\""));
    assert!(to_anth.contains("\"stop_reason\":\"tool_use\""));
    assert!(to_anth.contains("event: message_stop"));

    // 2. Anthropic SSE -> OpenAI Responses SSE (e.g. Codex client talking to Anthropic provider)
    let to_resp = pipe_sse(
        WireProtocol::Anthropic,
        WireProtocol::OpenAiResponses,
        "m1",
        to_anth.as_bytes(),
    );
    assert!(to_resp.contains("event: response.created"));
    assert!(to_resp.contains("event: response.reasoning_summary_text.delta"));
    assert!(to_resp.contains("event: response.output_text.delta"));
    assert!(to_resp.contains("event: response.function_call_arguments.delta"));
    assert!(to_resp.contains("event: response.completed"));

    // 3. OpenAI Responses SSE -> OpenAI Chat SSE (full 3-protocol round-trip!)
    let back_to_chat = pipe_sse(
        WireProtocol::OpenAiResponses,
        WireProtocol::OpenAiChat,
        "m1",
        to_resp.as_bytes(),
    );
    assert!(back_to_chat.contains("\"reasoning_content\":\"hmm \""));
    assert!(back_to_chat.contains("\"content\":\"Hello \""));
    assert!(back_to_chat.contains("\"name\":\"ls\""));
    assert!(back_to_chat.contains("\"finish_reason\":\"tool_calls\""));
    assert!(back_to_chat.contains("data: [DONE]"));

    // 4. OpenAI Responses SSE -> Anthropic SSE
    let resp_to_anth = pipe_sse(
        WireProtocol::OpenAiResponses,
        WireProtocol::Anthropic,
        "m1",
        to_resp.as_bytes(),
    );
    assert!(resp_to_anth.contains("event: message_start"));
    assert!(resp_to_anth.contains("\"thinking_delta\""));
    assert!(resp_to_anth.contains("\"text_delta\""));
    assert!(resp_to_anth.contains("\"stop_reason\":\"tool_use\""));
    assert!(resp_to_anth.contains("event: message_stop"));

    // 5. OpenAI Chat SSE -> OpenAI Responses SSE
    let chat_to_resp = pipe_sse(
        WireProtocol::OpenAiChat,
        WireProtocol::OpenAiResponses,
        "m1",
        chat_sse.as_bytes(),
    );
    assert!(chat_to_resp.contains("event: response.output_text.delta"));
    assert!(chat_to_resp.contains("event: response.completed"));
}


#[test]
fn vendor_cost_extraction_works_through_protocol_usage_parser() {
    let prov = providers::registry().get("opencode").unwrap();
    let payload = br#"{"usage":{"prompt_tokens":1000,"completion_tokens":500,"opencode":{"list_cost":0.1234}}}"#;
    let extractor = |u: &Value| prov.extract_vendor_cost(u);
    let usage = protocol::extract_usage_with_vendor(payload, Some(&extractor));
    assert_eq!(usage.input_tokens, 1000);
    assert_eq!(usage.output_tokens, 500);
    assert!((usage.upstream_cost - 0.1234).abs() < 1e-6);
}

#[test]
fn context_report_sizes_a_call_against_the_window() {
    use crate::protocol::ir::context_report;

    // 37k prompt + 14k out of a 200k window, measured the way the log reads it.
    assert_eq!(
        context_report(37_000, 14_000, 200).as_deref(),
        Some("used=51000/200000 (26%) left=149000")
    );
    // Unknown window (no model resolved) and empty usage stay out of the log.
    assert_eq!(context_report(37_000, 14_000, 0), None);
    assert_eq!(context_report(0, 0, 200), None);
    // A call that overran the window still reads, clamped at 100%.
    assert_eq!(
        context_report(210_000, 5_000, 200).as_deref(),
        Some("used=215000/200000 (100%) left=0")
    );
}

#[test]
fn gateway_effort_log_compares_incoming_and_outgoing_bodies() {
    use crate::protocol::ir::{effort_round, read_incoming, read_outgoing, EffortRound};
    use serde_json::json;

    let level_of = |v: &Value| read_incoming(v).level;

    // An ordinary request: nothing to explain, so no extra log line for it.
    assert!(level_of(&json!({"model": "m1"})).is_none());

    // "In" reads each vendor's spelling: Responses `reasoning.effort`, Chat `reasoning_effort`,and
    // Anthropic `thinking.budget_tokens` (bucketed); an explicit off reads as no effort.
    assert_eq!(level_of(&json!({"reasoning": {"effort": "high"}})).as_deref(), Some("high"));
    assert_eq!(
        level_of(&json!({"reasoning_effort": "medium"})).as_deref(),
        Some("medium")
    );
    assert!(level_of(&json!({"reasoning_effort": "none"})).is_none());
    assert_eq!(
        level_of(&json!({"thinking": {"type": "enabled", "budget_tokens": 16384}})).as_deref(),
        Some("high(16384tok)")
    );
    assert_eq!(
        level_of(&json!({"thinking": {"type": "adaptive"}})).as_deref(),
        Some("adaptive")
    );
    assert!(level_of(&json!({"thinking": {"type": "disabled"}})).is_none());

    // "Out" reads the body actually dispatched: a Chat `reasoning_effort` becomes an Anthropic
    // budget once the IR re-encodes it.
    let anth_out = read_outgoing(
        &codec_for(WireProtocol::Anthropic)
            .encode_request(
                &codec_for(WireProtocol::OpenAiChat)
                    .decode_request(&json!({
                        "model": "m1", "reasoning_effort": "medium",
                        "messages": [{"role": "user", "content": "hi"}]
                    }))
                    .unwrap(),
            )
            .unwrap(),
    );
    assert_eq!(anth_out.level.as_deref(), Some("medium(8192tok)"));

    // Passthrough keeps the client's spelling, so in/out compare equal.
    assert_eq!(
        effort_round(
            &read_incoming(&json!({"reasoning_effort": "high"})),
            &read_incoming(&json!({"reasoning_effort": "high"}))
        ),
        EffortRound::Same
    );

    // The client asked and the upstream request carries none → dropped (logged as WARN).
    let no_thinking_out = read_outgoing(&json!({"model": "m1"}));
    assert!(no_thinking_out.level.is_none());
    assert_eq!(
        effort_round(
            &read_incoming(&json!({"reasoning_effort": "high"})),
            &no_thinking_out
        ),
        EffortRound::Dropped
    );
}


#[test]
fn regression_protocol_translation_edge_cases() {
    // 1. Anthropic non-streaming does not double-count cached input tokens
    let anth = codec_for(WireProtocol::Anthropic);
    let resp = crate::protocol::ir::CanonicalResponse {
        id: "r1".into(),
        model: "claude-sonnet-4".into(),
        content: vec![crate::protocol::ir::ContentPart::Text {
            text: "ok".into(),
            cache_control: None,
        }],
        stop_reason: crate::protocol::ir::StopReason::EndTurn,
        usage: crate::protocol::ir::Usage {
            input_tokens: 1000,
            output_tokens: 50,
            reasoning_tokens: 0,
            cache_read_tokens: 800,
            cache_creation_tokens: 0,
            input_includes_cache: true,
            upstream_cost: 0.0,
        },
    };
    let encoded = anth.encode_response(&resp).unwrap();
    assert_eq!(encoded["usage"]["input_tokens"], 200);
    assert_eq!(encoded["usage"]["cache_read_input_tokens"], 800);

    // 2. Anthropic encode_request respects reasoning_effort: "none" and omits tool_choice without tools
    let oai = codec_for(WireProtocol::OpenAiChat);
    let req = oai
        .decode_request(&json!({
            "model": "claude-sonnet-4",
            "reasoning_effort": "none",
            "tool_choice": "required",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap();
    let anth_req = anth.encode_request(&req).unwrap();
    assert!(anth_req.get("thinking").is_none());
    assert!(anth_req.get("tool_choice").is_none());

    // 3. Zero-arg tool call streams "{}" in OpenAI Chat and Responses
    let mut chat_enc = oai.create_stream_encoder("gpt-4o");
    let mut frames = Vec::new();
    for ev in [
        crate::protocol::ir::CanonicalStreamEvent::ToolCallStart {
            index: 0,
            id: "call_1".into(),
            name: "ping".into(),
        },
        crate::protocol::ir::CanonicalStreamEvent::ToolCallEnd { index: 0 },
        crate::protocol::ir::CanonicalStreamEvent::MessageEnd {
            stop_reason: crate::protocol::ir::StopReason::ToolUse,
            usage: None,
        },
    ] {
        for f in chat_enc.encode_event(&ev) {
            frames.push(String::from_utf8_lossy(&f).to_string());
        }
    }
    let joined = frames.join("");
    assert!(joined.contains(r#""arguments":"{}""#), "got: {}", joined);

    // 4. OpenAI Responses coalesces reasoning + assistant message into single Assistant turn
    let resp_codec = codec_for(WireProtocol::OpenAiResponses);
    let decoded = resp_codec
        .decode_request(&json!({
            "model": "o3",
            "input": [
                {"type": "reasoning", "summary": [{"type": "summary_text", "text": "thinking..."}]},
                {"type": "message", "role": "assistant", "content": [{"type": "output_text", "text": "answer"}]}
            ]
        }))
        .unwrap();
    assert_eq!(decoded.messages.len(), 1);
    assert_eq!(decoded.messages[0].role, crate::protocol::ir::Role::Assistant);
    assert_eq!(decoded.messages[0].content.len(), 2);

    // 5. OpenAI Responses stream decoder extracts response.failed error from response.error.message
    let mut r_dec = resp_codec.create_stream_decoder("o3");
    let evs = r_dec.push_sse_event(
        Some("response.failed"),
        r#"{"type":"response.failed","response":{"error":{"message":"rate limit hit"}}}"#,
    );
    assert!(matches!(
        evs.first(),
        Some(crate::protocol::ir::CanonicalStreamEvent::Error { message }) if message == "rate limit hit"
    ));
    assert!(r_dec.finish().is_empty());
}

#[test]
fn openai_responses_encode_clamps_small_max_output_tokens_to_16() {
    let anth = codec_for(WireProtocol::Anthropic);
    let responses = codec_for(WireProtocol::OpenAiResponses);

    let small_ir = anth
        .decode_request(&json!({
            "model": "gpt-5",
            "max_tokens": 1,
            "messages": [{"role": "user", "content": "quota"}]
        }))
        .unwrap();
    let encoded_small = responses.encode_request(&small_ir).unwrap();
    assert_eq!(encoded_small["max_output_tokens"], 16);

    let normal_ir = anth
        .decode_request(&json!({
            "model": "gpt-5",
            "max_tokens": 4096,
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .unwrap();
    let encoded_normal = responses.encode_request(&normal_ir).unwrap();
    assert_eq!(encoded_normal["max_output_tokens"], 4096);
}

#[test]
fn openai_encoders_inject_stable_cache_affinity_key_when_absent() {
    let anth = codec_for(WireProtocol::Anthropic);

    // Same conversation (stable system+tools), different turns and sampling knobs:
    // the derived affinity key must not change, so upstream sharding stays stable.
    let turn1 = anth
        .decode_request(&json!({
            "model": "step-5",
            "max_tokens": 4096,
            "system": "You are a coding agent.",
            "messages": [{"role": "user", "content": "inspect the repo"}],
            "tools": [{
                "name": "read_file",
                "description": "Read a file",
                "input_schema": {"type": "object", "properties": {"path": {"type": "string"}}}
            }]
        }))
        .unwrap();
    let mut turn2 = turn1.clone();
    turn2.messages = vec![
        crate::protocol::ir::CanonicalMessage {
            role: crate::protocol::ir::Role::User,
            content: vec![crate::protocol::ir::ContentPart::Text {
                text: "inspect the repo".into(),
                cache_control: None,
            }],
        },
        crate::protocol::ir::CanonicalMessage {
            role: crate::protocol::ir::Role::Assistant,
            content: vec![crate::protocol::ir::ContentPart::Text {
                text: "ok".into(),
                cache_control: None,
            }],
        },
        crate::protocol::ir::CanonicalMessage {
            role: crate::protocol::ir::Role::User,
            content: vec![crate::protocol::ir::ContentPart::Text {
                text: "now run the tests".into(),
                cache_control: None,
            }],
        },
    ];
    turn2.temperature = Some(0.7);
    turn2.top_p = Some(0.9);

    for codec in [
        codec_for(WireProtocol::OpenAiChat),
        codec_for(WireProtocol::OpenAiResponses),
    ] {
        let out1 = codec.encode_request(&turn1).unwrap();
        let out2 = codec.encode_request(&turn2).unwrap();
        let key1 = out1["prompt_cache_key"].as_str().expect("key injected");
        assert!(key1.starts_with("pd-"));
        assert_eq!(key1, out2["prompt_cache_key"].as_str().unwrap());
        // Distinct harness config shards to a distinct key.
        let other = anth
            .decode_request(&json!({
                "model": "step-5",
                "max_tokens": 4096,
                "system": "You are a writer.",
                "messages": [{"role": "user", "content": "write prose"}],
                "tools": [{
                    "name": "read_file",
                    "description": "Read a file",
                    "input_schema": {"type": "object", "properties": {"path": {"type": "string"}}}
                }]
            }))
            .unwrap();
        let other = codec.encode_request(&other).unwrap();
        assert_ne!(key1, other["prompt_cache_key"].as_str().unwrap());
    }

    // A client-supplied key always wins, verbatim.
    let mut explicit = turn1.clone();
    explicit.prompt_cache_key = Some("client-key".into());
    let out = codec_for(WireProtocol::OpenAiChat)
        .encode_request(&explicit)
        .unwrap();
    assert_eq!(out["prompt_cache_key"], "client-key");

    // Nothing stable to shard on (no system, no tools): no invented key.
    let bare = anth
        .decode_request(&json!({
            "model": "step-5",
            "max_tokens": 4096,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap();
    let out = codec_for(WireProtocol::OpenAiChat)
        .encode_request(&bare)
        .unwrap();
    assert!(out.get("prompt_cache_key").is_none());

    // Anthropic wire never receives the field.
    let out = anth.encode_request(&turn1).unwrap();
    assert!(out.get("prompt_cache_key").is_none());
}

#[test]
fn chat_stream_emits_inline_error_and_handles_parallel_tool_calls_to_anthropic() {
    let mut err_dec = codec_for(WireProtocol::OpenAiChat).create_stream_decoder("m");
    let err_events = err_dec.push_sse_event(None, r#"{"error":{"message":"rate limit hit"}}"#);
    assert!(
        err_events
            .iter()
            .any(|ev| matches!(ev, crate::protocol::ir::CanonicalStreamEvent::Error { message } if message == "rate limit hit")),
        "expected Error event, got: {err_events:?}"
    );
    assert!(err_dec.finish().is_empty());

    // Interleaved parallel tool calls: index 0 start, index 1 start, index 0 args, index 1 args.
    let mut dec = codec_for(WireProtocol::OpenAiChat).create_stream_decoder("m");
    let mut enc = codec_for(WireProtocol::Anthropic).create_stream_encoder("m");
    let chunks = [
        r#"{"id":"c1","model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"id":"call_a","type":"function","function":{"name":"read","arguments":"{\"p\":"}}]}}]}"#,
        r#"{"id":"c1","model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"id":"call_b","type":"function","function":{"name":"list","arguments":"{\"d\":"}}]}}]}"#,
        r#"{"id":"c1","model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"index":0,"function":{"arguments":"\"a.rs\"}"}}]}}]}"#,
        r#"{"id":"c1","model":"m","choices":[{"index":0,"delta":{"tool_calls":[{"index":1,"function":{"arguments":"\".\"}"}}]}}]}"#,
        r#"{"id":"c1","model":"m","choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}"#,
    ];
    let mut all_events = vec![];
    for c in chunks {
        let evs = dec.push_sse_event(None, c);
        assert!(
            !evs.iter().any(|e| matches!(e, crate::protocol::ir::CanonicalStreamEvent::ToolCallEnd { .. })),
            "parallel tool calls must not close early: {evs:?}"
        );
        all_events.extend(evs);
    }
    all_events.extend(dec.finish());

    let mut wire = String::new();
    for ev in &all_events {
        for frame in enc.encode_event(ev) {
            wire.push_str(&String::from_utf8_lossy(&frame));
        }
    }
    assert!(wire.contains("\"name\":\"read\""));
    assert!(wire.contains("\"name\":\"list\""));
    assert!(wire.contains("a.rs"));
    assert!(wire.contains(r#"\".\""#));

    // Verify strictly sequential Anthropic blocks: no delta after stop for the same index.
    let mut open_idx: Option<u64> = None;
    let mut closed = std::collections::HashSet::new();
    for block in wire.split("\n\n").filter(|b| !b.trim().is_empty()) {
        let Some(data_line) = block.lines().find(|l| l.starts_with("data: ")) else {
            continue;
        };
        let v: Value = serde_json::from_str(&data_line[6..]).unwrap();
        match v["type"].as_str() {
            Some("content_block_start") => {
                assert!(open_idx.is_none(), "block started while another open: {v}");
                let idx = v["index"].as_u64().unwrap();
                open_idx = Some(idx);
            }
            Some("content_block_delta") => {
                let idx = v["index"].as_u64().unwrap();
                assert_eq!(open_idx, Some(idx), "delta sent to non-open block: {v}");
                assert!(!closed.contains(&idx), "delta sent to closed block: {v}");
            }
            Some("content_block_stop") => {
                let idx = v["index"].as_u64().unwrap();
                assert_eq!(open_idx, Some(idx), "stop for non-open block: {v}");
                open_idx = None;
                closed.insert(idx);
            }
            _ => {}
        }
    }
    assert!(open_idx.is_none());
    assert_eq!(closed.len(), 2);
}

#[test]
fn reasoning_effort_and_null_reasoning_content_fallbacks() {
    // Anthropic adaptive thinking + output_config.effort
    let anth = codec_for(WireProtocol::Anthropic)
        .decode_request(&json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 1024,
            "thinking": {"type": "adaptive"},
            "output_config": {"effort": "max"},
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap();
    assert_eq!(
        anth.reasoning.as_ref().and_then(|r| r.effort.as_deref()),
        Some("max")
    );

    // OpenAI Chat chat_template_kwargs.reasoning_effort + null reasoning_content fallback
    let chat_req = codec_for(WireProtocol::OpenAiChat)
        .decode_request(&json!({
            "model": "m",
            "chat_template_kwargs": {"reasoning_effort": "high"},
            "messages": [
                {"role": "assistant", "reasoning_content": null, "reasoning": "think!", "content": "ok"}
            ]
        }))
        .unwrap();
    assert_eq!(
        chat_req.reasoning.as_ref().and_then(|r| r.effort.as_deref()),
        Some("high")
    );
    assert!(matches!(
        chat_req.messages[0].content.first(),
        Some(crate::protocol::ir::ContentPart::Thinking { text, .. }) if text == "think!"
    ));

    // OpenAI Chat response null reasoning_content fallback
    let chat_resp = codec_for(WireProtocol::OpenAiChat)
        .decode_response(&json!({
            "id": "r1",
            "model": "m",
            "choices": [{
                "index": 0,
                "message": {"role": "assistant", "reasoning_content": null, "reasoning": "deep", "content": "ans"},
                "finish_reason": "stop"
            }]
        }))
        .unwrap();
    assert!(matches!(
        chat_resp.content.first(),
        Some(crate::protocol::ir::ContentPart::Thinking { text, .. }) if text == "deep"
    ));
}




