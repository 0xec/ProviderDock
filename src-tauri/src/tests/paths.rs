#[test]
fn migrates_legacy_app_dir() {
    let home = std::env::temp_dir().join(format!("providerdock-migrate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let legacy = home.join(".ai-sub-switch");
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::write(legacy.join("data.db"), b"x").unwrap();

    crate::paths::migrate_legacy_app_dir_in(&home).unwrap();

    assert!(home.join(".providerdock").join("data.db").exists());
    assert!(!legacy.exists());
    let _ = std::fs::remove_dir_all(&home);
}

