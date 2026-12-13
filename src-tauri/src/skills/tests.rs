use super::fs_ops::create_dir_junction;

use super::*;

#[test]
fn create_dir_junction_links_target() {
    let root = std::env::temp_dir().join(format!(
        "providerdock-junction-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    ));
    let target = root.join("target");
    let junction = root.join("junction");
    std::fs::create_dir_all(&target).unwrap();

    create_dir_junction(&target, &junction).unwrap();
    assert!(junction::exists(&junction).unwrap());
    assert_eq!(
        std::fs::canonicalize(junction::get_target(&junction).unwrap()).unwrap(),
        std::fs::canonicalize(&target).unwrap()
    );

    // 通过 junction 写入的文件应落在目标目录里
    std::fs::write(junction.join("probe.txt"), b"probe").unwrap();
    assert!(target.join("probe.txt").exists());

    // 删除 junction 本身不影响目标目录
    std::fs::remove_dir(&junction).unwrap();
    assert!(target.join("probe.txt").exists());
    let _ = std::fs::remove_dir_all(&root);
}
