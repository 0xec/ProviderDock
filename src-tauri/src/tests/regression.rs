use serde_json::{json, Value};

#[test]
fn regression_security_and_parsing_guards() {
    // 1. Skills path traversal validation
    assert!(crate::skills::validate_skill_id("valid-skill_1").is_ok());
    for bad in ["", ".", "..", "../secret", "a/b", "a\\b", "/etc/passwd"] {
        assert!(
            crate::skills::validate_skill_id(bad).is_err(),
            "expected invalid skill id: {:?}",
            bad
        );
    }

    // 2. Chunked decoder overflow guard (no panic)
    assert!(crate::gateway::http::try_decode_chunked(b"ffffffffffffffff\r\nhello\r\n").is_none());

    // 3. strip_bearer UTF-8 safety & join_endpoint_path version segment handling
    assert_eq!(crate::providers::strip_bearer("中文测试密钥"), "中文测试密钥");
    assert_eq!(crate::providers::strip_bearer("bearer sk-123"), "sk-123");
    assert_eq!(
        crate::providers::join_endpoint_path(
            "https://open.bigmodel.cn/api/coding/paas/v4",
            "/v1/chat/completions"
        ),
        "https://open.bigmodel.cn/api/coding/paas/v4/chat/completions"
    );
    assert_eq!(
        crate::providers::join_endpoint_path(
            "https://example.com/v1",
            "/v1beta/models"
        ),
        "https://example.com/v1/v1beta/models"
    );

    // 4. JSONC block comments, BOM, trailing commas
    let raw_jsonc = "\u{feff}{\n/* block comment */\n\"model\": \"gpt-5\", // line\n\"arr\": [1, 2,],\n}";
    let stripped = crate::agents::config_io::strip_jsonc(raw_jsonc);
    let parsed: Value = serde_json::from_str(&stripped).expect("valid jsonc");
    assert_eq!(parsed["model"], "gpt-5");
    assert_eq!(parsed["arr"], json!([1, 2]));

    // 5. Codex MCP block preservation
    let codex_cfg = "model = \"o3\"\n\n# --- providerdock mcp ---\n[mcp_servers.foo]\nurl = \"https://a.com\"\n# --- end providerdock mcp ---\n\n[projects.\"/tmp\"]\ntrust_level = \"trusted\"\n";
    let stripped_codex = crate::agents::codex::strip_codex_managed_mcp_block(codex_cfg);
    assert!(!stripped_codex.contains("[mcp_servers.foo]"));
    assert!(stripped_codex.contains("[projects.\"/tmp\"]"));

    // 旧版本标记块同样会被清理。
    let legacy_cfg = "model = \"o3\"\n\n# --- ai-sub-switch mcp ---\n[mcp_servers.foo]\nurl = \"https://a.com\"\n# --- end ai-sub-switch mcp ---\n\n[projects.\"/tmp\"]\ntrust_level = \"trusted\"\n";
    let stripped_legacy = crate::agents::codex::strip_codex_managed_mcp_block(legacy_cfg);
    assert!(!stripped_legacy.contains("[mcp_servers.foo]"));
    assert!(stripped_legacy.contains("[projects.\"/tmp\"]"));

    // 6. Quota common null fallback & negative currency formatting
    let w = json!({"total": null, "limit": 100, "used": 25});
    assert_eq!(
        crate::providers::quota_common::remaining_percent_from_window_obj(&w),
        Some(75)
    );
    assert_eq!(crate::quota::Currency::Usd.format_amount(-5.25), "-$5.25");
}

