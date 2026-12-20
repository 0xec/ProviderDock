//! 中央 Skills 目录的打包归档与安全还原。

use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

const MAX_SINGLE_FILE_BYTES: usize = 10 * 1024 * 1024;
const MAX_TOTAL_RAW_BYTES: usize = 50 * 1024 * 1024;
const MAX_ARCHIVE_JSON_BYTES: u64 = 96 * 1024 * 1024;
const MAX_ARCHIVE_FILES: usize = 2_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ArchivedSkillFile {
    pub skill_id: String,
    pub rel_path: String,
    #[serde(default)]
    pub executable: bool,
    pub content_base64: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkillsArchive {
    #[serde(default)]
    pub files: Vec<ArchivedSkillFile>,
}

fn validate_rel_path(rel_path: &str) -> Result<(), String> {
    if rel_path.is_empty()
        || rel_path.contains('\0')
        || rel_path.contains('\\')
        || rel_path.contains(':')
        || rel_path.starts_with('/')
        || rel_path.chars().any(|c| c.is_control())
    {
        return Err(format!("非法的 Skill 文件相对路径: {}", rel_path));
    }
    let p = Path::new(rel_path);
    if p.is_absolute() {
        return Err(format!("Skill 归档路径不允许使用绝对路径: {}", rel_path));
    }
    let mut has_normal = false;
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => {
                let s = seg.to_string_lossy();
                if s.ends_with('.') || s.ends_with(' ') {
                    return Err(format!("非法的 Skill 归档路径组件: {}", rel_path));
                }
                let stem = s.split('.').next().unwrap_or("").to_ascii_uppercase();
                let is_win_reserved = matches!(
                    stem.as_str(),
                    "CON"
                        | "PRN"
                        | "AUX"
                        | "NUL"
                        | "COM1"
                        | "COM2"
                        | "COM3"
                        | "COM4"
                        | "COM5"
                        | "COM6"
                        | "COM7"
                        | "COM8"
                        | "COM9"
                        | "LPT1"
                        | "LPT2"
                        | "LPT3"
                        | "LPT4"
                        | "LPT5"
                        | "LPT6"
                        | "LPT7"
                        | "LPT8"
                        | "LPT9"
                );
                if is_win_reserved {
                    return Err(format!("Skill 归档路径包含 Windows 保留名: {}", rel_path));
                }
                has_normal = true;
            }
            _ => return Err(format!("非法的 Skill 归档路径组件: {}", rel_path)),
        }
    }
    if !has_normal {
        return Err(format!("空的 Skill 文件路径: {}", rel_path));
    }
    Ok(())
}

fn should_skip_entry(name: &str) -> bool {
    name == ".git" || name == "node_modules" || name == ".DS_Store"
}

fn sanitize_skill_meta(name: &str, bytes: &[u8]) -> Vec<u8> {
    if name != ".providerdock-meta.json" {
        return bytes.to_vec();
    }
    if let Ok(mut val) = serde_json::from_slice::<Value>(bytes) {
        if let Some(obj) = val.as_object_mut() {
            obj.remove("repoDir");
            if let Ok(cleaned) = serde_json::to_vec_pretty(&val) {
                return cleaned;
            }
        }
    }
    bytes.to_vec()
}

fn collect_skill_files(
    skill_id: &str,
    root: &Path,
    dir: &Path,
    total_bytes: &mut usize,
    out: &mut Vec<ArchivedSkillFile>,
) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| format!("读取 Skill 目录失败 {}: {}", dir.display(), e))?
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        if should_skip_entry(&name) {
            continue;
        }
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            collect_skill_files(skill_id, root, &path, total_bytes, out)?;
        } else if ft.is_file() {
            let meta = entry
                .metadata()
                .map_err(|e| format!("读取文件元数据失败 {}: {}", path.display(), e))?;
            if meta.len() as usize > MAX_SINGLE_FILE_BYTES {
                return Err(format!(
                    "Skill 文件 {} 体积超过 10MB 限制，无法打包同步",
                    path.display()
                ));
            }
            let raw = fs::read(&path)
                .map_err(|e| format!("读取 Skill 文件失败 {}: {}", path.display(), e))?;
            let content = sanitize_skill_meta(&name, &raw);
            if content.len() > MAX_SINGLE_FILE_BYTES {
                return Err(format!(
                    "Skill 文件 {} 体积超过 10MB 限制，无法打包同步",
                    path.display()
                ));
            }
            *total_bytes = total_bytes.saturating_add(content.len());
            if *total_bytes > MAX_TOTAL_RAW_BYTES {
                return Err("本地 Skills 总大小超过 50MB 云同步限制".into());
            }

            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| format!("Skill 文件名不是有效的 UTF-8: {}", path.display()))?
                .to_string();
            let parent_rel = match path
                .strip_prefix(root)
                .map_err(|_| format!("计算相对路径失败: {}", path.display()))?
                .parent()
            {
                Some(p) => {
                    let mut segs = Vec::new();
                    for comp in p.components() {
                        match comp {
                            Component::Normal(s) => {
                                let text = s.to_str().ok_or_else(|| {
                                    format!("Skill 目录名不是有效的 UTF-8: {}", p.display())
                                })?;
                                segs.push(text.to_string());
                            }
                            _ => {
                                return Err(format!(
                                    "非法的 Skill 文件相对路径: {}",
                                    path.display()
                                ));
                            }
                        }
                    }
                    segs.join("/")
                }
                None => String::new(),
            };
            let rel = if parent_rel.is_empty() {
                file_name
            } else {
                format!("{}/{}", parent_rel, file_name)
            };
            // Files whose names cannot round-trip through the restore validator
            // (backslash, colon, control chars, Windows reserved names) must not be
            // uploaded: otherwise every device's restore would reject the archive.
            if let Err(e) = validate_rel_path(&rel) {
                crate::logger::warn(
                    "providerdock.skills",
                    &format!("跳过无法云同步的文件 {}: {}", path.display(), e),
                );
                continue;
            }

            #[cfg(unix)]
            let executable = {
                use std::os::unix::fs::PermissionsExt;
                meta.permissions().mode() & 0o111 != 0
            };
            #[cfg(not(unix))]
            let executable = false;

            out.push(ArchivedSkillFile {
                skill_id: skill_id.to_string(),
                rel_path: rel,
                executable,
                content_base64: STANDARD.encode(content),
            });
        }
    }
    Ok(())
}

/// 将 `~/.providerdock/skills` 打包为确定性顺序的 gzip+base64 字符串。
pub fn pack_central_skills(central_dir: &Path) -> Result<String, String> {
    let mut files = Vec::new();
    let mut total_bytes = 0usize;

    if central_dir.is_dir() {
        let mut dirs: Vec<PathBuf> = fs::read_dir(central_dir)
            .map_err(|e| format!("读取中央 Skills 目录失败: {}", e))?
            .flatten()
            .filter_map(|entry| {
                let ft = entry.file_type().ok()?;
                if ft.is_symlink() || !ft.is_dir() {
                    return None;
                }
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with('.') {
                    return None;
                }
                Some(entry.path())
            })
            .collect();
        dirs.sort();

        for dir in dirs {
            let skill_id = dir
                .file_name()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_default();
            if let Err(e) = crate::skills::validate_skill_id(&skill_id) {
                crate::logger::warn(
                    "providerdock.skills",
                    &format!("跳过目录名不合法的 Skill {}: {}", skill_id, e),
                );
                continue;
            }
            collect_skill_files(&skill_id, &dir, &dir, &mut total_bytes, &mut files)?;
        }
    }

    files.sort_by(|a, b| (&a.skill_id, &a.rel_path).cmp(&(&b.skill_id, &b.rel_path)));
    let archive = SkillsArchive { files };
    let json_bytes =
        serde_json::to_vec(&archive).map_err(|e| format!("序列化 Skills 归档失败: {}", e))?;
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(&json_bytes)
        .map_err(|e| format!("压缩 Skills 归档失败: {}", e))?;
    let compressed = gz
        .finish()
        .map_err(|e| format!("完成压缩 Skills 归档失败: {}", e))?;
    Ok(STANDARD.encode(compressed))
}

fn remove_agent_links_for_skill(skill_id: &str, central_dir: &Path) {
    let central_skill_dir = central_dir.join(skill_id);
    let canon_central = fs::canonicalize(central_dir).ok();
    for ag in crate::agents::builtin_agents() {
        if ag.skills_dir.is_empty() {
            continue;
        }
        let link_path = crate::paths::expand_home(&ag.skills_dir).join(skill_id);
        let is_link = link_path
            .symlink_metadata()
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false);
        if is_link {
            let target_matches = fs::read_link(&link_path)
                .map(|raw| {
                    let resolved = if raw.is_relative() {
                        link_path.parent().map(|p| p.join(&raw)).unwrap_or(raw)
                    } else {
                        raw
                    };
                    if resolved == central_skill_dir {
                        return true;
                    }
                    if let Some(ref cc) = canon_central {
                        if let (Some(parent), Some(fname)) =
                            (resolved.parent(), resolved.file_name())
                        {
                            if fname == std::ffi::OsStr::new(skill_id) {
                                if let Ok(cp) = fs::canonicalize(parent) {
                                    return cp == *cc;
                                }
                            }
                        }
                    }
                    false
                })
                .unwrap_or(false);
            if target_matches {
                #[cfg(windows)]
                {
                    let _ = fs::remove_dir(&link_path).or_else(|_| fs::remove_file(&link_path));
                }
                #[cfg(not(windows))]
                {
                    let _ = fs::remove_file(&link_path);
                }
            }
        }
    }
}

pub(super) struct SkillsRestoreTx {
    central_dir: std::path::PathBuf,
    prev_root: std::path::PathBuf,
    installed_ids: Vec<String>,
    moved_old_ids: Vec<String>,
}

impl SkillsRestoreTx {
    pub(super) fn rollback(&self) {
        let mut all_restored = true;
        for sid in &self.installed_ids {
            let _ = fs::remove_dir_all(self.central_dir.join(sid));
        }
        for sid in &self.moved_old_ids {
            let src = self.prev_root.join(sid);
            let dst = self.central_dir.join(sid);
            if src.exists() {
                let _ = fs::remove_dir_all(&dst);
                if fs::rename(&src, &dst).is_err() {
                    all_restored = false;
                }
            }
        }
        if all_restored {
            let _ = fs::remove_dir_all(&self.prev_root);
        }
    }

    pub(super) fn commit(self, skill_rows: &[Value], expected_ids: &HashSet<String>, sync_agent_links: bool) -> Vec<String> {
        let _ = fs::remove_dir_all(&self.prev_root);
        let mut warnings = Vec::new();
        if sync_agent_links {
            // 清理已移除技能的 Agent 符号链接（DB 提交完成后再执行，避免回滚时链接丢失）
            for old_id in &self.moved_old_ids {
                if !expected_ids.contains(old_id) {
                    remove_agent_links_for_skill(old_id, &self.central_dir);
                }
            }
            let registry = crate::agents::registry();
            for row in skill_rows {
                let Some(skill_id) = row.get("id").and_then(|v| v.as_str()) else {
                    continue;
                };
                if !expected_ids.contains(skill_id) {
                    continue;
                }
                let Some(targets) = row.get("targets").and_then(|v| v.as_object()) else {
                    continue;
                };
                for (agent_id, val) in targets {
                    let enabled = val.as_bool().unwrap_or(false);
                    let Some(agent) = registry.get(agent_id) else {
                        continue;
                    };
                    if !agent.is_installed() {
                        continue;
                    }
                    if agent.descriptor().skills_dir.is_empty() {
                        continue;
                    }
                    if let Err(e) =
                        crate::skills::set_enabled_for_agent(skill_id, agent_id, enabled)
                    {
                        warnings.push(format!("Skill {} -> {}: {}", skill_id, agent_id, e));
                    }
                }
            }
        }
        warnings
    }
}

/// 预校验并把 Skills 归档解包到临时目录，随后以可回滚的方式替换 `central_dir` 内容。
pub(super) fn apply_central_skills_tx(
    central_dir: &Path,
    archive_b64: &str,
    skill_rows: &[Value],
) -> Result<(SkillsRestoreTx, HashSet<String>), String> {
    let mut row_ids: HashSet<String> = HashSet::new();
    for row in skill_rows {
        let raw_id = row.get("id").and_then(|v| v.as_str()).unwrap_or_default();
        row_ids.insert(crate::skills::validate_skill_id(raw_id)?.to_string());
    }

    let archive: SkillsArchive = if archive_b64.trim().is_empty() {
        if !row_ids.is_empty() {
            return Err(
                "云端备份登记了 Skills 但缺少归档内容，已拒绝应用以保护本地 Skills".into(),
            );
        }
        SkillsArchive::default()
    } else {
        let compressed = STANDARD
            .decode(archive_b64.trim())
            .map_err(|_| "Skills 归档 Base64 解码失败".to_string())?;
        let mut gz = GzDecoder::new(compressed.as_slice()).take(MAX_ARCHIVE_JSON_BYTES + 1);
        let mut json_bytes = Vec::new();
        gz.read_to_end(&mut json_bytes)
            .map_err(|e| format!("解压 Skills 归档失败: {}", e))?;
        if json_bytes.len() as u64 > MAX_ARCHIVE_JSON_BYTES {
            return Err("Skills 归档解压体积超出安全限制".into());
        }
        serde_json::from_slice(&json_bytes)
            .map_err(|e| format!("解析 Skills 归档内容失败: {}", e))?
    };

    if archive.files.len() > MAX_ARCHIVE_FILES {
        return Err(format!(
            "Skills 归档文件数量超过安全限制 ({})",
            MAX_ARCHIVE_FILES
        ));
    }

    let mut expected_ids = HashSet::new();
    let mut decoded_files: Vec<(String, String, bool, Vec<u8>)> =
        Vec::with_capacity(archive.files.len());
    let mut total_bytes = 0usize;

    for file in &archive.files {
        let sid = crate::skills::validate_skill_id(&file.skill_id)?.to_string();
        validate_rel_path(&file.rel_path)?;
        let bytes = STANDARD
            .decode(file.content_base64.trim())
            .map_err(|_| format!("Skill {} 文件 {} Base64 损坏", sid, file.rel_path))?;
        if bytes.len() > MAX_SINGLE_FILE_BYTES {
            return Err(format!("Skill {} 文件 {} 超出大小限制", sid, file.rel_path));
        }
        total_bytes = total_bytes.saturating_add(bytes.len());
        if total_bytes > MAX_TOTAL_RAW_BYTES {
            return Err("Skills 归档总体积超出 50MB 安全限制".into());
        }
        expected_ids.insert(sid.clone());
        decoded_files.push((sid, file.rel_path.clone(), file.executable, bytes));
    }
    for sid in &row_ids {
        if !expected_ids.contains(sid) {
            return Err(format!(
                "云端备份缺少 Skill「{}」的文件内容，已拒绝应用以保护本地 Skills",
                sid
            ));
        }
    }

    fs::create_dir_all(central_dir)
        .map_err(|e| format!("创建中央 Skills 目录失败: {}", e))?;

    let nonce = format!("{}_{}", std::process::id(), uuid::Uuid::new_v4().simple());
    let stage_root = central_dir.join(format!(".cloud_sync_stage_{nonce}"));
    let prev_root = central_dir.join(format!(".cloud_sync_prev_{nonce}"));
    let _ = fs::remove_dir_all(&stage_root);
    let _ = fs::remove_dir_all(&prev_root);
    fs::create_dir_all(&stage_root)
        .map_err(|e| format!("创建 Skills 暂存目录失败: {}", e))?;
    if let Err(e) = fs::create_dir_all(&prev_root) {
        let _ = fs::remove_dir_all(&stage_root);
        return Err(format!("创建 Skills 回滚目录失败: {}", e));
    }

    let write_res: Result<(), String> = (|| {
        for sid in &expected_ids {
            fs::create_dir_all(stage_root.join(sid))
                .map_err(|e| format!("创建 Skill 暂存子目录失败 {}: {}", sid, e))?;
        }
        for (sid, rel_path, executable, bytes) in decoded_files {
            let dst = stage_root.join(&sid).join(&rel_path);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("创建文件目录失败 {}: {}", dst.display(), e))?;
            }
            fs::write(&dst, bytes)
                .map_err(|e| format!("写入 Skill 文件失败 {}: {}", dst.display(), e))?;
            #[cfg(unix)]
            if executable {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(meta) = fs::metadata(&dst) {
                    let mut perms = meta.permissions();
                    perms.set_mode(perms.mode() | 0o100);
                    let _ = fs::set_permissions(&dst, perms);
                }
            }
            #[cfg(not(unix))]
            let _ = executable;
        }
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = fs::remove_dir_all(&stage_root);
        let _ = fs::remove_dir_all(&prev_root);
        return Err(e);
    }

    let mut tx = SkillsRestoreTx {
        central_dir: central_dir.to_path_buf(),
        prev_root,
        installed_ids: Vec::new(),
        moved_old_ids: Vec::new(),
    };

    // 先把所有旧目录移至回滚区，再移入新目录；任一步失败都能完整回滚。
    if let Ok(entries) = fs::read_dir(central_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let ft = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let p = entry.path();
            let bak = tx.prev_root.join(&name);
            if let Err(e) = fs::rename(&p, &bak) {
                tx.rollback();
                let _ = fs::remove_dir_all(&stage_root);
                return Err(format!("暂存旧 Skill 目录失败 {}: {}", p.display(), e));
            }
            tx.moved_old_ids.push(name);
        }
    }

    for sid in &expected_ids {
        let src = stage_root.join(sid);
        let dst = central_dir.join(sid);
        if let Err(e) = fs::rename(&src, &dst) {
            tx.rollback();
            let _ = fs::remove_dir_all(&stage_root);
            return Err(format!("替换 Skill 目录失败 {}: {}", dst.display(), e));
        }
        tx.installed_ids.push(sid.clone());
    }
    let _ = fs::remove_dir_all(&stage_root);

    Ok((tx, expected_ids))
}

/// 解包还原云端 Skills 到中央目录，并按需为本机已安装 Agent 重建符号链接。
/// 返回单 Agent 链接的轻量警告（不影响主恢复流程）。
#[cfg(test)]
pub fn restore_central_skills(
    central_dir: &Path,
    archive_b64: &str,
    skill_rows: &[Value],
    sync_agent_links: bool,
) -> Result<Vec<String>, String> {
    let (tx, expected_ids) =
        apply_central_skills_tx(central_dir, archive_b64, skill_rows)?;
    Ok(tx.commit(skill_rows, &expected_ids, sync_agent_links))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_and_restore_skips_git_and_strips_repodir() {
        let base = std::env::temp_dir().join(format!("pd_skills_test_{}", uuid::Uuid::new_v4()));
        let src_dir = base.join("src");
        let dst_dir = base.join("dst");
        fs::create_dir_all(src_dir.join("alpha/.git")).unwrap();
        fs::create_dir_all(src_dir.join("alpha/node_modules")).unwrap();
        fs::create_dir_all(src_dir.join("beta")).unwrap();
        fs::write(src_dir.join("alpha/SKILL.md"), "---\nname: Alpha\n---\n").unwrap();
        fs::write(
            src_dir.join("alpha/.providerdock-meta.json"),
            r#"{"source":"owner/repo","repoDir":"/Users/secret/local/repo"}"#,
        )
        .unwrap();
        fs::write(src_dir.join("alpha/.git/HEAD"), "ref: refs/heads/main").unwrap();
        fs::write(src_dir.join("alpha/node_modules/x.js"), "ignored").unwrap();
        fs::write(src_dir.join("beta/SKILL.md"), "---\nname: Beta\n---\n").unwrap();

        let packed = pack_central_skills(&src_dir).unwrap();
        assert!(!packed.is_empty());

        // Pre-populate stale skill in dst to verify deletion
        fs::create_dir_all(dst_dir.join("stale-skill")).unwrap();
        fs::write(dst_dir.join("stale-skill/SKILL.md"), "old").unwrap();

        let warnings = restore_central_skills(&dst_dir, &packed, &[], false).unwrap();
        assert!(warnings.is_empty());
        assert!(dst_dir.join("alpha/SKILL.md").exists());
        assert!(dst_dir.join("beta/SKILL.md").exists());
        assert!(!dst_dir.join("alpha/.git").exists());
        assert!(!dst_dir.join("alpha/node_modules").exists());
        assert!(!dst_dir.join("stale-skill").exists());

        let meta: Value = serde_json::from_str(
            &fs::read_to_string(dst_dir.join("alpha/.providerdock-meta.json")).unwrap(),
        )
        .unwrap();
        assert!(meta.get("repoDir").is_none());
        assert_eq!(meta["source"], "owner/repo");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_rejects_path_traversal() {
        let archive = SkillsArchive {
            files: vec![ArchivedSkillFile {
                skill_id: "good-skill".into(),
                rel_path: "../evil.txt".into(),
                executable: false,
                content_base64: STANDARD.encode(b"bad"),
            }],
        };
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&serde_json::to_vec(&archive).unwrap()).unwrap();
        let b64 = STANDARD.encode(gz.finish().unwrap());
        let dst = std::env::temp_dir().join(format!("pd_skills_trav_{}", uuid::Uuid::new_v4()));
        let err = restore_central_skills(&dst, &b64, &[], false).unwrap_err();
        assert!(err.contains("非法"));
        let _ = fs::remove_dir_all(&dst);
    }
}
