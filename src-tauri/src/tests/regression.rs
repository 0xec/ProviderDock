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

    // 4. JSONC block comments, BOM, trailing commas via jsonc-parser + CST comment preservation
    let raw_jsonc = "\u{feff}{\n/* block comment */\n\"model\": \"gpt-5\", // line\n\"arr\": [1, 2,],\n}";
    let parsed: Value = jsonc_parser::parse_to_serde_value(
        raw_jsonc.strip_prefix('\u{feff}').unwrap_or(raw_jsonc),
        &jsonc_parser::ParseOptions::default(),
    )
    .expect("valid jsonc");
    assert_eq!(parsed["model"], "gpt-5");
    assert_eq!(parsed["arr"], json!([1, 2]));

    let cst = crate::agents::config_io::parse_jsonc_cst(raw_jsonc).expect("cst parse");
    let obj = cst.object_value_or_set();
    crate::agents::config_io::cst_set_prop(&obj, "model", &json!("deepseek-chat"));
    let updated = crate::agents::config_io::cst_to_string_trailing_nl(&cst);
    assert!(updated.contains("/* block comment */"), "block comment lost:\n{updated}");
    assert!(updated.contains("// line"), "line comment lost:\n{updated}");
    assert!(updated.contains("\"deepseek-chat\""), "updated value missing:\n{updated}");

    // 5. Codex 还原走 toml_edit 删表/删键，并保留被删表前的用户注释
    let managed_cfg = "model_provider = \"providerdock\"\nmodel_catalog_json = \"/tmp/catalog.json\"\n\n# keep me\n[model_providers.providerdock]\nbase_url = \"http://127.0.0.1:1/v1\"\n\n[model_providers.user]\nbase_url = \"https://example.com/v1\"\n";
    let cleaned = crate::agents::codex::strip_codex_managed_config(managed_cfg);
    assert!(!cleaned.contains("model_providers.providerdock"), "got:\n{cleaned}");
    assert!(!cleaned.contains("model_catalog_json"), "got:\n{cleaned}");
    assert!(!cleaned.contains("model_provider ="), "got:\n{cleaned}");
    assert!(cleaned.contains("[model_providers.user]"), "got:\n{cleaned}");
    assert!(cleaned.contains("# keep me"), "user comments must survive:\n{cleaned}");

    // 6. Quota common null fallback & negative currency formatting
    let w = json!({"total": null, "limit": 100, "used": 25});
    assert_eq!(
        crate::providers::quota_common::remaining_percent_from_window_obj(&w),
        Some(75)
    );
    assert_eq!(crate::quota::Currency::Usd.format_amount(-5.25), "-$5.25");
}

